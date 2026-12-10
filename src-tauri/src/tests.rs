use super::{
    ActivityLogEntry, end_lock_entry, end_manual_entry, remove_rule_history, start_manual_entry,
};
use super::{ClearAfter, Days, Ranked, ScheduleEntry, Status, Trigger};
use super::{add_span, range_start};
use super::{bundled_schedule, parse_schedule, parse_slack_webhook, read_schedule, write_schedule};
use super::{find_active_time_rule, find_schedule_for_time, follow_status, lock_status};
use chrono::{NaiveDate, NaiveDateTime, TimeDelta, Timelike};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

fn date_time(day: u32, hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 11, day)
        .unwrap()
        .and_hms_opt(hour, minute, 0)
        .unwrap()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("toilet-break-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TempDir(dir)
    }

    fn schedule_path(&self) -> PathBuf {
        self.0.join("status_schedule.json")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn loads_the_bundled_schedule_until_one_is_saved() {
    let dir = TempDir::new("no-saved-file");
    assert_eq!(
        read_schedule(&dir.schedule_path()).unwrap(),
        bundled_schedule().unwrap()
    );
}

#[test]
fn saved_edits_change_what_loads_and_what_a_lock_sets() {
    let dir = TempDir::new("saved-edits");
    let mut schedule = bundled_schedule().unwrap();
    for entry in &mut schedule {
        match entry.id.as_str() {
            "toilet" => entry.status = "Back soon".to_string(),
            "lunch" => entry.enabled = false,
            _ => {}
        }
    }
    write_schedule(&dir.schedule_path(), &schedule).unwrap();

    let loaded = read_schedule(&dir.schedule_path()).unwrap();
    assert_eq!(loaded, schedule);
    let picked = find_schedule_for_time(&loaded, &date_time(2, 10, 0))
        .unwrap()
        .unwrap()
        .entry;
    assert_eq!(
        (picked.id.as_str(), picked.status.as_str()),
        ("toilet", "Back soon")
    );
    assert!(
        find_schedule_for_time(&loaded, &date_time(2, 12, 30))
            .unwrap()
            .is_none(),
        "Monday 12:30 is only in the disabled lunch rule"
    );
}

#[test]
fn rejects_an_invalid_bound_and_keeps_the_saved_schedule() {
    let dir = TempDir::new("invalid-bound");
    let mut saved = bundled_schedule().unwrap();
    saved[0].status = "Back soon".to_string();
    write_schedule(&dir.schedule_path(), &saved).unwrap();

    let mut invalid = bundled_schedule().unwrap();
    invalid[0].between[0][1] = String::new();
    assert!(write_schedule(&dir.schedule_path(), &invalid).is_err());
    assert_eq!(read_schedule(&dir.schedule_path()).unwrap(), saved);
}

#[test]
fn keeps_weekly_bounds_through_a_save() {
    let dir = TempDir::new("weekly-bound");
    write_schedule(&dir.schedule_path(), &bundled_schedule().unwrap()).unwrap();

    let loaded = read_schedule(&dir.schedule_path()).unwrap();
    let weekend = loaded.iter().find(|entry| entry.id == "weekend").unwrap();
    assert_eq!(
        weekend.between,
        [["Friday&15:00".to_string(), "Monday&07:00".to_string()]]
    );
}

#[test]
fn a_rule_without_clear_after_loads_as_unlock_and_a_save_writes_it() {
    let dir = TempDir::new("clear-after");
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(
        dir.schedule_path(),
        r#"[{"id":"lunch","char":"🍔","status":"Eating","delay":0,
            "between":[["12:00","13:00"]],"weekdaysOnly":true,"enabled":true}]"#,
    )
    .unwrap();
    let mut schedule = read_schedule(&dir.schedule_path()).unwrap();
    assert_eq!(schedule[0].clear_after, ClearAfter::Unlock);

    schedule[0].clear_after = ClearAfter::Minutes { minutes: 30 };
    write_schedule(&dir.schedule_path(), &schedule).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.schedule_path()).unwrap()).unwrap();
    assert_eq!(
        saved[0]["clearAfter"],
        serde_json::json!({ "kind": "minutes", "minutes": 30 })
    );
    assert_eq!(read_schedule(&dir.schedule_path()).unwrap(), schedule);
}

#[test]
fn a_rule_without_trigger_loads_as_lock_and_a_save_writes_it() {
    let dir = TempDir::new("trigger");
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(
        dir.schedule_path(),
        r#"[{"id":"lunch","char":"🍔","status":"Eating","delay":0,
            "between":[["12:00","13:00"]],"weekdaysOnly":true,"enabled":true}]"#,
    )
    .unwrap();
    let mut schedule = read_schedule(&dir.schedule_path()).unwrap();
    assert_eq!(schedule[0].trigger, Trigger::Lock);

    schedule[0].trigger = Trigger::Time;
    write_schedule(&dir.schedule_path(), &schedule).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.schedule_path()).unwrap()).unwrap();
    assert_eq!(saved[0]["trigger"], "time");
    assert_eq!(read_schedule(&dir.schedule_path()).unwrap(), schedule);
}

#[test]
fn a_lock_skips_time_rules() {
    let schedule = vec![time_lunch(), lock_toilet()];
    assert_eq!(
        find_schedule_for_time(&schedule, &date_time(2, 12, 30))
            .unwrap()
            .unwrap()
            .entry
            .id,
        "toilet"
    );
}

#[test]
fn a_lock_outside_every_lock_rules_time_frame_sets_no_status() {
    let schedule = vec![
        lock_toilet(),
        rule("focus", Trigger::Time, &[["07:00", "08:00"]]),
    ];
    assert_eq!(
        lock_status(&schedule, &date_time(2, 7, 30), LOCK_UNIX),
        Ok(None)
    );
}

#[test]
fn loads_schedule_as_json_array() {
    let schedule = bundled_schedule().expect("schedule should be valid JSON");
    assert!(!schedule.is_empty());
}

#[test]
fn selects_matching_weekday_and_weekly_entries_in_list_order() {
    let schedule = bundled_schedule().expect("schedule should be valid JSON");

    assert_eq!(
        find_schedule_for_time(&schedule, &date_time(2, 12, 30))
            .unwrap()
            .unwrap()
            .entry
            .id,
        "lunch"
    );
    assert_eq!(
        find_schedule_for_time(&schedule, &date_time(2, 15, 45))
            .unwrap()
            .unwrap()
            .entry
            .id,
        "unavailable"
    );
    assert_eq!(
        find_schedule_for_time(&schedule, &date_time(6, 15, 0))
            .unwrap()
            .unwrap()
            .entry
            .id,
        "weekend"
    );
}

#[test]
fn skips_disabled_entries() {
    let mut schedule = bundled_schedule().expect("schedule should be valid JSON");
    for entry in schedule
        .iter_mut()
        .filter(|entry| entry.id == "unavailable")
    {
        entry.enabled = false;
    }
    assert_eq!(
        find_schedule_for_time(&schedule, &date_time(2, 15, 45))
            .unwrap()
            .unwrap()
            .entry
            .id,
        "toilet"
    );
}

fn lock_entry(lock_time: &str, unlock_time: Option<&str>) -> ActivityLogEntry {
    ActivityLogEntry {
        lock_time: lock_time.to_string(),
        action: "lock".to_string(),
        status: "Toilet break".to_string(),
        rule_id: None,
        unlock_time: unlock_time.map(str::to_string),
    }
}

#[test]
fn a_manual_entry_starts_open_and_ends_with_the_end_time() {
    let mut entries = vec![lock_entry(
        "2026-11-05T09:00:00",
        Some("2026-11-05T09:05:00"),
    )];
    start_manual_entry(
        &mut entries,
        "2026-11-05T10:00:00".into(),
        "In a meeting".into(),
        "rule".into(),
    );
    assert_eq!(entries[1].action, "manual");
    assert_eq!(entries[1].status, "In a meeting");
    assert_eq!(entries[1].unlock_time, None);

    assert!(end_manual_entry(&mut entries, "2026-11-05T10:30:00".into()));
    assert_eq!(
        entries[1].unlock_time.as_deref(),
        Some("2026-11-05T10:30:00")
    );
    // The lock entry before it is untouched.
    assert_eq!(
        entries[0].unlock_time.as_deref(),
        Some("2026-11-05T09:05:00")
    );
}

#[test]
fn starting_a_manual_entry_ends_the_one_still_open() {
    let mut entries = Vec::new();
    start_manual_entry(
        &mut entries,
        "2026-11-05T10:00:00".into(),
        "Meeting".into(),
        "rule".into(),
    );
    start_manual_entry(
        &mut entries,
        "2026-11-05T10:30:00".into(),
        "Lunch".into(),
        "rule".into(),
    );
    assert_eq!(
        entries[0].unlock_time.as_deref(),
        Some("2026-11-05T10:30:00")
    );
    assert_eq!(entries[1].status, "Lunch");
    assert_eq!(entries[1].unlock_time, None);
}

#[test]
fn an_unlock_closes_the_newest_open_lock_even_after_a_manual_entry() {
    let mut entries = vec![
        lock_entry("2026-11-05T08:00:00", None),
        lock_entry("2026-11-05T09:00:00", None),
    ];
    start_manual_entry(
        &mut entries,
        "2026-11-05T09:10:00".into(),
        "Meeting".into(),
        "rule".into(),
    );
    assert!(end_lock_entry(&mut entries, "2026-11-05T09:20:00".into()));
    assert_eq!(
        entries[1].unlock_time.as_deref(),
        Some("2026-11-05T09:20:00")
    );
    assert_eq!(
        entries[0].unlock_time, None,
        "an older lock left open stays open"
    );
    assert_eq!(entries[2].unlock_time, None, "the manual entry stays open");
}

#[test]
fn deleting_a_rules_history_matches_its_id_or_an_older_entrys_status() {
    let entry = |status: &str, rule_id: Option<&str>| ActivityLogEntry {
        rule_id: rule_id.map(str::to_string),
        status: status.to_string(),
        ..lock_entry("2026-11-05T09:00:00", Some("2026-11-05T09:05:00"))
    };
    let mut entries = vec![
        entry("Toilet break", Some("toilet")),
        entry("Renamed", Some("toilet")),
        entry("Toilet break", None),
        entry("Toilet break", Some("other")),
        entry("Eating", None),
    ];
    assert_eq!(
        remove_rule_history(&mut entries, "toilet", "Toilet break"),
        3
    );
    let left: Vec<_> = entries
        .iter()
        .map(|e| (e.status.as_str(), e.rule_id.as_deref()))
        .collect();
    assert_eq!(
        left,
        vec![("Toilet break", Some("other")), ("Eating", None)]
    );
}

#[test]
fn a_lock_names_its_rule_for_the_log_only_when_the_rule_is_tracked() {
    let mut schedule = vec![rule("toilet", Trigger::Lock, &[["09:00", "17:00"]])];
    let lock = date_time(2, 10, 0);
    assert_eq!(
        lock_status(&schedule, &lock, LOCK_UNIX)
            .unwrap()
            .unwrap()
            .1
            .tracked_rule,
        None
    );
    schedule[0].track = true;
    assert_eq!(
        lock_status(&schedule, &lock, LOCK_UNIX)
            .unwrap()
            .unwrap()
            .1
            .tracked_rule
            .as_deref(),
        Some("toilet")
    );
}

#[test]
fn ending_a_manual_status_only_closes_an_open_manual_entry() {
    // An open lock entry is never closed by the manual switch.
    let mut entries = vec![lock_entry("2026-11-05T09:00:00", None)];
    assert!(!end_manual_entry(
        &mut entries,
        "2026-11-05T10:30:00".into()
    ));
    assert_eq!(entries[0].unlock_time, None);

    // A manual entry that already ended isn't changed again.
    start_manual_entry(
        &mut entries,
        "2026-11-05T10:00:00".into(),
        "In a meeting".into(),
        "rule".into(),
    );
    assert!(end_manual_entry(&mut entries, "2026-11-05T10:30:00".into()));
    assert!(!end_manual_entry(
        &mut entries,
        "2026-11-05T11:00:00".into()
    ));
    assert_eq!(
        entries[1].unlock_time.as_deref(),
        Some("2026-11-05T10:30:00")
    );
}

#[test]
fn a_lock_skips_on_demand_rules() {
    let mut schedule = bundled_schedule().expect("schedule should be valid JSON");
    for entry in schedule
        .iter_mut()
        .filter(|entry| entry.id == "unavailable")
    {
        entry.trigger = Trigger::OnDemand;
    }
    assert_eq!(
        find_schedule_for_time(&schedule, &date_time(2, 15, 45))
            .unwrap()
            .unwrap()
            .entry
            .id,
        "toilet"
    );
}

#[test]
fn an_on_demand_flag_loads_as_the_trigger_even_on_a_former_fallback() {
    let saved = r#"[
        {"id": "lunch", "char": "🍔", "status": "Eating", "delay": 0, "between": [],
            "enabled": true, "on_demand_only": true, "trigger": "lock"},
        {"id": "focus", "char": "🎧", "status": "Focus", "delay": 0, "between": [],
            "enabled": true, "on_demand_only": false, "trigger": "time"},
        {"id": "toilet", "char": "🚽", "status": "Away", "delay": 0, "between": [],
            "default": true, "enabled": true, "on_demand_only": true}]"#;
    let schedule = parse_schedule(saved).unwrap();
    assert_eq!(schedule[0].trigger, Trigger::OnDemand);
    assert_eq!(schedule[1].trigger, Trigger::Time);
    assert_eq!(
        (schedule[2].trigger, schedule[2].enabled),
        (Trigger::OnDemand, true)
    );

    let resaved = serde_json::to_value(&schedule).unwrap();
    assert_eq!(resaved[0]["trigger"], "onDemand");
    assert!(resaved[0].get("on_demand_only").is_none());
}

#[test]
fn a_former_fallback_loads_last_and_saves_without_its_flag() {
    let saved = r#"[
        {"id": "toilet", "char": "🚽", "status": "Away", "delay": 0, "between": [],
            "default": true, "enabled": true},
        {"id": "lunch", "char": "🍔", "status": "Eating", "delay": 0, "between": [],
            "default": false, "enabled": true},
        {"id": "focus", "char": "🎧", "status": "Focus", "delay": 0, "between": [],
            "enabled": true}]"#;
    let schedule = parse_schedule(saved).unwrap();
    let ids: Vec<_> = schedule.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(ids, ["lunch", "focus", "toilet"]);

    let resaved = serde_json::to_value(&schedule).unwrap();
    for entry in resaved.as_array().unwrap() {
        assert!(entry.get("default").is_none(), "{entry}");
    }
}

#[test]
fn a_rule_is_untracked_unless_saved_as_tracked() {
    let saved = r#"[
        {"id": "lunch", "char": "🍔", "status": "Eating", "delay": 0, "between": [],
            "enabled": true, "track": true},
        {"id": "focus", "char": "🎧", "status": "Focus", "delay": 0, "between": [],
            "enabled": true}]"#;
    let schedule = parse_schedule(saved).unwrap();
    let resaved = serde_json::to_value(&schedule).unwrap();
    assert_eq!(resaved[0]["track"], true);
    assert_eq!(resaved[1]["track"], false);
}

fn rule(id: &str, trigger: Trigger, between: &[[&str; 2]]) -> ScheduleEntry {
    ScheduleEntry {
        id: id.to_string(),
        emoji: String::new(),
        status: id.to_string(),
        delay: 0,
        clear_after: ClearAfter::Unlock,
        between: between
            .iter()
            .map(|range| range.map(str::to_string))
            .collect(),
        days: Days::EVERY_DAY,
        enabled: true,
        trigger,
        track: false,
    }
}

fn lunch_matches_on(days: Days, day: u32) -> bool {
    let lunch = ScheduleEntry {
        days,
        ..rule("lunch", Trigger::Lock, &[["12:00", "13:00"]])
    };
    find_schedule_for_time(&[lunch], &date_time(day, 12, 30))
        .unwrap()
        .is_some()
}

#[test]
fn a_rule_matches_only_on_its_days() {
    let mon_wed: Days = vec!["Mon".to_string(), "Wed".to_string()]
        .try_into()
        .unwrap();
    assert!(lunch_matches_on(mon_wed, 2));
    assert!(!lunch_matches_on(mon_wed, 3));
    assert!(lunch_matches_on(mon_wed, 4));
    assert!(lunch_matches_on(Days::WEEKDAYS, 6));
    assert!(!lunch_matches_on(Days::WEEKDAYS, 7));
    assert!(lunch_matches_on(Days::EVERY_DAY, 7));
    assert!(!lunch_matches_on(Days(0), 2));
}

#[test]
fn days_save_as_short_names_in_week_order() {
    let days: Days = vec!["sunday".to_string(), "Mon".to_string()]
        .try_into()
        .unwrap();
    assert_eq!(
        serde_json::to_value(days).unwrap(),
        serde_json::json!(["Mon", "Sun"])
    );
    assert!(serde_json::from_value::<Days>(serde_json::json!(["Funday"])).is_err());
}

#[test]
fn a_schedule_saved_with_weekdays_only_loads_as_days() {
    let saved = |weekdays_only| {
        format!(
            r#"[{{"id": "lunch", "char": "🍔", "status": "Eating", "delay": 0,
            "between": [], "weekdaysOnly": {weekdays_only}, "enabled": true}}]"#
        )
    };
    assert_eq!(
        parse_schedule(&saved(true)).unwrap()[0].days,
        Days::WEEKDAYS
    );
    assert_eq!(
        parse_schedule(&saved(false)).unwrap()[0].days,
        Days::EVERY_DAY
    );
}

const LOCK_UNIX: u64 = 1_800_000_000;
const HOUR: u64 = 60 * 60;

fn clearing_after(clear_after: ClearAfter, mut schedule: Vec<ScheduleEntry>) -> Vec<ScheduleEntry> {
    for entry in &mut schedule {
        entry.clear_after = clear_after;
    }
    schedule
}

fn expiry(schedule: &[ScheduleEntry], lock: NaiveDateTime) -> Option<u64> {
    find_schedule_for_time(schedule, &lock)
        .unwrap()
        .unwrap()
        .status(&lock, LOCK_UNIX)
        .expires_at
}

#[test]
fn clear_after_unlock_never_expires() {
    let schedule = clearing_after(ClearAfter::Unlock, bundled_schedule().unwrap());
    assert_eq!(expiry(&schedule, date_time(2, 12, 15)), None);
}

#[test]
fn clear_after_minutes_expires_that_long_after_the_delay() {
    let mut schedule = clearing_after(
        ClearAfter::Minutes { minutes: 30 },
        bundled_schedule().unwrap(),
    );
    for entry in &mut schedule {
        entry.delay = 90;
    }
    assert_eq!(
        expiry(&schedule, date_time(2, 12, 15)),
        Some(LOCK_UNIX + 90 + 30 * 60)
    );
}

#[test]
fn clear_after_range_end_expires_when_the_matched_range_ends() {
    let schedule = clearing_after(ClearAfter::RangeEnd, bundled_schedule().unwrap());
    assert_eq!(
        expiry(&schedule, date_time(2, 12, 15)),
        Some(LOCK_UNIX + 45 * 60),
        "Monday 12:15 in lunch, 12:00-13:00"
    );
    let mid_minute = NaiveDate::from_ymd_opt(2026, 11, 2)
        .unwrap()
        .and_hms_opt(12, 15, 30)
        .unwrap();
    assert_eq!(
        expiry(&schedule, mid_minute),
        Some(LOCK_UNIX + 45 * 60 - 30),
        "Monday 12:15:30 ends exactly at 13:00:00"
    );
    assert_eq!(
        expiry(&schedule, date_time(2, 23, 0)),
        Some(LOCK_UNIX + 8 * HOUR),
        "Monday 23:00 in unavailable, 15:30-07:00, ends the next morning"
    );
    assert_eq!(
        expiry(&schedule, date_time(7, 10, 0)),
        Some(LOCK_UNIX + 45 * HOUR),
        "Saturday 10:00 in weekend, Friday&15:00-Monday&07:00"
    );
}

#[test]
fn a_range_that_ends_where_it_starts_lasts_the_whole_day() {
    let schedule = vec![rule("all day", Trigger::Time, &[["00:00", "00:00"]])];
    let expires = |hour, minute| {
        find_active_time_rule(&schedule, &date_time(2, hour, minute), LOCK_UNIX)
            .unwrap()
            .and_then(|ranked| ranked.status.expires_at)
    };
    assert_eq!(
        expires(0, 0),
        Some(LOCK_UNIX + 24 * HOUR),
        "Monday 00:00 holds until the next midnight"
    );
    assert_eq!(
        expires(23, 59),
        Some(LOCK_UNIX + 60),
        "Monday 23:59 ends at midnight"
    );
}

#[test]
fn the_active_time_rule_is_the_first_in_list_order_whose_hours_contain_now() {
    let schedule = vec![
        rule("toilet", Trigger::Lock, &[["09:00", "17:00"]]),
        rule("focus", Trigger::Time, &[["09:00", "11:00"]]),
        rule("standup", Trigger::Time, &[["10:00", "10:15"]]),
    ];
    assert_eq!(
        find_active_time_rule(&schedule, &date_time(2, 10, 5), LOCK_UNIX).unwrap(),
        Some(Ranked {
            rank: 1,
            status: Status {
                text: "focus".to_string(),
                emoji: String::new(),
                expires_at: Some(LOCK_UNIX + 55 * 60),
            },
            tracked_rule: None,
        }),
        "Monday 10:05 is in focus and standup; focus ends at 11:00"
    );
    assert_eq!(
        find_active_time_rule(&schedule, &date_time(2, 11, 0), LOCK_UNIX).unwrap(),
        None,
        "a time frame's end is outside it"
    );
}

#[test]
fn the_active_time_rule_skips_disabled_on_demand_off_day_and_lock_rules() {
    let monday = date_time(2, 10, 0);
    let saturday = date_time(7, 10, 0);
    let active = |edit: fn(&mut ScheduleEntry), now| {
        let mut focus = rule("focus", Trigger::Time, &[["09:00", "17:00"]]);
        edit(&mut focus);
        find_active_time_rule(&[focus], &now, LOCK_UNIX)
            .unwrap()
            .is_some()
    };

    assert!(active(|_| {}, saturday));
    assert!(active(|focus| focus.days = Days::WEEKDAYS, monday));
    assert!(!active(|focus| focus.days = Days::WEEKDAYS, saturday));
    assert!(!active(|focus| focus.enabled = false, monday));
    assert!(!active(|focus| focus.trigger = Trigger::OnDemand, monday));
    assert!(!active(|focus| focus.trigger = Trigger::Lock, monday));
}

#[test]
fn rejects_an_interval_that_mixes_daily_and_weekly_bounds() {
    let dir = TempDir::new("mixed-bounds");
    let mut schedule = bundled_schedule().unwrap();
    schedule[0].between[0] = ["Friday&15:00".to_string(), "17:00".to_string()];
    assert!(write_schedule(&dir.schedule_path(), &schedule).is_err());
    assert!(!dir.schedule_path().exists());
}

fn status(text: &str) -> Status {
    Status {
        text: text.to_string(),
        emoji: String::new(),
        expires_at: None,
    }
}

/// A time rule's status that expires `minutes` after `LOCK_UNIX`.
fn timed(text: &str, minutes: u64) -> Status {
    Status {
        expires_at: Some(LOCK_UNIX + minutes * 60),
        ..status(text)
    }
}

struct Follower {
    events: UnboundedSender<bool>,
    manual: Arc<AtomicBool>,
    manual_off: Arc<Notify>,
    requested: Arc<Mutex<Vec<Status>>>,
}

impl Follower {
    /// Follows `schedule` from `start`, which is local time at `LOCK_UNIX`.
    /// Tokio's paused clock stands in for the wall clock.
    fn start(schedule: Vec<ScheduleEntry>, start: NaiveDateTime) -> Self {
        let started = Instant::now();
        let clock = move || {
            let elapsed = Instant::now() - started;
            (
                start + TimeDelta::from_std(elapsed).unwrap(),
                LOCK_UNIX + elapsed.as_secs(),
            )
        };
        let schedule = Arc::new(schedule);
        let lock_schedule = schedule.clone();
        let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
        let manual = Arc::new(AtomicBool::new(false));
        let manual_off = Arc::new(Notify::new());
        let requested = Arc::new(Mutex::new(Vec::new()));
        let gate = manual.clone();
        let seen = requested.clone();
        tokio::spawn(follow_status(
            receiver,
            manual_off.clone(),
            move || {
                let (now, unix) = clock();
                lock_status(&lock_schedule, &now, unix).unwrap()
            },
            || {},
            move || {
                let (now, unix) = clock();
                find_active_time_rule(&schedule, &now, unix).unwrap()
            },
            move || Duration::from_secs(60 - u64::from(clock().0.second())),
            move |status| {
                if !gate.load(Ordering::SeqCst) {
                    seen.lock().unwrap().push(status);
                }
            },
        ));
        Follower {
            events,
            manual,
            manual_off,
            requested,
        }
    }

    fn send(&self, is_locked: bool) {
        self.events.send(is_locked).unwrap();
    }

    /// While the manual status is on, requests are dropped, as in `request_rule_status`.
    fn set_manual(&self, on: bool) {
        self.manual.store(on, Ordering::SeqCst);
        if !on {
            self.manual_off.notify_one();
        }
    }

    fn requested(&self) -> Vec<Status> {
        self.requested.lock().unwrap().clone()
    }
}

async fn wait(d: Duration) {
    tokio::time::sleep(d).await;
    tokio::task::yield_now().await;
}

/// One lock rule, which a lock at 07:00 picks and requests after `delay` seconds.
fn lock_after(delay: u64) -> Vec<ScheduleEntry> {
    vec![ScheduleEntry {
        delay,
        ..rule("toilet", Trigger::Lock, &[["07:00", "08:00"]])
    }]
}

fn time_lunch() -> ScheduleEntry {
    rule("lunch", Trigger::Time, &[["12:00", "13:00"]])
}

fn lock_toilet() -> ScheduleEntry {
    rule("toilet", Trigger::Lock, &[["12:00", "13:00"]])
}

#[tokio::test(start_paused = true)]
async fn a_lock_requests_its_status_only_after_the_delay() {
    let follower = Follower::start(lock_after(30), date_time(2, 7, 0));
    follower.send(true);
    wait(Duration::from_secs(29)).await;
    assert!(follower.requested().is_empty());
    wait(Duration::from_secs(2)).await;
    assert_eq!(follower.requested(), vec![status("toilet")]);
}

#[tokio::test(start_paused = true)]
async fn an_unlock_before_the_delay_requests_nothing() {
    let follower = Follower::start(lock_after(30), date_time(2, 7, 0));
    follower.send(true);
    wait(Duration::from_secs(10)).await;
    follower.send(false);
    wait(Duration::from_secs(60)).await;
    assert!(follower.requested().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unlock_after_the_delay_clears_the_status() {
    let follower = Follower::start(lock_after(30), date_time(2, 7, 0));
    follower.send(true);
    wait(Duration::from_secs(31)).await;
    follower.send(false);
    wait(Duration::ZERO).await;
    assert_eq!(
        follower.requested(),
        vec![status("toilet"), Status::cleared()]
    );
}

#[tokio::test(start_paused = true)]
async fn a_lock_with_no_delay_requests_its_status_at_once() {
    let follower = Follower::start(lock_after(0), date_time(2, 7, 0));
    follower.send(true);
    wait(Duration::ZERO).await;
    assert_eq!(follower.requested(), vec![status("toilet")]);
}

#[tokio::test(start_paused = true)]
async fn a_time_rule_active_at_start_is_requested_once() {
    let mid_minute = date_time(2, 12, 30) + TimeDelta::seconds(30);
    let follower = Follower::start(vec![time_lunch()], mid_minute);
    wait(Duration::ZERO).await;
    let until_13 = Status {
        expires_at: Some(LOCK_UNIX + 29 * 60 + 30),
        ..status("lunch")
    };
    assert_eq!(follower.requested(), vec![until_13.clone()]);
    wait(Duration::from_secs(20 * 60)).await;
    assert_eq!(
        follower.requested(),
        vec![until_13],
        "each minute finds the same status, so nothing more is requested"
    );
}

#[tokio::test(start_paused = true)]
async fn a_time_rule_is_requested_when_its_time_frame_starts_and_cleared_when_it_ends() {
    let follower = Follower::start(vec![time_lunch()], date_time(2, 11, 59));
    wait(Duration::from_secs(59)).await;
    assert!(follower.requested().is_empty(), "nothing before 12:00");
    wait(Duration::from_secs(1)).await;
    assert_eq!(follower.requested(), vec![timed("lunch", 61)]);
    wait(Duration::from_secs(60 * 60)).await;
    assert_eq!(
        follower.requested(),
        vec![timed("lunch", 61), Status::cleared()],
        "cleared at 13:00"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lock_rule_listed_above_a_time_rule_wins_until_the_unlock() {
    let follower = Follower::start(vec![lock_toilet(), time_lunch()], date_time(2, 12, 30));
    wait(Duration::ZERO).await;
    follower.send(true);
    wait(Duration::from_secs(60)).await;
    follower.send(false);
    wait(Duration::ZERO).await;
    assert_eq!(
        follower.requested(),
        vec![timed("lunch", 30), status("toilet"), timed("lunch", 30)]
    );
}

#[tokio::test(start_paused = true)]
async fn a_lock_rule_listed_below_a_time_rule_changes_nothing() {
    let follower = Follower::start(vec![time_lunch(), lock_toilet()], date_time(2, 12, 30));
    follower.send(true);
    wait(Duration::from_secs(60)).await;
    follower.send(false);
    wait(Duration::ZERO).await;
    assert_eq!(follower.requested(), vec![timed("lunch", 30)]);
}

#[tokio::test(start_paused = true)]
async fn a_lock_outside_every_lock_rules_time_frame_requests_nothing() {
    let follower = Follower::start(vec![lock_toilet()], date_time(2, 7, 0));
    follower.send(true);
    wait(Duration::from_secs(60)).await;
    follower.send(false);
    wait(Duration::ZERO).await;
    assert!(follower.requested().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unlock_during_a_higher_rules_delay_keeps_the_time_status() {
    let toilet = ScheduleEntry {
        delay: 30,
        ..lock_toilet()
    };
    let follower = Follower::start(vec![toilet, time_lunch()], date_time(2, 12, 30));
    follower.send(true);
    wait(Duration::from_secs(10)).await;
    follower.send(false);
    wait(Duration::from_secs(60)).await;
    assert_eq!(follower.requested(), vec![timed("lunch", 30)]);
}

#[tokio::test(start_paused = true)]
async fn turning_the_manual_status_off_requests_the_status_it_kept_out() {
    let follower = Follower::start(vec![time_lunch()], date_time(2, 11, 59));
    follower.set_manual(true);
    wait(Duration::from_secs(2 * 60)).await;
    assert!(
        follower.requested().is_empty(),
        "lunch started at 12:00, but the manual status kept it out"
    );
    follower.set_manual(false);
    wait(Duration::ZERO).await;
    assert_eq!(follower.requested(), vec![timed("lunch", 61)]);
}

#[test]
fn accepts_https_slack_incoming_webhook_urls() {
    assert!(parse_slack_webhook("https://hooks.slack.com/services/team/channel/secret").is_some());
}

#[test]
fn rejects_non_slack_or_non_https_urls() {
    assert!(parse_slack_webhook("http://hooks.slack.com/services/team/channel/secret").is_none());
    assert!(parse_slack_webhook("https://example.com/services/team/channel/secret").is_none());
    assert!(parse_slack_webhook("not a URL").is_none());
}

#[test]
fn a_span_adds_its_seconds_to_each_slot_it_covers() {
    let mut slots = [0; super::SLOTS];
    let from = date_time(5, 0, 0);
    let to = date_time(6, 0, 0);
    add_span(
        &mut slots,
        date_time(5, 9, 10),
        date_time(5, 9, 40),
        from,
        to,
    );
    add_span(
        &mut slots,
        date_time(5, 12, 40),
        date_time(5, 13, 25),
        from,
        to,
    );
    // 9:00 is slot 36: 9:10-9:15, 9:15-9:30, 9:30-9:40.
    assert_eq!(slots[36..39], [5 * 60, 15 * 60, 10 * 60]);
    // 12:40-12:45, 12:45-13:00, 13:00-13:15, 13:15-13:25.
    assert_eq!(slots[50..54], [5 * 60, 15 * 60, 15 * 60, 10 * 60]);
    assert_eq!(slots.iter().sum::<u64>(), 75 * 60);
}

#[test]
fn a_span_across_midnight_lands_on_both_ends_of_the_day() {
    let mut slots = [0; super::SLOTS];
    add_span(
        &mut slots,
        date_time(4, 23, 30),
        date_time(5, 0, 15),
        date_time(2, 0, 0),
        date_time(9, 0, 0),
    );
    assert_eq!(
        (slots[94], slots[95], slots[0]),
        (15 * 60, 15 * 60, 15 * 60)
    );
}

#[test]
fn a_span_is_clipped_to_the_range_and_to_now() {
    let mut slots = [0; super::SLOTS];
    add_span(
        &mut slots,
        date_time(4, 23, 30),
        date_time(5, 0, 15),
        date_time(5, 0, 0),
        date_time(9, 0, 0),
    );
    add_span(
        &mut slots,
        date_time(5, 10, 0),
        date_time(5, 11, 0),
        date_time(5, 0, 0),
        date_time(5, 10, 20),
    );
    assert_eq!(
        (slots[95], slots[0], slots[40], slots[41]),
        (0, 15 * 60, 15 * 60, 5 * 60)
    );
}

#[test]
fn each_range_starts_at_midnight_on_its_first_day() {
    // 5 November 2026 is a Thursday.
    let now = date_time(5, 16, 45);
    assert_eq!(range_start("day", now).unwrap(), date_time(5, 0, 0));
    assert_eq!(range_start("week", now).unwrap(), date_time(2, 0, 0));
    assert_eq!(range_start("month", now).unwrap(), date_time(1, 0, 0));
    assert_eq!(
        range_start("year", now).unwrap(),
        NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
    );
    assert!(range_start("decade", now).is_err());
}
