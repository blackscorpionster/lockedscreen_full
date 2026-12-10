use std::sync::Arc;

use reqwest::{Client, Url};
use tauri::AppHandle;
use tokio::sync::{Notify, mpsc::UnboundedReceiver};

use crate::{
    active_time_rule, follow_status, lock_screen_triggered, request_rule_status, screen_time,
    status_sync::StatusSync, unlock_screen_triggered, until_next_minute,
};

pub fn spawn_watch_screen_lock(
    app: AppHandle,
    event_receiver: UnboundedReceiver<bool>,
    manual_off: Arc<Notify>,
    client: Client,
    webhook_url: Option<Url>,
    sync: StatusSync,
) {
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
}
