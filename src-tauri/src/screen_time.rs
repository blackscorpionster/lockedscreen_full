//! The opt-in screen-time log: each stretch of time the screen was unlocked,
//! kept in `screen_time.json` in the app data directory. Like the activity log,
//! it stays on this machine.

use chrono::{Local, NaiveDateTime, TimeDelta, Timelike};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::Manager;

const HEARTBEAT: Duration = Duration::from_secs(60);

/// A longer silence than this means the app didn't run, such as during a
/// suspend that didn't lock the screen, so the session ended at `last_seen`.
const MAX_GAP: TimeDelta = TimeDelta::seconds(150);

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Session {
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
struct ScreenTimeFile {
    track: bool,
    sessions: Vec<Session>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScreenTime {
    Off,
    Locked,
    /// The last session is open, and the log says it lasted until `last_seen`.
    Active { last_seen: NaiveDateTime },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScreenEvent {
    Enable,
    Disable,
    Lock,
    Unlock,
    Heartbeat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionWrite {
    /// Starts a new session at this time.
    Open(NaiveDateTime),
    /// Moves the last session's end to this time.
    Extend(NaiveDateTime),
}

pub fn step(
    state: ScreenTime,
    event: ScreenEvent,
    now: NaiveDateTime,
) -> (ScreenTime, Option<SessionWrite>) {
    use ScreenEvent::*;
    use ScreenTime::*;
    match (state, event) {
        (Off, Enable) | (Locked, Unlock) => (Active { last_seen: now }, Some(SessionWrite::Open(now))),
        (Off, _) => (Off, None),
        (Locked, Disable) => (Off, None),
        (Locked, _) => (Locked, None),
        (Active { last_seen }, event) => {
            let missed = now < last_seen || now - last_seen > MAX_GAP;
            match (event, missed) {
                (Lock, false) => (Locked, Some(SessionWrite::Extend(now))),
                (Lock, true) => (Locked, None),
                (Disable, false) => (Off, Some(SessionWrite::Extend(now))),
                (Disable, true) => (Off, None),
                (Heartbeat, false) => (Active { last_seen: now }, Some(SessionWrite::Extend(now))),
                (Heartbeat, true) => (Active { last_seen: now }, Some(SessionWrite::Open(now))),
                (Unlock | Enable, _) => (state, None),
            }
        }
    }
}

fn apply(file: &mut ScreenTimeFile, state: ScreenTime, write: Option<SessionWrite>) {
    file.track = state != ScreenTime::Off;
    match write {
        Some(SessionWrite::Open(at)) => file.sessions.push(Session { start: at, end: at }),
        Some(SessionWrite::Extend(at)) => {
            if let Some(last) = file.sessions.last_mut() {
                last.end = at;
            }
        }
        None => {}
    }
}

struct Paths {
    log: PathBuf,
    // Written first and then renamed over the log, so a crash mid-write can't corrupt it.
    temp: PathBuf,
}

static PATHS: OnceLock<Paths> = OnceLock::new();

/// Lock events, the heartbeat and the switch all change the log, and the state
/// must match what the file says, so each change holds this.
static STATE: Mutex<ScreenTime> = Mutex::new(ScreenTime::Off);

fn read(paths: &Paths) -> Result<ScreenTimeFile, String> {
    let contents = match std::fs::read_to_string(&paths.log) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ScreenTimeFile::default()),
        Err(error) => return Err(format!("Could not read the screen time log: {error}")),
    };
    serde_json::from_str(&contents).map_err(|error| format!("Could not parse the screen time log: {error}"))
}

fn save(paths: &Paths, file: &ScreenTimeFile) -> Result<(), String> {
    let json = serde_json::to_string_pretty(file)
        .map_err(|error| format!("Could not format the screen time log: {error}"))?;
    std::fs::write(&paths.temp, json + "\n")
        .map_err(|error| format!("Could not write the screen time log: {error}"))?;
    std::fs::rename(&paths.temp, &paths.log)
        .map_err(|error| format!("Could not replace the screen time log: {error}"))
}

fn now() -> NaiveDateTime {
    let now = Local::now().naive_local();
    now.with_nanosecond(0).unwrap_or(now)
}

/// Runs `event` through the state machine and saves the change. The state moves
/// only once the save succeeds. A log that can't be read is left alone.
fn try_record(event: ScreenEvent) -> Result<(), String> {
    let paths = PATHS.get().ok_or("The screen time log isn't set up.")?;
    let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (next, write) = step(*state, event, now());
    if next == *state && write.is_none() {
        return Ok(());
    }
    let mut file = read(paths)?;
    apply(&mut file, next, write);
    save(paths, &file)?;
    *state = next;
    Ok(())
}

pub fn record(event: ScreenEvent) {
    if PATHS.get().is_none() {
        return;
    }
    if let Err(error) = try_record(event) {
        log_error!("Screen time not recorded: {error}");
    }
}

/// Finds the log and, if tracking is on, opens a session: the app starts once
/// you've signed in, so the screen is unlocked.
pub fn init(app: &tauri::App) {
    let dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            log_error!("Could not find the app data directory: {error} Screen time is disabled.");
            return;
        }
    };
    let paths = Paths {
        log: dir.join("screen_time.json"),
        temp: dir.join("screen_time.json.tmp"),
    };
    let track = match read(&paths) {
        Ok(file) => file.track,
        Err(error) => {
            log_error!("{error} Screen time is disabled.");
            return;
        }
    };
    let _ = PATHS.set(paths);
    if track {
        record(ScreenEvent::Enable);
    }
}

pub async fn heartbeat() {
    loop {
        tokio::time::sleep(HEARTBEAT).await;
        record(ScreenEvent::Heartbeat);
    }
}

/// Every recorded session, with the open one running up to `now` rather than
/// to its last heartbeat, so the chart doesn't lag by up to a minute.
pub fn sessions(now: NaiveDateTime) -> Result<Vec<Session>, String> {
    let Some(paths) = PATHS.get() else {
        return Ok(Vec::new());
    };
    let state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut sessions = read(paths)?.sessions;
    extend_open(&mut sessions, *state, now);
    Ok(sessions)
}

/// Runs the open session on to `now`, as the next heartbeat would.
fn extend_open(sessions: &mut [Session], state: ScreenTime, now: NaiveDateTime) {
    if let (ScreenTime::Active { .. }, Some(last)) = (state, sessions.last_mut())
        && let (_, Some(SessionWrite::Extend(at))) = step(state, ScreenEvent::Heartbeat, now)
    {
        last.end = at;
    }
}

#[tauri::command]
pub fn screen_time_tracking() -> bool {
    *STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) != ScreenTime::Off
}

#[tauri::command]
pub fn set_screen_time_tracking(track: bool) -> Result<(), String> {
    try_record(if track { ScreenEvent::Enable } else { ScreenEvent::Disable })
}

#[cfg(test)]
mod tests {
    use super::{ScreenEvent::*, ScreenTime::*, SessionWrite::*, step};
    use chrono::{NaiveDate, NaiveDateTime};

    fn at(hour: u32, minute: u32, second: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 5)
            .unwrap()
            .and_hms_opt(hour, minute, second)
            .unwrap()
    }

    #[test]
    fn turning_tracking_on_opens_a_session() {
        let now = at(9, 0, 0);
        assert_eq!(step(Off, Enable, now), (Active { last_seen: now }, Some(Open(now))));
    }

    #[test]
    fn nothing_is_recorded_while_tracking_is_off() {
        for event in [Disable, Lock, Unlock, Heartbeat] {
            assert_eq!(step(Off, event, at(9, 0, 0)), (Off, None));
        }
    }

    #[test]
    fn a_lock_ends_the_session_and_an_unlock_starts_the_next() {
        let active = Active { last_seen: at(9, 0, 0) };
        assert_eq!(step(active, Lock, at(9, 0, 30)), (Locked, Some(Extend(at(9, 0, 30)))));
        assert_eq!(step(Locked, Heartbeat, at(9, 5, 0)), (Locked, None));
        assert_eq!(
            step(Locked, Unlock, at(9, 10, 0)),
            (Active { last_seen: at(9, 10, 0) }, Some(Open(at(9, 10, 0))))
        );
    }

    #[test]
    fn a_heartbeat_extends_the_open_session() {
        let active = Active { last_seen: at(9, 0, 0) };
        assert_eq!(
            step(active, Heartbeat, at(9, 1, 0)),
            (Active { last_seen: at(9, 1, 0) }, Some(Extend(at(9, 1, 0))))
        );
    }

    #[test]
    fn a_missed_heartbeat_leaves_the_gap_out() {
        let active = Active { last_seen: at(9, 0, 0) };
        let resumed = at(11, 0, 0);
        assert_eq!(step(active, Heartbeat, resumed), (Active { last_seen: resumed }, Some(Open(resumed))));
        assert_eq!(step(active, Lock, resumed), (Locked, None));
        assert_eq!(step(active, Disable, resumed), (Off, None));
    }

    #[test]
    fn a_clock_moving_back_starts_a_new_session() {
        let active = Active { last_seen: at(9, 0, 0) };
        let earlier = at(8, 0, 0);
        assert_eq!(step(active, Heartbeat, earlier), (Active { last_seen: earlier }, Some(Open(earlier))));
    }

    #[test]
    fn turning_tracking_off_ends_the_session() {
        let active = Active { last_seen: at(9, 0, 0) };
        assert_eq!(step(active, Disable, at(9, 0, 40)), (Off, Some(Extend(at(9, 0, 40)))));
        assert_eq!(step(Locked, Disable, at(9, 0, 40)), (Off, None));
    }

    #[test]
    fn the_report_runs_the_open_session_up_to_now() {
        let session = |end| super::Session { start: at(9, 0, 0), end };
        let mut sessions = [session(at(9, 1, 0))];
        super::extend_open(&mut sessions, Active { last_seen: at(9, 1, 0) }, at(9, 1, 42));
        assert_eq!(sessions, [session(at(9, 1, 42))]);

        let mut stale = [session(at(9, 1, 0))];
        super::extend_open(&mut stale, Active { last_seen: at(9, 1, 0) }, at(11, 0, 0));
        assert_eq!(stale, [session(at(9, 1, 0))], "a missed heartbeat isn't counted");

        let mut locked = [session(at(9, 1, 0))];
        super::extend_open(&mut locked, Locked, at(9, 1, 42));
        assert_eq!(locked, [session(at(9, 1, 0))]);
    }

    #[test]
    fn repeated_events_change_nothing() {
        let active = Active { last_seen: at(9, 0, 0) };
        assert_eq!(step(active, Unlock, at(9, 0, 10)), (active, None));
        assert_eq!(step(active, Enable, at(9, 0, 10)), (active, None));
        assert_eq!(step(Locked, Lock, at(9, 0, 10)), (Locked, None));
    }
}
