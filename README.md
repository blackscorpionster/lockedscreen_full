# toilet-break

Ever wondered why people aren't responding to your Slack messages? Maybe they stepped away. toilet-break sends a Slack notification when you lock or unlock your screen.

## What it does

- When you lock your screen, the app posts `Screen locked. Taking a break.` to Slack.
- When you unlock your screen, the app posts `Screen unlocked. I'm back.` to Slack.
- Notifications use a Slack incoming webhook configured through the `TOILET_BREAK_SLACK_WEBHOOK_URL` environment variable.
- Closing the window keeps the app running in the system tray. Select the tray icon to show the window or quit.

## Plans

- A private dashboard of your breaks, built from lock and unlock events. Dashboard data stays on your machine; Slack notifications send the lock/unlock event to your Slack workspace.
- Status updates in other chat apps, such as Microsoft Teams and Zoom.

## Project status

This is a hackathon project in its first stage, built with Tauri 2, React, TypeScript, and Vite. Native screen lock detection is implemented for GNOME on Linux, macOS, and Windows, with Slack incoming-webhook notifications on all three platforms.

Each rule sets your Slack status on one of three conditions, which you choose under **Conditions**. A **Screen is locked** rule sets it when you lock your screen inside the rule's time frame. A **Time frame starts** rule sets it when its time frame starts, with no lock needed, and clears it when the time frame ends. An **On demand only** rule is never set by a lock or a time frame, only from its card, so it has no time frame. When more than one rule applies, the rule higher in the list wins.

Locking the screen picks the first enabled **Screen is locked** rule, in list order, whose time frame contains the current time. Its status is set after the rule's wait, and only if the screen is still locked. A lock that matches no lock rule leaves Slack alone. Unlocking the screen clears it, or brings back the status of a **Time frame starts** rule that is still in its time frame. A lock rule listed below an active time rule leaves the time rule's status in place. A lock rule's **Clear status after** setting can also have Slack clear the status while you're still away, after 30 minutes, 1 hour, or 4 hours, or when the rule's time frame ends. The default, **When I unlock**, leaves the status until you unlock.

The sidebar has three pages. **Rules** lists your rules, and selecting one opens it in the editor beside the list. Every change saves straight away. Add a rule with **New rule**, turn a rule on or off with the switch on its card, and choose its condition under **Conditions** and its days and time ranges under **Time frame**. A new rule runs Monday to Friday. **All day** replaces the rule's time ranges with one that covers the whole day, midnight to midnight. Deleting a rule asks you to confirm first. Removing a time range happens straight away. Drag a rule by its handle to change its order, because when rules overlap the one higher in the list wins. Select a rule's emoji on its card, or double-click the card, to set that rule's status in Slack straight away. The card shows **Active now** until you select the emoji again, which brings back the status your rules want, or clears it if no rule applies. **Dashboard** shows your breaks for the day, week, month, or year, with the time and share for each status. It shows only rules you track. Its **Screen time through the day** chart stacks your active screen time and each tracked rule's breaks for each part of the day. Above the chart you choose the hours it shows, the bar size of 1 hour, 30 minutes or 15 minutes, and whether it shows the total for the range or the daily average. The app remembers these choices. Active time appears once you turn on **Track screen time** under the chart, which keeps a private log of when your screen is unlocked in `screen_time.json`, next to the activity log. It's off by default and never leaves this computer. **Connections** shows the Slack workspace you're signed in to and the status Slack shows now, and connects or disconnects Slack. The bottom of the sidebar says whether Slack is up to date.

A rule's **Local history** section tracks the rule on your dashboard. It's optional and starts off. While it's on, the app logs when the rule's status is set and for how long, in the activity log on this computer. Each entry holds the start time, the end time, which rule fired, and whether a screen lock or you set it. Nothing in the log is sent to Slack or anyone else. **View dashboard** opens **Dashboard**, and **Delete history** removes the rule's entries from the log after you confirm. Both stay greyed out until tracking is on. Time rules aren't logged, so they have no Local history section.

Each rule has its own emoji, which you choose from the emoji picker next to its label. While Slack is connected, the picker adds your workspace's custom emoji in its last tab.

Changes you make to a status in the app are saved to `status_schedule.json` in the app's config directory, which is `~/.config/com.ttg.toilet-break/` on Linux. The app starts from `src-tauri/status_schedule.json` until you first change something, so editing that file has no effect after that.

## Get started

1. Install the prerequisites for your OS from the [Tauri prerequisites guide](https://tauri.app/start/prerequisites/). Use Rust 1.85 or later, because the Rust crate uses edition 2024.
2. Install the dependencies with Yarn 4. The `packageManager` field in `package.json` pins the Yarn version, and Corepack runs that version for you. Node 25 and later don't include Corepack, so install it first if `corepack --version` fails. Don't add an npm or pnpm lockfile.

	```bash
	npm install -g corepack   # only if Corepack is missing
	corepack enable
	yarn install
	```

3. Set up the Slack app, as described in [Slack app setup](#slack-app-setup).
4. Optionally, configure your Slack incoming webhook URL in the environment. Keep it secret and never commit it:

	```bash
	export TOILET_BREAK_SLACK_WEBHOOK_URL='https://hooks.slack.com/services/your/webhook/url'
	```

5. Start the app in development mode. Tauri starts the Vite dev server on port 1420 first, then opens the app window.

	```bash
	yarn tauri dev
	```

If the variable is missing or invalid, Slack notifications are disabled and the app continues running. Slack receives a notification for each detected lock and unlock event.

## Slack app setup

The app signs you in to Slack with OAuth and PKCE, so it needs the client ID of a Slack app but no client secret.

1. Create a Slack app at [api.slack.com/apps](https://api.slack.com/apps), or open an existing one.
2. Under **OAuth & Permissions**, add these **User Token Scopes**:
   - `users.profile:write`, to set your status.
   - `users.profile:read`, to read your current status.
   - `emoji:read`, to offer your workspace's custom emoji in the emoji picker.
3. Under **OAuth & Permissions**, add this redirect URL. It must match exactly, because the app listens on this port during sign-in.

	```text
	http://localhost:53682/slack/callback
	```

4. Turn on PKCE for the app. You can't turn it off again afterwards.
5. Copy the **Client ID** from **Basic Information** into `src-tauri/.env`. The repo commits this file, because a PKCE client ID isn't a secret.

	```text
	SLACK_CLIENT_ID=1234567890.1234567890
	```

6. Run `yarn tauri dev`, then select **Connect Slack**. Your browser opens Slack's sign-in page.

## Commands

| Command | What it does |
| --- | --- |
| `yarn tauri dev` | Runs the desktop app with hot reload. |
| `yarn tauri build` | Builds a release bundle for your OS. |
| `yarn build` | Type-checks the frontend with `tsc`, then builds it into `dist/`. |
| `cargo check` | Type-checks the Rust code. Run it in `src-tauri/`. |
| `cargo test <name>` | Runs the Rust tests whose names contain `<name>`. Run it in `src-tauri/`. |

## Project layout

- `src/` holds the React frontend.
- `src-tauri/` holds the Rust backend and the Tauri config, `tauri.conf.json`.

## Editor setup

VS Code recommends the [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) and [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer) extensions when you open the repo, from `.vscode/extensions.json`.


## Activity log

The activity log is stored in your local shared directory

cat ~/.local/share/com.ttg.toilet-break/activity_log.json