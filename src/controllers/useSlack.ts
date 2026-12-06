import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
	connectSlack,
	currentSlackStatus,
	customEmoji,
	disconnectSlack,
	logManualStatus,
	requestSlackStatus,
	type ManualLogRule,
	slackConnection,
	watchSyncState,
} from "../backend";
import { isTracked, type Rule, type RuleId } from "../model/rule";
import {
	CLEARED_STATUS,
	customEmojiNote,
	customEmojiState,
	desiredStatus,
	statusKey,
	syncReadout,
	type ConnectionState,
	type CustomEmojiState,
	type EmojiCatalog,
	type NowInSlack,
	type SyncReadout,
	type SyncState,
} from "../model/slack";

export type SlackController = {
	readonly connection: ConnectionState;
	connect(): void;
	disconnect(): void;
	/** Null while the connection is still being read. */
	readonly readout: SyncReadout | null;
	readonly nowInSlack: NowInSlack;
	readonly emoji: EmojiCatalog;
	/** The rule whose status the user set with Activate now, or null. */
	readonly manualRuleId: RuleId | null;
	/** Set (Activate now) or clear (Clear status). Selecting another rule never changes this. */
	setManualRule(id: RuleId | null): void;
};

const CLEARED_KEY = statusKey(CLEARED_STATUS);

export function useSlack(rules: readonly Rule[]): SlackController {
	const [connection, setConnection] = useState<ConnectionState>({ kind: "loading" });
	const [sync, setSync] = useState<SyncState>({ kind: "synced" });
	const [manualId, setManualId] = useState<RuleId | null>(null);
	// Starts as cleared so opening the app leaves the existing Slack status alone.
	const lastSent = useRef(CLEARED_KEY);
	const teamName = connection.kind === "connected" ? connection.teamName : null;
	const manualRuleId = rules.some((r) => r.id === manualId) ? manualId : null;
	const desired = desiredStatus(rules, manualRuleId);

	useEffect(() => {
		let active = true;
		slackConnection().then(
			(c) => {
				if (active) setConnection(c ? { kind: "connected", teamName: c.teamName } : { kind: "disconnected" });
			},
			(e: Error) => {
				if (active) setConnection({ kind: "error", message: e.message });
			},
		);
		return () => {
			active = false;
		};
	}, []);

	const applySync = useCallback((next: SyncState) => {
		setSync(next);
		if (next.kind !== "failed") return;
		// The next change resends even if it equals the request that failed.
		lastSent.current = "";
		slackConnection().then(
			(c) => {
				if (c === null) setConnection({ kind: "error", message: next.message });
			},
			() => {},
		);
	}, []);

	useEffect(() => watchSyncState(applySync), [applySync]);

	useEffect(() => {
		if (teamName === null) return;
		const status = { text: desired.text, emoji: desired.emoji };
		const key = statusKey(status);
		if (key === lastSent.current) return;
		lastSent.current = key;
		requestSlackStatus(status).catch((e: Error) => applySync({ kind: "failed", message: e.message }));
	}, [teamName, desired.text, desired.emoji, applySync]);

	const manualRule = rules.find((r) => r.id === manualRuleId);
	useManualStatusLog(manualRule ? { id: manualRule.id, label: manualRule.label, tracked: isTracked(manualRule) } : null);

	const now = useSecondTick(sync.kind === "rateLimited" ? sync.retryAt : null);
	const nowInSlack = useNowInSlack(teamName, sync.kind === "synced");
	const emoji = useCustomEmoji(teamName);

	return {
		connection,
		connect() {
			setConnection({ kind: "connecting" });
			connectSlack().then(
				(c) => {
					setSync((s) => (s.kind === "failed" ? { kind: "synced" } : s));
					setConnection({ kind: "connected", teamName: c.teamName });
				},
				(e: Error) => setConnection({ kind: "error", message: e.message }),
			);
		},
		disconnect() {
			disconnectSlack().then(
				() => {
					// Reconnecting then sends nothing, so it never touches the status in Slack.
					setManualId(null);
					lastSent.current = CLEARED_KEY;
					setConnection({ kind: "disconnected" });
				},
				(e: Error) => setConnection({ kind: "error", message: e.message }),
			);
		},
		readout: syncReadout(connection, sync, manualRuleId !== null, now),
		nowInSlack,
		emoji,
		manualRuleId,
		setManualRule: setManualId,
	};
}

/**
 * Mirrors the manual status into the activity log, again whenever its rule's
 * label or tracking changes. Switching straight from one rule to another is one
 * call, which ends the first entry and starts the next. Ending it in its own
 * call would turn the manual status off for a moment, and Rust would restore
 * the rules' status over the new manual one.
 */
function useManualStatusLog(rule: ManualLogRule | null) {
	const key = rule && JSON.stringify(rule);
	const logged = useRef<string | null>(null);
	useEffect(() => {
		if (key === logged.current) return;
		logged.current = key;
		logManualStatus(key === null ? null : JSON.parse(key)).catch((e: Error) =>
			console.error("Could not log the manual status:", e),
		);
	}, [key]);
}

/** Date.now(), refreshed every second while `until` is set. */
function useSecondTick(until: Date | null): number {
	const [now, setNow] = useState(Date.now);
	const untilMs = until?.getTime() ?? null;
	useEffect(() => {
		if (untilMs === null) return;
		setNow(Date.now());
		const id = setInterval(() => setNow(Date.now()), 1000);
		return () => clearInterval(id);
	}, [untilMs]);
	return now;
}

/**
 * Reads the current status while connected and synced, and again on every
 * window focus. A value read under another connection is never shown.
 */
function useNowInSlack(teamName: string | null, synced: boolean): NowInSlack {
	const [shown, setShown] = useState<{ team: string; value: NowInSlack } | null>(null);
	if (shown !== null && shown.team !== teamName) setShown(null);

	useEffect(() => {
		if (teamName === null || !synced) return;
		const team = teamName;
		let latest = 0;
		function read() {
			const id = ++latest;
			currentSlackStatus().then(
				(status) => {
					if (id === latest && status) setShown({ team, value: { kind: "known", status } });
				},
				(e: Error) => {
					if (id === latest) setShown({ team, value: { kind: "unknown", message: e.message } });
				},
			);
		}
		read();
		window.addEventListener("focus", read);
		return () => {
			latest = -1;
			window.removeEventListener("focus", read);
		};
	}, [teamName, synced]);

	if (teamName === null) return { kind: "hidden" };
	return shown?.team === teamName ? shown.value : { kind: "checking" };
}

/** Fetches the workspace's custom emoji for each new connection. */
function useCustomEmoji(teamName: string | null): EmojiCatalog {
	const [loaded, setLoaded] = useState<{ team: string; state: CustomEmojiState } | null>(null);
	if (loaded !== null && loaded.team !== teamName) setLoaded(null);

	useEffect(() => {
		if (teamName === null) return;
		let active = true;
		customEmoji().then(
			(reply) => {
				if (active) setLoaded({ team: teamName, state: customEmojiState(teamName, reply) });
			},
			(e: Error) => {
				if (active) setLoaded({ team: teamName, state: { kind: "failed", message: e.message } });
			},
		);
		return () => {
			active = false;
		};
	}, [teamName]);

	const state: CustomEmojiState = loaded?.team === teamName ? loaded.state : { kind: "loading" };
	const custom = state.kind === "ready" ? state.set : null;
	const images = useMemo(() => new Map(custom?.emoji.map((e) => [e.name, e.url])), [custom]);
	return { custom, images, note: customEmojiNote(teamName, state) };
}
