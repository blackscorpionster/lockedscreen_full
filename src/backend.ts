import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { ChartRange, HourReport, PieReport } from "./model/charts";
import {
	ruleId,
	type ClearAfter,
	type DayToken,
	type Rule,
	type RuleId,
	type Time,
	type TimeRange,
	type Trigger,
	type Weekday,
} from "./model/rule";
import type {
	CustomEmojiReply,
	SlackConnection,
	SlackStatus,
	StatusRequest,
	SyncState,
} from "./model/slack";

/** Rust's serde shape of ScheduleEntry. */
type WireRule = {
	id: string;
	char: string;
	status: string;
	delay: number;
	clearAfter?: ClearAfter;
	trigger?: Trigger;
	between: [string, string][];
	days: Weekday[];
	enabled: boolean;
	track?: boolean;
};

type WireSyncState =
	| { kind: "synced" }
	| { kind: "updating" }
	| { kind: "rateLimited"; retryAtMs: number }
	| { kind: "failed"; message: string };

type WireSlackStatus = { text: string; emoji: string; expiresAt: number | null };

/** Rejects only with an Error whose message is Rust's error string. */
async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
	try {
		return await invoke<T>(command, args);
	} catch (e) {
		throw e instanceof Error ? e : new Error(String(e));
	}
}

function parseBound(bound: string): { day: DayToken; time: Time } | Time {
	const at = bound.indexOf("&");
	if (at < 0) return bound as Time;
	return { day: bound.slice(0, at) as DayToken, time: bound.slice(at + 1) as Time };
}

function parseRange(rule: WireRule, [start, end]: [string, string]): TimeRange {
	const s = parseBound(start);
	const e = parseBound(end);
	if (typeof s === "string" && typeof e === "string") return { kind: "daily", start: s, end: e };
	if (typeof s !== "string" && typeof e !== "string") return { kind: "weekly", start: s, end: e };
	throw new Error(`"${rule.status}" has a time range from ${start} to ${end} that mixes a day of the week with a daily time.`);
}

function serializeBound(bound: Time | { day: DayToken; time: Time }): string {
	return typeof bound === "string" ? bound : `${bound.day}&${bound.time}`;
}

function parseRule(wire: WireRule): Rule {
	return {
		id: ruleId(wire.id),
		emoji: wire.char,
		label: wire.status,
		trigger: wire.trigger ?? "lock",
		delaySeconds: wire.delay,
		clearAfter: wire.clearAfter ?? { kind: "unlock" },
		ranges: wire.between.map((range) => parseRange(wire, range)),
		days: wire.days,
		enabled: wire.enabled,
		tracked: wire.track ?? false,
	};
}

function serializeRule(rule: Rule): WireRule {
	return {
		id: rule.id,
		char: rule.emoji,
		status: rule.label,
		delay: rule.delaySeconds,
		trigger: rule.trigger,
		clearAfter: rule.clearAfter,
		between: rule.ranges.map((r) => [serializeBound(r.start), serializeBound(r.end)]),
		days: [...rule.days],
		enabled: rule.enabled,
		track: rule.tracked,
	};
}

function parseSync(wire: WireSyncState): SyncState {
	return wire.kind === "rateLimited" ? { kind: "rateLimited", retryAt: new Date(wire.retryAtMs) } : wire;
}

export async function loadRules(): Promise<readonly Rule[]> {
	return (await call<WireRule[]>("load_schedule")).map(parseRule);
}

export function saveRules(rules: readonly Rule[]): Promise<void> {
	return call("save_schedule", { schedule: rules.map(serializeRule) });
}

export function slackConnection(): Promise<SlackConnection | null> {
	return call("slack_connection");
}

/** Opens the browser sign-in; resolves after Slack redirects back. */
export function connectSlack(): Promise<SlackConnection> {
	return call("slack_connect");
}

export function disconnectSlack(): Promise<void> {
	return call("slack_disconnect");
}

/** The result arrives as a SyncState through watchSyncState. */
export function requestSlackStatus(status: StatusRequest): Promise<void> {
	return call("slack_request_status", { text: status.text, emoji: status.emoji });
}

export async function currentSlackStatus(): Promise<SlackStatus | null> {
	const status = await call<WireSlackStatus | null>("slack_current_status");
	return status && {
		text: status.text,
		emoji: status.emoji,
		expiresAt: status.expiresAt === null ? null : new Date(status.expiresAt * 1000),
	};
}

export function customEmoji(): Promise<CustomEmojiReply> {
	return call("slack_custom_emoji");
}

/**
 * The current sync state once, then every change. The returned unsubscribe is
 * synchronous and safe before the listener has registered, as StrictMode's
 * immediate remount needs.
 */
export function watchSyncState(onState: (state: SyncState) => void): () => void {
	let stopped = false;
	let heard = false;
	const registered = listen<WireSyncState>("slack-status-sync", (e) => {
		if (stopped) return;
		heard = true;
		onState(parseSync(e.payload));
	});
	registered.then(
		() => {
			if (stopped) return;
			// Read only once the listener is live, so no change can fall between
			// the read and registration. An event that beat the reply is newer.
			call<WireSyncState>("slack_status_sync").then(
				(state) => {
					if (!stopped && !heard) onState(parseSync(state));
				},
				() => {},
			);
		},
		() => {},
	);
	return () => {
		stopped = true;
		registered.then((stop) => stop(), () => {});
	};
}

/** The rule behind the manual status, as the activity log needs it. */
export type ManualLogRule = { readonly id: RuleId; readonly label: string; readonly tracked: boolean };

/**
 * Turns the manual status on for `rule`, ending any open manual entry and
 * starting one when the rule is tracked. Null turns it off, ends the open entry,
 * and restores the rules' status.
 */
export function logManualStatus(rule: ManualLogRule | null): Promise<void> {
	return call("log_manual_status", {
		active: rule !== null,
		status: rule?.label ?? "",
		ruleId: rule?.id ?? "",
		track: rule?.tracked ?? false,
	});
}

/** Deletes the rule's entries from the local activity log. Resolves to how many it deleted. */
export function deleteRuleHistory(rule: Rule): Promise<number> {
	return call("delete_rule_history", { ruleId: rule.id, status: rule.label });
}

/** Break counts and time per status in the range, from the local activity log. */
export function loadPieReport(range: ChartRange): Promise<readonly PieReport[]> {
	return call("load_pie_report", { range });
}

/** Screen-active and break seconds per hour of the day in the range, from the local logs. */
export function loadHourReport(range: ChartRange): Promise<HourReport> {
	return call("load_hour_report", { range });
}

export function screenTimeTracking(): Promise<boolean> {
	return call("screen_time_tracking");
}

/** Turns the local screen-time log on or off. */
export function setScreenTimeTracking(track: boolean): Promise<void> {
	return call("set_screen_time_tracking", { track });
}
