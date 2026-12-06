# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

@README.md has the product brief, setup steps, and commands.

- The break dashboard's lock and unlock events are personal. They never leave the machine and are never shared.
- Logging is opt-in per rule, through the rule's `track` flag, which defaults to `false`. A lock or manual status under an untracked rule writes no activity log entry. Time rules are never logged. New entries hold the rule's `ruleId`. Entries from before that have only its status text, so matching and deleting fall back to the text for them.
- Screen time is its own opt-in, the Dashboard's **Track screen time** switch, which defaults to off. While it's on, `src-tauri/src/screen_time.rs` records each stretch of unlocked screen in `screen_time.json` in the app data directory. A heartbeat moves the open session's end every 60 seconds, and a gap over 150 seconds, such as a suspend without a lock, starts a new session. Like the activity log, it never leaves the machine.
- Another developer is designing the lock detection. Check with the user before you choose an approach for it.
- The frontend has no test runner, linter, or formatter yet.

## Scaffold rules

- `yarn build` fails on an unused local or parameter, because `tsconfig.json` sets `strict`, `noUnusedLocals`, and `noUnusedParameters`.
- Yarn 4 installs into `node_modules`, because `.yarnrc.yml` sets `nodeLinker: node-modules` instead of Plug'n'Play. Yarn's defaults block dependency install scripts, git dependencies, and package versions published less than a day ago. Keep those defaults unless a dependency needs an exception.
- Vite runs with `strictPort` on port 1420. If another process holds the port, `tauri dev` fails instead of picking a new one.
- The Rust entry point is `run()` in `src-tauri/src/lib.rs`, and `main.rs` only calls it. Register every new `#[tauri::command]` in `tauri::generate_handler![...]` in `lib.rs`, or the frontend's `invoke()` call for it rejects.
- `src-tauri/capabilities/default.json` lists the Tauri permissions that the `main` window gets. Add a new plugin's permission there, or the frontend's calls to that plugin are denied.
- The app identifier `com.ttg.toilet-break` in `src-tauri/tauri.conf.json` names the app's data directory. Changing the identifier orphans any data already stored.
- `load_schedule` and `save_schedule` in `src-tauri/src/lib.rs` read and write `status_schedule.json` in the app's config directory, `~/.config/com.ttg.toilet-break/` on Linux. The compiled-in `src-tauri/status_schedule.json` is used only until the first save, so editing it after that changes nothing.
- Git ignores the generated `src-tauri/target/`, `src-tauri/gen/schemas/`, and `dist/` directories.

## Slack API facts

- `users.profile.set` needs a user token (`xoxp-`) with the `users.profile:write` scope. Reading the current status with `users.profile.get` needs `users.profile:read`.
- `emoji.list` needs the `emoji:read` scope. It maps each custom emoji's name to an image URL, or to `alias:<name>` for an alias. A sign-in from before the app asked for this scope gets `missing_scope`, and the picker asks the user to connect again.
- A rule's `char` holds either a Unicode emoji or a custom emoji's `:shortcode:`. Both go to Slack unchanged as `status_emoji`.
- The app gets the user token through Slack's OAuth v2 flow with PKCE, in `src-tauri/src/slack.rs`. The token is a credential. Never ask for it in chat, and never write it to a committed file.
- The token is stored as JSON in the OS keyring, under service `com.ttg.toilet-break` and user `slack`. It never reaches the webview, which only gets the workspace name.
- Slack issues this PKCE app rotating tokens. The access token expires after 12 hours, and `slack_set_status` refreshes it first with `oauth.v2.access` and `grant_type=refresh_token`, without a client secret. Each refresh token works once and expires after 30 days, so the refresh holds `SESSION_LOCK` and saves the new pair before using it. The refresh reply has the tokens at the top level, not under `authed_user`.
- Sign-in listens on fixed port 53682. The redirect URL `http://localhost:53682/slack/callback` must match the one registered in the Slack app, so changing the port or path breaks sign-in.
- The Slack client ID is compiled in. `build.rs` reads `SLACK_CLIENT_ID` from the shell environment, or else from the committed `src-tauri/.env`. The client ID is public under PKCE, so committing it is fine. Keep secrets, such as the webhook URL, out of that file.
- Send the status in the `profile` JSON argument with these fields:
  - `status_text` holds up to 100 characters. A longer value returns `too_long`.
  - `status_emoji` must be an emoji that the workspace has enabled.
  - `status_expiration` is a Unix timestamp. `0`, or leaving the field out, means the status never expires.
- A rule's `trigger` is `lock`, `time`, or `onDemand`. A rule saved without one is `lock`. The schedule never picks an `onDemand` rule. Only the rule's card sets it. Schedules saved before `onDemand` existed hold an `on_demand_only` flag instead. `parse_schedule` turns `true` into the `onDemand` trigger and drops the flag. Schedules saved before the fallback rule was removed hold `default: true` on one entry. That entry ranked below every other rule, so `parse_schedule` moves it last and drops the flag. The wanted status comes from the first rule in list order whose condition holds. A `time` rule holds while the current time is inside one of its ranges. A `lock` rule holds while the screen is locked and its delay has passed, using the rule picked at the lock. A lock outside every enabled `lock` rule's time frame picks no rule and leaves Slack alone. `follow_status` in `src-tauri/src/lib.rs` checks the time rules at each wall-clock minute, and requests a status only when the wanted one changes.
- While the manual status is on, `request_rule_status` drops the rules' requests. Turning it off with `log_manual_status` makes `follow_status` request the wanted status again. So the frontend changes from one manual status to another with a single `log_manual_status` call. Two calls would turn the manual status off between them, and a rule's status could replace the new manual one.
- A lock rule's `clearAfter` becomes the `status_expiration` of the status that a lock sets. It is computed once, at the lock. `unlock` sends `0`. `minutes` expires that many minutes after the rule's delay. `rangeEnd` expires when the time range that matched the lock ends. The unlock still clears the status, so an expiry only clears it sooner. A `time` rule ignores its `delay` and `clearAfter`, and its status always expires when its time range ends.
- To clear the status, send empty strings for both `status_text` and `status_emoji`. Clearing only one returns `must_clear_both_status_text_and_status_emoji`.
- A token can update one user's profile at most 10 times per minute. Each lock and unlock cycle uses two updates, so five quick cycles in a minute reach the limit.
