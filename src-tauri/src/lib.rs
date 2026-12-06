use chrono::{DateTime, Datelike, Local, NaiveDateTime, NaiveTime, Timelike, Weekday};
use reqwest::Url;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Manager, State, WindowEvent};
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep_until};

use slack::Status;
use status_sync::StatusSync;

#[macro_use]
mod logging;
mod screen_time;
mod slack;
mod status_sync;

const SLACK_WEBHOOK_ENV: &str = "TOILET_BREAK_SLACK_WEBHOOK_URL";

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

#[tauri::command]
fn load_schedule(app: AppHandle) -> Result<Vec<ScheduleEntry>, String> {
    read_schedule(&schedule_path(&app)?)
}

#[tauri::command]
fn save_schedule(app: AppHandle, schedule: Vec<ScheduleEntry>) -> Result<(), String> {
    write_schedule(&schedule_path(&app)?, &schedule)
}

fn schedule_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|dir| dir.join("status_schedule.json"))
        .map_err(|error| format!("Could not find the app's config directory: {error}"))
}

fn bundled_schedule() -> Result<Vec<ScheduleEntry>, String> {
    parse_schedule(include_str!("../status_schedule.json"))
        .map_err(|error| format!("Failed to parse schedule file: {error}"))
}

/// Migrates schedules saved by older versions. Those saved before `days` existed
/// say `weekdaysOnly` instead. Those saved before on demand became a trigger hold
/// an `on_demand_only` flag. Those saved before the fallback rule went away mark
/// one entry `default`, which ranked below every other rule, so it moves last.
/// `ScheduleEntry` ignores unknown keys, so the `default` key itself drops on load.
fn parse_schedule(json: &str) -> serde_json::Result<Vec<ScheduleEntry>> {
    let mut entries: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_str(json)?;
    entries.sort_by_key(|entry| entry.get("default") == Some(&serde_json::Value::Bool(true)));
    for entry in &mut entries {
        if let Some(weekdays_only) = entry.remove("weekdaysOnly") {
            let days = if weekdays_only == serde_json::Value::Bool(true) {
                Days::WEEKDAYS
            } else {
                Days::EVERY_DAY
            };
            entry
                .entry("days")
                .or_insert_with(|| serde_json::to_value(days).unwrap());
        }
        if entry.remove("on_demand_only") == Some(serde_json::Value::Bool(true)) {
            entry.insert("trigger".into(), serde_json::to_value(Trigger::OnDemand).unwrap());
        }
    }
    entries
        .into_iter()
        .map(|entry| serde_json::from_value(serde_json::Value::Object(entry)))
        .collect()
}

/// Counts the screen locks and manual statuses in the current period, grouped by
/// rule and status, largest first. Entries logged before rule ids were recorded
/// have no `rule_id`, so a manual status with the same text as a schedule rule
/// shares its row.
/// range: day|week|month|year. A week starts on Monday.
#[tauri::command]
fn load_pie_report(range: String) -> Result<Vec<PieReport>, String> {
    let now = Local::now().naive_local();
    let start = range_start(&range, now)?;

    let paths = ACTIVITY_LOG
        .get()
        .ok_or("The activity log isn't set up.")?;

    // Per rule and status: (number of locks, total seconds locked).
    let mut totals = std::collections::HashMap::<(Option<String>, String), (u64, u64)>::new();
    for entry in read_activity_log(paths)? {
        let Ok(lock_time) =
            NaiveDateTime::parse_from_str(&entry.lock_time, ACTIVITY_LOG_TIME_FORMAT)
        else {
            continue;
        };
        let counted = entry.action == "lock" || entry.action == MANUAL_ACTION;
        if !counted || lock_time < start || now < lock_time {
            continue;
        }

        // A lock with no unlock yet, or an unreadable unlockTime, adds no time.
        // A negative gap, such as from a clock change, counts as zero.
        let seconds = entry
            .unlock_time
            .as_deref()
            .and_then(|time| NaiveDateTime::parse_from_str(time, ACTIVITY_LOG_TIME_FORMAT).ok())
            .map_or(0, |unlock_time| {
                (unlock_time - lock_time).num_seconds().max(0) as u64
            });

        let total = totals.entry((entry.rule_id, entry.status)).or_default();
        total.0 += 1;
        total.1 += seconds;
    }

    let mut report: Vec<PieReport> = totals
        .into_iter()
        .map(|((rule_id, status), (count, seconds))| PieReport {
            rule_id,
            status,
            count,
            seconds,
        })
        .collect();
    report.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.status.cmp(&b.status)));
    Ok(report)
}

fn read_schedule(path: &Path) -> Result<Vec<ScheduleEntry>, String> {
    match std::fs::read_to_string(path) {
        Ok(json) => parse_schedule(&json)
            .map_err(|error| format!("Failed to parse {}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => bundled_schedule(),
        Err(error) => Err(format!("Failed to read {}: {error}", path.display())),
    }
}

fn write_schedule(path: &Path, schedule: &[ScheduleEntry]) -> Result<(), String> {
    for entry in schedule {
        for interval in &entry.between {
            parse_interval(interval, &entry.id)?;
        }
    }

    let json = serde_json::to_string_pretty(schedule)
        .map_err(|error| format!("Failed to serialize the schedule: {error}"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("Failed to create {}: {error}", dir.display()))?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, json)
        .map_err(|error| format!("Failed to write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, path)
        .map_err(|error| format!("Failed to save {}: {error}", path.display()))
}

#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
struct ScheduleEntry {
    id: String,
    #[serde(rename = "char")]
    emoji: String,
    status: String,
    delay: u64,
    #[serde(rename = "clearAfter", default)]
    clear_after: ClearAfter,
    between: Vec<[String; 2]>,
    /// Missing in schedules saved before days existed and without `weekdaysOnly`.
    #[serde(default)]
    days: Days,
    enabled: bool,
    /// Missing in schedules saved before time rules existed, which read as `Lock`.
    #[serde(default)]
    trigger: Trigger,
    /// Whether the user opted in to logging this rule in the local activity log.
    #[serde(default)]
    track: bool,
}

impl ScheduleEntry {
    fn tracked_id(&self) -> Option<String> {
        self.track.then(|| self.id.clone())
    }
}

/// What sets a rule's status: a screen lock, the time frame starting, or only the
/// user, from the rule's card. A time rule ignores its `delay` and `clear_after`,
/// and its status clears when the time frame ends. The schedule never picks an
/// on-demand rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum Trigger {
    #[default]
    Lock,
    Time,
    OnDemand,
}

/// The days of the week a rule applies on, one bit per day from Monday. Stored as
/// `["Mon", "Tue", ...]`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(into = "Vec<String>", try_from = "Vec<String>")]
struct Days(u8);

impl Days {
    const WEEKDAYS: Days = Days(0b001_1111);
    const EVERY_DAY: Days = Days(0b111_1111);

    fn contains(self, day: Weekday) -> bool {
        self.0 & (1 << day.num_days_from_monday()) != 0
    }
}

impl Default for Days {
    fn default() -> Self {
        Days::EVERY_DAY
    }
}

impl From<Days> for Vec<String> {
    fn from(days: Days) -> Self {
        std::iter::successors(Some(Weekday::Mon), |day| Some(day.succ()))
            .take(7)
            .filter(|&day| days.contains(day))
            .map(|day| day.to_string())
            .collect()
    }
}

impl TryFrom<Vec<String>> for Days {
    type Error = String;

    fn try_from(names: Vec<String>) -> Result<Self, String> {
        names.iter().try_fold(Days(0), |days, name| {
            let day: Weekday = name.parse().map_err(|_| format!("'{name}' is not a day of the week."))?;
            Ok(Days(days.0 | 1 << day.num_days_from_monday()))
        })
    }
}

/// When Slack clears a status that a lock set, if the unlock hasn't cleared it first.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ClearAfter {
    #[default]
    Unlock,
    Minutes { minutes: u32 },
    RangeEnd,
}

/// The start of the current day, week, month or year. A week starts on Monday.
fn range_start(range: &str, now: NaiveDateTime) -> Result<NaiveDateTime, String> {
    let today = now.date();
    let start_date = match range {
        "day" => Some(today),
        "week" => today.checked_sub_days(chrono::Days::new(
            today.weekday().num_days_from_monday().into(),
        )),
        "month" => today.with_day(1),
        "year" => today.with_ordinal(1),
        _ => return Err(format!("Unknown range '{range}'. Use day, week, month or year.")),
    }
    .ok_or_else(|| format!("Could not work out the start of this {range}."))?;
    Ok(start_date.and_time(NaiveTime::MIN))
}

/// Minutes in each slot of the hour report. The frontend groups slots into
/// the bar size the user picks.
const SLOT_MINUTES: u32 = 15;
const SLOTS: usize = (24 * 60 / SLOT_MINUTES) as usize;

/// Adds the seconds of `start..end` that fall inside `from..to` to the slot of
/// the day they fall in. Every day of the range shares the same slots.
fn add_span(
    slots: &mut [u64; SLOTS],
    start: NaiveDateTime,
    end: NaiveDateTime,
    from: NaiveDateTime,
    to: NaiveDateTime,
) {
    let mut at = start.max(from);
    let end = end.min(to);
    while at < end {
        let slot = (at.hour() * 60 + at.minute()) / SLOT_MINUTES;
        let slot_end = at.date().and_time(NaiveTime::MIN)
            + chrono::TimeDelta::minutes(i64::from((slot + 1) * SLOT_MINUTES));
        let next = slot_end.min(end);
        slots[slot as usize] += (next - at).num_seconds().max(0) as u64;
        at = next;
    }
}

/// Screen-active and break seconds in each 15-minute slot of the day, summed
/// over the current period. Sessions and breaks are clipped to the period.
/// range: day|week|month|year.
#[tauri::command]
fn load_hour_report(range: String) -> Result<HourReport, String> {
    let now = Local::now().naive_local();
    let from = range_start(&range, now)?;

    let mut active = [0; SLOTS];
    for session in screen_time::sessions(now)? {
        add_span(&mut active, session.start, session.end, from, now);
    }

    let paths = ACTIVITY_LOG
        .get()
        .ok_or("The activity log isn't set up.")?;
    let mut breaks = Vec::<HourBreaks>::new();
    for entry in read_activity_log(paths)? {
        if entry.action != "lock" && entry.action != MANUAL_ACTION {
            continue;
        }
        let parse = |time: &str| NaiveDateTime::parse_from_str(time, ACTIVITY_LOG_TIME_FORMAT).ok();
        // An entry with no unlock yet adds no time, as in the pie report.
        let (Some(start), Some(end)) = (
            parse(&entry.lock_time),
            entry.unlock_time.as_deref().and_then(parse),
        ) else {
            continue;
        };
        let index = match breaks
            .iter()
            .position(|row| row.rule_id == entry.rule_id && row.status == entry.status)
        {
            Some(index) => index,
            None => {
                breaks.push(HourBreaks {
                    rule_id: entry.rule_id,
                    status: entry.status,
                    seconds: [0; SLOTS],
                });
                breaks.len() - 1
            }
        };
        add_span(&mut breaks[index].seconds, start, end, from, now);
    }
    breaks.retain(|row| row.seconds.iter().any(|&s| s > 0));
    Ok(HourReport {
        slot_minutes: SLOT_MINUTES,
        days: (now.date() - from.date()).num_days() + 1,
        active: active.to_vec(),
        breaks,
    })
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct HourReport {
    slot_minutes: u32,
    /// Days the period has run so far, today included, for per-day averages.
    days: i64,
    active: Vec<u64>,
    breaks: Vec<HourBreaks>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct HourBreaks {
    rule_id: Option<String>,
    status: String,
    #[serde(serialize_with = "serialize_slots")]
    seconds: [u64; SLOTS],
}

fn serialize_slots<S: serde::Serializer>(slots: &[u64; SLOTS], serializer: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&slots[..], serializer)
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PieReport {
	rule_id: Option<String>,
	status: String,
	count: u64,
	seconds: u64
}

/// A rule's status and the rule's place in the list. When rules disagree, the
/// lowest rank wins.
#[derive(Clone, Debug, PartialEq)]
struct Ranked {
    rank: usize,
    status: Status,
    /// The rule's id when the user tracks it, so a lock under it is logged.
    tracked_rule: Option<String>,
}

/// The rule picked for a moment, with the interval that contains it.
struct Match<'a> {
    entry: &'a ScheduleEntry,
    rank: usize,
    interval: Interval,
}

impl Match<'_> {
    /// The status for a lock at `lock`, the local time of `lock_unix`.
    fn status(&self, lock: &NaiveDateTime, lock_unix: u64) -> Status {
        let expires_at = match self.entry.clear_after {
            ClearAfter::Unlock => None,
            ClearAfter::Minutes { minutes } => {
                Some(lock_unix + self.entry.delay + u64::from(minutes) * 60)
            }
            ClearAfter::RangeEnd => Some(self.interval.ends_at(lock, lock_unix)),
        };
        Status {
            text: self.entry.status.clone(),
            emoji: self.entry.emoji.clone(),
            expires_at,
        }
    }
}

fn find_schedule_for_time<'a>(
    schedule: &'a [ScheduleEntry],
    now: &NaiveDateTime,
) -> Result<Option<Match<'a>>, String> {
    let lock_rules = schedule
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.enabled && entry.trigger == Trigger::Lock);
    for (rank, entry) in lock_rules {
        if let Some(interval) = matching_interval(entry, now)? {
            return Ok(Some(Match {
                entry,
                rank,
                interval,
            }));
        }
    }
    Ok(None)
}

/// The delay and status for a lock at `now`, the local time of `now_unix`.
fn lock_status(
    schedule: &[ScheduleEntry],
    now: &NaiveDateTime,
    now_unix: u64,
) -> Result<Option<(Duration, Ranked)>, String> {
    Ok(find_schedule_for_time(schedule, now)?.map(|found| {
        (
            Duration::from_secs(found.entry.delay),
            Ranked {
                rank: found.rank,
                status: found.status(now, now_unix),
                tracked_rule: found.entry.tracked_id(),
            },
        )
    }))
}

/// The first time rule in list order whose time frame contains `now`, the local
/// time of `now_unix`. Its status expires when that time frame ends.
fn find_active_time_rule(
    schedule: &[ScheduleEntry],
    now: &NaiveDateTime,
    now_unix: u64,
) -> Result<Option<Ranked>, String> {
    let time_rules = schedule
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.enabled && entry.trigger == Trigger::Time);
    for (rank, entry) in time_rules {
        if let Some(interval) = matching_interval(entry, now)? {
            return Ok(Some(Ranked {
                rank,
                status: Status {
                    text: entry.status.clone(),
                    emoji: entry.emoji.clone(),
                    expires_at: Some(interval.ends_at(now, now_unix)),
                },
                tracked_rule: entry.tracked_id(),
            }));
        }
    }
    Ok(None)
}

fn matching_interval(
    entry: &ScheduleEntry,
    now: &NaiveDateTime,
) -> Result<Option<Interval>, String> {
    if !entry.days.contains(now.weekday()) {
        return Ok(None);
    }

    for interval in &entry.between {
        let interval = parse_interval(interval, &entry.id)?;
        if interval.contains(now) {
            return Ok(Some(interval));
        }
    }

    Ok(None)
}

enum Bound {
    Daily(u32),
    Weekly(u32),
}

/// Both ends of an interval are minutes of the day, or both are minutes of the week.
enum Interval {
    Daily(u32, u32),
    Weekly(u32, u32),
}

impl Interval {
    /// `now`, the start and the end as minutes into the day or week, and that cycle's length.
    fn on_cycle(&self, now: &NaiveDateTime) -> (u32, u32, u32, u32) {
        let minute_of_day = now.hour() * 60 + now.minute();
        match *self {
            Interval::Daily(start, end) => (minute_of_day, start, end, 24 * 60),
            Interval::Weekly(start, end) => (
                now.weekday().num_days_from_monday() * 24 * 60 + minute_of_day,
                start,
                end,
                7 * 24 * 60,
            ),
        }
    }

    fn contains(&self, now: &NaiveDateTime) -> bool {
        let (at, start, end, _) = self.on_cycle(now);
        is_within_range(at, start, end)
    }

    /// The Unix time when the interval next ends, for `now` at `now_unix`. It is
    /// the same for every moment inside the interval. An interval whose start is
    /// its end lasts a whole cycle, so at its end it ends a cycle later, not now.
    fn ends_at(&self, now: &NaiveDateTime, now_unix: u64) -> u64 {
        let (at, _, end, cycle) = self.on_cycle(now);
        let minutes = (end + cycle - at - 1) % cycle + 1;
        now_unix + u64::from(minutes) * 60 - u64::from(now.second())
    }
}

fn parse_interval([start, end]: &[String; 2], schedule_id: &str) -> Result<Interval, String> {
    match (parse_bound(start, schedule_id)?, parse_bound(end, schedule_id)?) {
        (Bound::Daily(start), Bound::Daily(end)) => Ok(Interval::Daily(start, end)),
        (Bound::Weekly(start), Bound::Weekly(end)) => Ok(Interval::Weekly(start, end)),
        _ => Err(format!(
            "'{start}' and '{end}' in schedule '{schedule_id}' must both be 'HH:MM' or both be 'Day&HH:MM'."
        )),
    }
}

fn parse_bound(value: &str, schedule_id: &str) -> Result<Bound, String> {
    if value.contains('&') {
        parse_weekly_time(value, schedule_id).map(Bound::Weekly)
    } else {
        parse_time(value, schedule_id).map(Bound::Daily)
    }
}

fn parse_time(value: &str, schedule_id: &str) -> Result<u32, String> {
    let time = NaiveTime::parse_from_str(value, "%H:%M")
        .map_err(|error| format!("Invalid time '{value}' in schedule '{schedule_id}': {error}"))?;
    Ok(time.hour() * 60 + time.minute())
}

fn parse_weekly_time(value: &str, schedule_id: &str) -> Result<u32, String> {
    let (day, time) = value.split_once('&').ok_or_else(|| {
        format!("Expected 'Day&HH:MM' in schedule '{schedule_id}', got '{value}'.")
    })?;
    let day = match day.to_ascii_lowercase().as_str() {
        "monday" | "mon" => 0,
        "tuesday" | "tue" => 1,
        "wednesday" | "wed" => 2,
        "thursday" | "thu" => 3,
        "friday" | "fri" => 4,
        "saturday" | "sat" => 5,
        "sunday" | "sun" => 6,
        _ => {
            return Err(format!(
                "Invalid weekday '{day}' in schedule '{schedule_id}'."
            ));
        }
    };
    Ok(day * 24 * 60 + parse_time(time, schedule_id)?)
}

fn is_within_range(current: u32, start: u32, end: u32) -> bool {
    if start < end {
        start <= current && current < end
    } else if start > end {
        current >= start || current < end
    } else {
        true
    }
}

fn saved_schedule(app: &AppHandle) -> Option<Vec<ScheduleEntry>> {
    schedule_path(app)
        .and_then(|path| read_schedule(&path))
        .map_err(|error| log_error!("{error}"))
        .ok()
}

fn unix_seconds(now: &DateTime<Local>) -> u64 {
    u64::try_from(now.timestamp()).unwrap_or(0)
}

/// Finds the schedule entry for a lock at `now`, and returns its delay and Slack status.
fn matching_status(app: &AppHandle, now: &DateTime<Local>) -> Option<(Duration, Ranked)> {
    let schedule = saved_schedule(app)?;
    lock_status(&schedule, &now.naive_local(), unix_seconds(now))
        .map_err(|error| log_error!("Could not find a schedule entry: {error}"))
        .ok()
        .flatten()
}

fn active_time_rule(app: &AppHandle) -> Option<Ranked> {
    let now = Local::now();
    let schedule = saved_schedule(app)?;
    find_active_time_rule(&schedule, &now.naive_local(), unix_seconds(&now))
        .map_err(|error| log_error!("Could not check the time rules: {error}"))
        .ok()
        .flatten()
}

/// How long until the next wall-clock minute, when a time rule can start or end.
fn until_next_minute() -> Duration {
    let into_minute = Local::now().timestamp_millis().rem_euclid(60_000) as u64;
    Duration::from_millis(60_000 - into_minute)
}

fn request_status(sync: &StatusSync, status: Status) {
    if status == Status::cleared() {
        log_info!("Unsetting Slack status.");
    } else {
        log_info!("Reporting new status to slack: \"{}\"", status.text);
    }
    sync.request(status);
}

/// Requests a status change caused by the rules, unless the manual status is on.
/// Then the user's manual status stays, and unlocking doesn't clear it.
fn request_rule_status(sync: &StatusSync, status: Status) {
    if MANUAL_STATUS_ON.load(Ordering::SeqCst) {
        log_info!("Manual status is on, so the Slack status is kept.");
        return;
    }
    request_status(sync, status);
}

/// The screen lock as the status follower tracks it.
enum ScreenLock {
    Unlocked,
    /// The lock's rule is still in its delay, so its status isn't wanted yet.
    Waiting { until: Instant, candidate: Ranked },
    /// `candidate` is `None` when no rule matched the lock, or the manual status was on.
    Locked { candidate: Option<Ranked> },
}

impl ScreenLock {
    fn candidate(&self) -> Option<&Ranked> {
        match self {
            ScreenLock::Locked { candidate } => candidate.as_ref(),
            ScreenLock::Unlocked | ScreenLock::Waiting { .. } => None,
        }
    }
}

/// The status of the lowest-ranked rule whose condition holds, or `None` when no
/// rule holds.
fn wanted_status(time_rule: Option<&Ranked>, lock: Option<&Ranked>) -> Option<Status> {
    [time_rule, lock]
        .into_iter()
        .flatten()
        .min_by_key(|candidate| candidate.rank)
        .map(|candidate| candidate.status.clone())
}

/// Keeps Slack on the status the rules want, and requests a status only when that
/// changes. It wakes on lock and unlock events, when a lock's delay passes, at each
/// wall-clock minute, after `until_tick`, when a time rule can start or end, and
/// when the manual status turns off.
async fn follow_status(
    mut events: UnboundedReceiver<bool>,
    manual_off: Arc<Notify>,
    mut on_lock: impl FnMut() -> Option<(Duration, Ranked)>,
    mut on_unlock: impl FnMut(),
    mut active_time_rule: impl FnMut() -> Option<Ranked>,
    until_tick: impl Fn() -> Duration,
    request: impl Fn(Status),
) {
    let mut lock = ScreenLock::Unlocked;
    // Starts as None, so starting the app leaves Slack alone unless a time rule holds.
    let mut last: Option<Status> = None;
    loop {
        let wanted = wanted_status(active_time_rule().as_ref(), lock.candidate());
        if wanted != last {
            request(wanted.clone().unwrap_or_else(Status::cleared));
            last = wanted;
        }

        let delay_end = match &lock {
            ScreenLock::Waiting { until, .. } => Some(*until),
            ScreenLock::Unlocked | ScreenLock::Locked { .. } => None,
        };
        let tick = Instant::now() + until_tick();
        tokio::select! {
            event = events.recv() => {
                let Some(is_locked) = event else {
                    return;
                };
                lock = match (lock, is_locked) {
                    (ScreenLock::Unlocked, true) => match on_lock() {
                        Some((delay, candidate)) => ScreenLock::Waiting {
                            until: Instant::now() + delay,
                            candidate,
                        },
                        None => ScreenLock::Locked { candidate: None },
                    },
                    (ScreenLock::Waiting { candidate, .. }, false) => {
                        on_unlock();
                        log_info!(
                            "Unlocked before the delay; \"{}\" was not reported to Slack.",
                            candidate.status.text
                        );
                        ScreenLock::Unlocked
                    }
                    (ScreenLock::Locked { .. }, false) => {
                        on_unlock();
                        ScreenLock::Unlocked
                    }
                    (unchanged, _) => unchanged,
                };
            }
            () = sleep_until(delay_end.unwrap_or(tick)), if delay_end.is_some() => {
                if let ScreenLock::Waiting { candidate, .. } = lock {
                    lock = ScreenLock::Locked { candidate: Some(candidate) };
                }
            }
            () = sleep_until(tick) => {}
            () = manual_off.notified() => {
                // The manual status dropped the requests made while it was on, so
                // Slack may not show `last`.
                last = None;
            }
        }
    }
}

/// Where the activity log lives: the app's data directory, which comes from the app
/// identifier in `tauri.conf.json`. The log holds personal break times, so it stays
/// on this machine.
struct ActivityLogPaths {
    log: PathBuf,
    // Written first and then renamed over the log, so a crash mid-write can't corrupt it.
    temp: PathBuf,
}

/// Set once in `setup`. While it's unset, events aren't logged.
static ACTIVITY_LOG: OnceLock<ActivityLogPaths> = OnceLock::new();

const ACTIVITY_LOG_TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%S";

/// Finds the app data directory, creates it if needed, and creates the activity log
/// in it as an empty JSON array if the log doesn't exist yet. An existing log is left untouched.
fn init_activity_log(app: &tauri::App) -> Result<(), String> {
    use std::io::Write;

    let dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Could not find the app data directory: {error}"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;

    let paths = ActivityLogPaths {
        log: dir.join("activity_log.json"),
        temp: dir.join("activity_log.json.tmp"),
    };

    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&paths.log)
    {
        Ok(mut file) => file.write_all(b"[]\n").map_err(|error| {
            format!("Could not write the new activity log at {}: {error}", paths.log.display())
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(format!(
                "Could not create the activity log at {}: {error}",
                paths.log.display()
            ));
        }
    }

    log_info!("Activity log: {}", paths.log.display());
    let _ = ACTIVITY_LOG.set(paths);
    Ok(())
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ActivityLogEntry {
    lock_time: String,
    action: String,
    status: String,
    /// Missing in entries logged before rule ids were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unlock_time: Option<String>,
}

fn read_activity_log(paths: &ActivityLogPaths) -> Result<Vec<ActivityLogEntry>, String> {
    let contents = match std::fs::read_to_string(&paths.log) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Could not read the activity log: {error}")),
    };
    if contents.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&contents)
        .map_err(|error| format!("Could not parse the activity log: {error}"))
}

fn save_activity_log(
    paths: &ActivityLogPaths,
    entries: &[ActivityLogEntry],
) -> Result<(), String> {
    let json = serde_json::to_string_pretty(entries)
        .map_err(|error| format!("Could not format the activity log: {error}"))?;
    std::fs::write(&paths.temp, json + "\n")
        .map_err(|error| format!("Could not write the activity log: {error}"))?;
    std::fs::rename(&paths.temp, &paths.log)
        .map_err(|error| format!("Could not replace the activity log: {error}"))
}

/// Reads the activity log, applies `change`, and saves the log if `change` returns true.
/// A log that can't be read is left alone, so a parse error never wipes earlier entries.
fn update_activity_log(what: &str, change: impl FnOnce(&mut Vec<ActivityLogEntry>) -> bool) {
    if ACTIVITY_LOG.get().is_none() {
        log_error!("Activity log isn't set up; '{what}' not logged.");
        return;
    }
    if let Err(error) = try_update_activity_log(|entries| (change(entries), ())) {
        log_error!("{error}");
    }
}

/// Lock and unlock events and the app's commands change the log from different
/// threads, so each read-modify-write holds this.
static ACTIVITY_LOG_WRITE: Mutex<()> = Mutex::new(());

/// Reads the activity log, applies `change`, and saves the log if `change` says so.
fn try_update_activity_log<T>(
    change: impl FnOnce(&mut Vec<ActivityLogEntry>) -> (bool, T),
) -> Result<T, String> {
    let paths = ACTIVITY_LOG
        .get()
        .ok_or("The activity log isn't set up.")?;
    let _guard = ACTIVITY_LOG_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut entries = read_activity_log(paths)?;
    let (changed, result) = change(&mut entries);
    if changed {
        save_activity_log(paths, &entries)?;
    }
    Ok(result)
}

fn is_open(entry: &ActivityLogEntry) -> bool {
    entry.unlock_time.as_deref().is_none_or(str::is_empty)
}

/// Ends the newest lock entry that's still open. Returns false if there's none.
/// A manual entry started during the lock doesn't hide it.
fn end_lock_entry(entries: &mut [ActivityLogEntry], time: String) -> bool {
    match entries
        .iter_mut()
        .rev()
        .find(|entry| entry.action == "lock" && is_open(entry))
    {
        Some(entry) => {
            entry.unlock_time = Some(time);
            true
        }
        None => false,
    }
}

/// Removes every entry of the rule: those with its id, and older ones that have
/// no id but its status text. Returns how many it removed.
fn remove_rule_history(entries: &mut Vec<ActivityLogEntry>, rule_id: &str, status: &str) -> usize {
    let before = entries.len();
    entries.retain(|entry| match &entry.rule_id {
        Some(id) => id != rule_id,
        None => entry.status != status,
    });
    before - entries.len()
}

/// Deletes the rule's entries from the activity log, and returns how many it deleted.
#[tauri::command]
fn delete_rule_history(rule_id: String, status: String) -> Result<usize, String> {
    let removed = try_update_activity_log(|entries| {
        let removed = remove_rule_history(entries, &rule_id, &status);
        (removed > 0, removed)
    })?;
    log_info!("Deleted {removed} activity log entries for one rule.");
    Ok(removed)
}

/// True while a logged lock entry waits for its unlock. A lock under an untracked
/// rule isn't logged, so its unlock must not close an older entry.
static LOCK_LOGGED: AtomicBool = AtomicBool::new(false);

const MANUAL_ACTION: &str = "manual";

/// True while the status was set by hand from the app's switch. Screen locks and
/// unlocks aren't logged then, because the manual status overrides them.
static MANUAL_STATUS_ON: AtomicBool = AtomicBool::new(false);

/// Starts a manual entry, which uses `lockTime` and `unlockTime` as its start and end.
/// A manual entry that is still open ends at `time`.
fn start_manual_entry(
    entries: &mut Vec<ActivityLogEntry>,
    time: String,
    status: String,
    rule_id: String,
) {
    end_manual_entry(entries, time.clone());
    entries.push(ActivityLogEntry {
        lock_time: time,
        action: MANUAL_ACTION.to_string(),
        status,
        rule_id: Some(rule_id),
        unlock_time: None,
    });
}

/// Ends the most recent manual entry that's still open. Returns false if there's none.
fn end_manual_entry(entries: &mut [ActivityLogEntry], time: String) -> bool {
    match entries
        .iter_mut()
        .rev()
        .find(|entry| entry.action == MANUAL_ACTION && is_open(entry))
    {
        Some(entry) => {
            entry.unlock_time = Some(time);
            true
        }
        None => false,
    }
}

/// Wakes the status follower when the manual status turns off.
struct ManualStatusOff(Arc<Notify>);

/// Called by the app when its manual status turns on, changes, or turns off.
/// On ends any open "manual" entry and, when the rule is tracked, starts one with
/// `status`, so a change from one manual status to another is a single call. Off
/// ends the open entry and wakes the follower to restore the rules' status.
#[tauri::command]
fn log_manual_status(
    active: bool,
    status: String,
    rule_id: String,
    track: bool,
    manual_off: State<'_, ManualStatusOff>,
) {
    MANUAL_STATUS_ON.store(active, Ordering::SeqCst);
    let time = Local::now()
        .naive_local()
        .format(ACTIVITY_LOG_TIME_FORMAT)
        .to_string();
    update_activity_log(MANUAL_ACTION, move |entries| {
        if active && track {
            start_manual_entry(entries, time, status, rule_id);
            true
        } else if end_manual_entry(entries, time) {
            true
        } else {
            log_info!("Manual status end not logged: no open manual entry to close.");
            false
        }
    });
    if !active {
        manual_off.0.notify_one();
    }
}

fn lock_screen_triggered(
    app: &AppHandle,
    client: &reqwest::Client,
    webhook_url: Option<&Url>,
) -> Option<(Duration, Ranked)> {
    screen_time::record(screen_time::ScreenEvent::Lock);
    let now = Local::now();
    log_info!("Screen lock event detected natively via Workspace Signal!");
    send_slack_notification(
        client.clone(),
        webhook_url.cloned(),
        "lock",
        "Screen locked. Taking a break.",
    );

    // The manual status overrides the schedule: no lock entry and no status change.
    if MANUAL_STATUS_ON.load(Ordering::SeqCst) {
        log_info!("Manual status is on, so the lock isn't logged and the Slack status is kept.");
        return None;
    }

    let matched = matching_status(app, &now);
    if let Some((delay, candidate)) = &matched {
        if !delay.is_zero() {
            log_info!(
                "Waiting {}s before reporting \"{}\" to Slack.",
                delay.as_secs(),
                candidate.status.text
            );
        }
    }
    let tracked = matched
        .as_ref()
        .and_then(|(_, candidate)| Some((candidate.tracked_rule.clone()?, candidate.status.text.clone())));
    if let Some((rule_id, status)) = tracked {
        let time = now.naive_local().format(ACTIVITY_LOG_TIME_FORMAT).to_string();
        let logged = try_update_activity_log(move |entries| {
            entries.push(ActivityLogEntry {
                lock_time: time,
                action: "lock".to_string(),
                status,
                rule_id: Some(rule_id),
                unlock_time: None,
            });
            (true, ())
        });
        match logged {
            Ok(()) => LOCK_LOGGED.store(true, Ordering::SeqCst),
            Err(error) => log_error!("{error}"),
        }
    } else {
        log_info!("No tracked rule matched the lock, so it isn't logged.");
    }
    matched
}

fn unlock_screen_triggered(client: &reqwest::Client, webhook_url: Option<&Url>) {
    screen_time::record(screen_time::ScreenEvent::Unlock);
    let now = Local::now().naive_local();
    log_info!("Screen was unlocked.");
    if LOCK_LOGGED.swap(false, Ordering::SeqCst) {
        let time = now.format(ACTIVITY_LOG_TIME_FORMAT).to_string();
        update_activity_log("unlock", move |entries| {
            let ended = end_lock_entry(entries, time);
            if !ended {
                log_info!("Unlock not logged: no open lock entry to close.");
            }
            ended
        });
    }
    send_slack_notification(
        client.clone(),
        webhook_url.cloned(),
        "unlock",
        "Screen unlocked. I'm back.",
    );
}

fn parse_slack_webhook(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("hooks.slack.com")
        && url.path().starts_with("/services/"))
    .then_some(url)
}

fn configured_slack_webhook() -> Option<Url> {
    match std::env::var(SLACK_WEBHOOK_ENV) {
        Ok(value) => match parse_slack_webhook(&value) {
            Some(url) => Some(url),
            None => {
                log_error!(
                    "{SLACK_WEBHOOK_ENV} is not a valid Slack incoming webhook URL; notifications are disabled."
                );
                None
            }
        },
        Err(std::env::VarError::NotPresent) => {
            log_error!("{SLACK_WEBHOOK_ENV} is not set; Slack notifications are disabled.");
            None
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            log_error!(
                "{SLACK_WEBHOOK_ENV} must contain a valid URL; Slack notifications are disabled."
            );
            None
        }
    }
}

fn send_slack_notification(
    client: reqwest::Client,
    webhook_url: Option<Url>,
    event: &'static str,
    text: &'static str,
) {
    let Some(webhook_url) = webhook_url else {
        return;
    };

    tokio::spawn(async move {
        match client
            .post(webhook_url)
            .timeout(Duration::from_secs(10))
            .json(&serde_json::json!({ "text": text }))
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                log_info!("Slack {event} notification sent.");
            }
            Ok(response) => {
                log_error!(
                    "Slack {event} notification failed with HTTP status {}.",
                    response.status()
                );
            }
            Err(error) => {
                let reason = if error.is_timeout() {
                    "timed out"
                } else if error.is_connect() {
                    "could not connect"
                } else {
                    "failed"
                };
                log_error!("Slack {event} notification {reason}.");
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let webhook_url = configured_slack_webhook();
    let client = reqwest::Client::new();

    tauri::Builder::default()
        .setup(move |app| {
            let show = tauri::menu::MenuItem::with_id(
                app,
                "show",
                "Show Toilet Break",
                true,
                None::<&str>,
            )?;
            let quit = tauri::menu::MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app, &[&show, &quit])?;
            let icon = app
                .default_window_icon()
                .ok_or("The default window icon is not configured.")?
                .clone();
            tauri::tray::TrayIconBuilder::new()
                .icon(icon)
                .tooltip("Toilet Break")
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            if let Err(error) = window.show() {
                                log_error!("Could not show the main window: {error}");
                            } else if let Err(error) = window.set_focus() {
                                log_error!("Could not focus the main window: {error}");
                            }
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            if let Err(error) = init_activity_log(app) {
                log_error!("{error} Activity logging is disabled.");
            }
            screen_time::init(app);

            let sync = StatusSync::start(app.handle().clone());
            app.manage(sync.clone());

            let (event_sender, event_receiver) = tokio::sync::mpsc::unbounded_channel();
            ls_os_screen_listener::start(event_sender);
            let manual_off = Arc::new(Notify::new());
            app.manage(ManualStatusOff(manual_off.clone()));

            let webhook_url = webhook_url.clone();
            let client = client.clone();
            let app = app.handle().clone();
            std::thread::spawn(move || {
                let runtime = match tokio::runtime::Runtime::new() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log_error!("Could not start Slack notification runtime: {error}");
                        return;
                    }
                };
                runtime.spawn(screen_time::heartbeat());
                runtime.block_on(follow_status(
                    event_receiver,
                    manual_off,
                    || lock_screen_triggered(&app, &client, webhook_url.as_ref()),
                    || unlock_screen_triggered(&client, webhook_url.as_ref()),
                    || active_time_rule(&app),
                    until_next_minute,
                    |status| request_rule_status(&sync, status),
                ));
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    if let Err(error) = window.hide() {
                        log_error!("Could not hide the main window: {error}");
                    }
                }
            }
        })
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            greet,
            load_schedule,
            load_pie_report,
            load_hour_report,
            screen_time::screen_time_tracking,
            screen_time::set_screen_time_tracking,
            delete_rule_history,
            log_manual_status,
            save_schedule,
            status_sync::slack_connect,
            slack::slack_connection,
            slack::slack_current_status,
            slack::slack_custom_emoji,
            slack::slack_disconnect,
            status_sync::slack_request_status,
            status_sync::slack_status_sync
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::{ClearAfter, Days, Ranked, ScheduleEntry, Status, Trigger};
    use super::{find_active_time_rule, find_schedule_for_time, follow_status, lock_status};
    use super::{add_span, range_start};
    use super::{bundled_schedule, parse_schedule, parse_slack_webhook, read_schedule, write_schedule};
    use super::{ActivityLogEntry, end_lock_entry, end_manual_entry, remove_rule_history, start_manual_entry};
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
            let dir =
                std::env::temp_dir().join(format!("toilet-break-{test}-{}", std::process::id()));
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
        let schedule = vec![lock_toilet(), rule("focus", Trigger::Time, &[["07:00", "08:00"]])];
        assert_eq!(lock_status(&schedule, &date_time(2, 7, 30), LOCK_UNIX), Ok(None));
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
        for entry in schedule.iter_mut().filter(|entry| entry.id == "unavailable") {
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
        let mut entries = vec![lock_entry("2026-11-05T09:00:00", Some("2026-11-05T09:05:00"))];
        start_manual_entry(&mut entries, "2026-11-05T10:00:00".into(), "In a meeting".into(), "rule".into());
        assert_eq!(entries[1].action, "manual");
        assert_eq!(entries[1].status, "In a meeting");
        assert_eq!(entries[1].unlock_time, None);

        assert!(end_manual_entry(&mut entries, "2026-11-05T10:30:00".into()));
        assert_eq!(entries[1].unlock_time.as_deref(), Some("2026-11-05T10:30:00"));
        // The lock entry before it is untouched.
        assert_eq!(entries[0].unlock_time.as_deref(), Some("2026-11-05T09:05:00"));
    }

    #[test]
    fn starting_a_manual_entry_ends_the_one_still_open() {
        let mut entries = Vec::new();
        start_manual_entry(&mut entries, "2026-11-05T10:00:00".into(), "Meeting".into(), "rule".into());
        start_manual_entry(&mut entries, "2026-11-05T10:30:00".into(), "Lunch".into(), "rule".into());
        assert_eq!(
            entries[0].unlock_time.as_deref(),
            Some("2026-11-05T10:30:00")
        );
        assert_eq!(entries[1].status, "Lunch");
        assert_eq!(entries[1].unlock_time, None);
    }

    #[test]
    fn an_unlock_closes_the_newest_open_lock_even_after_a_manual_entry() {
        let mut entries = vec![lock_entry("2026-11-05T08:00:00", None), lock_entry("2026-11-05T09:00:00", None)];
        start_manual_entry(&mut entries, "2026-11-05T09:10:00".into(), "Meeting".into(), "rule".into());
        assert!(end_lock_entry(&mut entries, "2026-11-05T09:20:00".into()));
        assert_eq!(entries[1].unlock_time.as_deref(), Some("2026-11-05T09:20:00"));
        assert_eq!(entries[0].unlock_time, None, "an older lock left open stays open");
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
        assert_eq!(remove_rule_history(&mut entries, "toilet", "Toilet break"), 3);
        let left: Vec<_> = entries.iter().map(|e| (e.status.as_str(), e.rule_id.as_deref())).collect();
        assert_eq!(left, vec![("Toilet break", Some("other")), ("Eating", None)]);
    }

    #[test]
    fn a_lock_names_its_rule_for_the_log_only_when_the_rule_is_tracked() {
        let mut schedule = vec![rule("toilet", Trigger::Lock, &[["09:00", "17:00"]])];
        let lock = date_time(2, 10, 0);
        assert_eq!(lock_status(&schedule, &lock, LOCK_UNIX).unwrap().unwrap().1.tracked_rule, None);
        schedule[0].track = true;
        assert_eq!(
            lock_status(&schedule, &lock, LOCK_UNIX).unwrap().unwrap().1.tracked_rule.as_deref(),
            Some("toilet")
        );
    }

    #[test]
    fn ending_a_manual_status_only_closes_an_open_manual_entry() {
        // An open lock entry is never closed by the manual switch.
        let mut entries = vec![lock_entry("2026-11-05T09:00:00", None)];
        assert!(!end_manual_entry(&mut entries, "2026-11-05T10:30:00".into()));
        assert_eq!(entries[0].unlock_time, None);

        // A manual entry that already ended isn't changed again.
        start_manual_entry(&mut entries, "2026-11-05T10:00:00".into(), "In a meeting".into(), "rule".into());
        assert!(end_manual_entry(&mut entries, "2026-11-05T10:30:00".into()));
        assert!(!end_manual_entry(&mut entries, "2026-11-05T11:00:00".into()));
        assert_eq!(entries[1].unlock_time.as_deref(), Some("2026-11-05T10:30:00"));
    }

    #[test]
    fn a_lock_skips_on_demand_rules() {
        let mut schedule = bundled_schedule().expect("schedule should be valid JSON");
        for entry in schedule.iter_mut().filter(|entry| entry.id == "unavailable") {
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
        assert_eq!((schedule[2].trigger, schedule[2].enabled), (Trigger::OnDemand, true));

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
        let mon_wed: Days = vec!["Mon".to_string(), "Wed".to_string()].try_into().unwrap();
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
        let days: Days = vec!["sunday".to_string(), "Mon".to_string()].try_into().unwrap();
        assert_eq!(serde_json::to_value(days).unwrap(), serde_json::json!(["Mon", "Sun"]));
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
        assert_eq!(parse_schedule(&saved(true)).unwrap()[0].days, Days::WEEKDAYS);
        assert_eq!(parse_schedule(&saved(false)).unwrap()[0].days, Days::EVERY_DAY);
    }

    const LOCK_UNIX: u64 = 1_800_000_000;
    const HOUR: u64 = 60 * 60;

    fn clearing_after(
        clear_after: ClearAfter,
        mut schedule: Vec<ScheduleEntry>,
    ) -> Vec<ScheduleEntry> {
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
        assert!(
            parse_slack_webhook("https://hooks.slack.com/services/team/channel/secret").is_some()
        );
    }

    #[test]
    fn rejects_non_slack_or_non_https_urls() {
        assert!(
            parse_slack_webhook("http://hooks.slack.com/services/team/channel/secret").is_none()
        );
        assert!(parse_slack_webhook("https://example.com/services/team/channel/secret").is_none());
        assert!(parse_slack_webhook("not a URL").is_none());
    }

    #[test]
    fn a_span_adds_its_seconds_to_each_slot_it_covers() {
        let mut slots = [0; super::SLOTS];
        let from = date_time(5, 0, 0);
        let to = date_time(6, 0, 0);
        add_span(&mut slots, date_time(5, 9, 10), date_time(5, 9, 40), from, to);
        add_span(&mut slots, date_time(5, 12, 40), date_time(5, 13, 25), from, to);
        // 9:00 is slot 36: 9:10-9:15, 9:15-9:30, 9:30-9:40.
        assert_eq!(slots[36..39], [5 * 60, 15 * 60, 10 * 60]);
        // 12:40-12:45, 12:45-13:00, 13:00-13:15, 13:15-13:25.
        assert_eq!(slots[50..54], [5 * 60, 15 * 60, 15 * 60, 10 * 60]);
        assert_eq!(slots.iter().sum::<u64>(), 75 * 60);
    }

    #[test]
    fn a_span_across_midnight_lands_on_both_ends_of_the_day() {
        let mut slots = [0; super::SLOTS];
        add_span(&mut slots, date_time(4, 23, 30), date_time(5, 0, 15), date_time(2, 0, 0), date_time(9, 0, 0));
        assert_eq!((slots[94], slots[95], slots[0]), (15 * 60, 15 * 60, 15 * 60));
    }

    #[test]
    fn a_span_is_clipped_to_the_range_and_to_now() {
        let mut slots = [0; super::SLOTS];
        add_span(&mut slots, date_time(4, 23, 30), date_time(5, 0, 15), date_time(5, 0, 0), date_time(9, 0, 0));
        add_span(&mut slots, date_time(5, 10, 0), date_time(5, 11, 0), date_time(5, 0, 0), date_time(5, 10, 20));
        assert_eq!((slots[95], slots[0], slots[40], slots[41]), (0, 15 * 60, 15 * 60, 5 * 60));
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
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap()
        );
        assert!(range_start("decade", now).is_err());
    }
}
