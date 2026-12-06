use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout};

use crate::slack::{self, SlackConnection, Status, StatusFailure};

/// How long requests must stop changing before one is sent. A lock and unlock
/// inside this window cancel out, and fast clicking sends only the last pick.
const SETTLE: Duration = Duration::from_millis(1500);
const EVENT: &str = "slack-status-sync";

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SyncState {
    Synced,
    Updating,
    RateLimited { retry_at_ms: u64 },
    Failed { message: String },
}

/// The latest status a caller asked for. `sign_in` changes on every Slack
/// connect, so what the worker applied for an earlier sign-in no longer counts.
#[derive(Clone, Debug, Default)]
struct Wanted {
    status: Option<Status>,
    sign_in: u64,
}

#[derive(PartialEq)]
struct Applied {
    status: Status,
    sign_in: u64,
}

impl Wanted {
    /// The status still to send, or `None` when Slack already shows it.
    fn pending(&self, applied: Option<&Applied>) -> Option<&Status> {
        self.status.as_ref().filter(|status| {
            applied.is_none_or(|a| a.sign_in != self.sign_in || &a.status != *status)
        })
    }
}

/// The one place Slack status updates come from. Callers state the status they
/// want, and a single worker sends only the latest one, so Slack's limit of 10
/// profile updates a minute isn't spent on states that were already replaced.
#[derive(Clone)]
pub struct StatusSync {
    wanted: Arc<watch::Sender<Wanted>>,
    state: Arc<watch::Sender<SyncState>>,
}

impl StatusSync {
    pub fn start(app: AppHandle) -> Self {
        let (wanted, wanted_rx) = watch::channel(Wanted::default());
        let (state, mut state_rx) = watch::channel(SyncState::Synced);
        let sync = StatusSync {
            wanted: Arc::new(wanted),
            state: Arc::new(state),
        };
        tauri::async_runtime::spawn(run(wanted_rx, sync.state.clone(), |status| async move {
            let result = slack::set_status(&status).await;
            if result.is_ok() {
                if status == Status::cleared() {
                    log_info!("Slack status cleared.");
                } else {
                    log_info!("Slack status set: \"{} {}\"", status.emoji, status.text);
                }
            }
            result
        }));
        tauri::async_runtime::spawn(async move {
            while state_rx.changed().await.is_ok() {
                let state = state_rx.borrow_and_update().clone();
                let _ = app.emit(EVENT, state);
            }
        });
        sync
    }

    pub fn request(&self, status: Status) {
        self.wanted.send_modify(|w| w.status = Some(status));
    }

    /// Called after a new Slack sign-in. Whatever was applied before may belong
    /// to another account, or may never have reached Slack, so the latest
    /// wanted status is sent again and an old failure stops showing.
    fn signed_in(&self) {
        self.state.send_if_modified(|s| {
            let failed = matches!(s, SyncState::Failed { .. });
            if failed {
                *s = SyncState::Synced;
            }
            failed
        });
        self.wanted.send_modify(|w| w.sign_in += 1);
    }
}

#[tauri::command]
pub async fn slack_connect(sync: State<'_, StatusSync>) -> Result<SlackConnection, String> {
    let connection = slack::connect().await?;
    sync.signed_in();
    Ok(connection)
}

#[tauri::command]
pub fn slack_request_status(text: String, emoji: String, sync: State<'_, StatusSync>) {
    sync.request(Status {
        text,
        emoji,
        expires_at: None,
    });
}

#[tauri::command]
pub fn slack_status_sync(sync: State<'_, StatusSync>) -> SyncState {
    sync.state.borrow().clone()
}

fn publish(state: &watch::Sender<SyncState>, next: SyncState) {
    state.send_if_modified(|s| {
        let changed = *s != next;
        if changed {
            *s = next;
        }
        changed
    });
}

async fn run<S, F>(
    mut wanted: watch::Receiver<Wanted>,
    state: Arc<watch::Sender<SyncState>>,
    mut send: S,
) where
    S: FnMut(Status) -> F,
    F: Future<Output = Result<(), StatusFailure>>,
{
    let mut applied: Option<Applied> = None;
    let mut retry: Option<(Instant, u64)> = None;
    loop {
        if let Some((deadline, retry_at_ms)) = retry.take() {
            loop {
                let busy = wanted
                    .borrow_and_update()
                    .pending(applied.as_ref())
                    .is_some();
                publish(
                    &state,
                    if busy {
                        SyncState::RateLimited { retry_at_ms }
                    } else {
                        SyncState::Synced
                    },
                );
                tokio::select! {
                    () = sleep_until(deadline) => break,
                    changed = wanted.changed() => if changed.is_err() { return },
                }
            }
        } else if wanted.changed().await.is_err() {
            return;
        }
        loop {
            let busy = wanted
                .borrow_and_update()
                .pending(applied.as_ref())
                .is_some();
            publish(
                &state,
                if busy {
                    SyncState::Updating
                } else {
                    SyncState::Synced
                },
            );
            match timeout(SETTLE, wanted.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return,
                Err(_) => break,
            }
        }
        let target = wanted.borrow_and_update().clone();
        let Some(status) = target.pending(applied.as_ref()).cloned() else {
            continue;
        };
        match send(status.clone()).await {
            Ok(()) => {
                applied = Some(Applied {
                    status,
                    sign_in: target.sign_in,
                });
                let busy = wanted.borrow().pending(applied.as_ref()).is_some();
                publish(
                    &state,
                    if busy {
                        SyncState::Updating
                    } else {
                        SyncState::Synced
                    },
                );
            }
            Err(StatusFailure::RateLimited(wait)) => {
                retry = Some((Instant::now() + wait, unix_ms() + wait.as_millis() as u64));
            }
            Err(StatusFailure::NotConnected) => {
                applied = None;
                publish(&state, SyncState::Synced);
            }
            Err(failure) => publish(
                &state,
                SyncState::Failed {
                    message: failure.into_message(),
                },
            ),
        }
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn status(text: &str) -> Status {
        Status {
            text: text.into(),
            emoji: if text.is_empty() { "" } else { ":toilet:" }.into(),
            expires_at: None,
        }
    }

    struct Harness {
        wanted: watch::Sender<Wanted>,
        state: watch::Receiver<SyncState>,
        seen: Arc<Mutex<Vec<SyncState>>>,
        sent: Arc<Mutex<Vec<Status>>>,
    }

    /// Starts the worker against a fake Slack that answers each send with the
    /// next scripted reply, then `Ok` once the script runs out.
    fn start(replies: Vec<Result<(), StatusFailure>>) -> Harness {
        let (wanted, wanted_rx) = watch::channel(Wanted::default());
        let (state, state_rx) = watch::channel(SyncState::Synced);
        let sent = Arc::new(Mutex::new(Vec::new()));
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let log = sent.clone();
        tokio::spawn(run(wanted_rx, Arc::new(state), move |s| {
            log.lock().unwrap().push(s);
            let reply = replies.lock().unwrap().next().unwrap_or(Ok(()));
            async move { reply }
        }));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut watch_state = state_rx.clone();
        let record = seen.clone();
        tokio::spawn(async move {
            while watch_state.changed().await.is_ok() {
                let s = watch_state.borrow_and_update().clone();
                record.lock().unwrap().push(s);
            }
        });
        Harness {
            wanted,
            state: state_rx,
            seen,
            sent,
        }
    }

    impl Harness {
        fn want(&self, text: &str) {
            self.wanted.send_modify(|w| w.status = Some(status(text)));
        }

        fn sign_in(&self) {
            self.wanted.send_modify(|w| w.sign_in += 1);
        }

        fn sent(&self) -> Vec<Status> {
            self.sent.lock().unwrap().clone()
        }

        fn state(&self) -> SyncState {
            self.state.borrow().clone()
        }

        /// Every state published since the last call.
        fn take_seen(&self) -> Vec<SyncState> {
            std::mem::take(&mut *self.seen.lock().unwrap())
        }
    }

    async fn wait(d: Duration) {
        tokio::time::sleep(d).await;
        tokio::task::yield_now().await;
    }

    #[tokio::test(start_paused = true)]
    async fn quick_changes_send_only_the_last_status() {
        let h = start(vec![]);
        h.want("Lunch");
        wait(Duration::from_millis(500)).await;
        h.want("Toilet break");
        wait(Duration::from_millis(100)).await;
        assert_eq!(h.state(), SyncState::Updating);
        assert!(
            h.sent().is_empty(),
            "nothing sent before the requests settle"
        );
        wait(SETTLE).await;
        assert_eq!(h.sent(), vec![status("Toilet break")]);
        assert_eq!(h.state(), SyncState::Synced);
    }

    #[tokio::test(start_paused = true)]
    async fn returning_to_the_applied_status_sends_nothing() {
        let h = start(vec![]);
        h.want("");
        wait(SETTLE * 2).await;
        h.want("Toilet break");
        wait(Duration::from_millis(200)).await;
        h.want("");
        wait(SETTLE * 2).await;
        assert_eq!(
            h.sent(),
            vec![status("")],
            "lock then quick unlock cancels out"
        );
        assert_eq!(h.state(), SyncState::Synced);
    }

    #[tokio::test(start_paused = true)]
    async fn asking_for_the_applied_status_never_shows_busy() {
        let h = start(vec![]);
        h.want("");
        wait(SETTLE * 2).await;
        h.take_seen();
        h.want("");
        wait(SETTLE * 2).await;
        assert_eq!(
            h.take_seen(),
            vec![],
            "no Updating flash when nothing is pending"
        );
        assert_eq!(h.sent().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn rate_limit_waits_retry_after_then_sends_the_latest_status() {
        let h = start(vec![Err(StatusFailure::RateLimited(Duration::from_secs(
            20,
        )))]);
        h.want("Lunch");
        wait(SETTLE * 2).await;
        assert!(
            matches!(h.state(), SyncState::RateLimited { .. }),
            "{:?}",
            h.state()
        );
        h.want("Toilet break");
        wait(Duration::from_secs(15)).await;
        assert!(
            matches!(h.state(), SyncState::RateLimited { .. }),
            "{:?}",
            h.state()
        );
        assert_eq!(h.sent().len(), 1, "no send before Retry-After passes");
        wait(Duration::from_secs(5) + SETTLE * 2).await;
        assert_eq!(h.sent(), vec![status("Lunch"), status("Toilet break")]);
        assert_eq!(h.state(), SyncState::Synced);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_during_a_rate_limit_stops_the_countdown() {
        let h = start(vec![
            Ok(()),
            Err(StatusFailure::RateLimited(Duration::from_secs(60))),
        ]);
        h.want("");
        wait(SETTLE * 2).await;
        h.want("Toilet break");
        wait(SETTLE * 2).await;
        assert!(
            matches!(h.state(), SyncState::RateLimited { .. }),
            "{:?}",
            h.state()
        );
        h.want("");
        wait(Duration::from_millis(10)).await;
        assert_eq!(
            h.state(),
            SyncState::Synced,
            "countdown stops once nothing is pending"
        );
        h.take_seen();
        wait(Duration::from_secs(70)).await;
        assert_eq!(h.take_seen(), vec![], "no busy state after the wait ends");
        assert_eq!(h.sent(), vec![status(""), status("Toilet break")]);
    }

    #[tokio::test(start_paused = true)]
    async fn other_failures_are_reported_and_the_same_status_can_be_retried() {
        let h = start(vec![Err(StatusFailure::Failed(
            "Couldn't reach Slack".into(),
        ))]);
        h.want("Lunch");
        wait(SETTLE * 2).await;
        assert_eq!(
            h.state(),
            SyncState::Failed {
                message: "Couldn't reach Slack".into()
            }
        );
        h.want("Lunch");
        wait(SETTLE * 2).await;
        assert_eq!(h.sent(), vec![status("Lunch"), status("Lunch")]);
        assert_eq!(h.state(), SyncState::Synced);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_sign_in_sends_the_status_that_never_arrived() {
        let h = start(vec![Err(StatusFailure::NotConnected)]);
        h.want("Toilet break");
        wait(SETTLE * 2).await;
        assert_eq!(h.state(), SyncState::Synced, "disconnected is quiet");
        h.sign_in();
        wait(SETTLE * 2).await;
        assert_eq!(
            h.sent(),
            vec![status("Toilet break"), status("Toilet break")]
        );
        assert_eq!(h.state(), SyncState::Synced);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_sign_in_resends_even_an_applied_status() {
        let h = start(vec![]);
        h.want("Lunch");
        wait(SETTLE * 2).await;
        h.sign_in();
        wait(SETTLE * 2).await;
        assert_eq!(
            h.sent(),
            vec![status("Lunch"), status("Lunch")],
            "the new account gets it too"
        );
    }

    #[test]
    fn sync_state_serializes_for_the_webview() {
        let json = serde_json::to_value(SyncState::RateLimited { retry_at_ms: 7 }).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "kind": "rateLimited", "retryAtMs": 7 })
        );
    }
}
