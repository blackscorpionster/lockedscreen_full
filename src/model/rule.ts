declare const brand: unique symbol;
type Brand<T, B extends string> = T & { readonly [brand]: B };

export type RuleId = Brand<string, "RuleId">;
/** "HH:MM" exactly as stored. Usually on the 15-minute grid; a file may hold any minute. */
export type Time = Brand<string, "Time">;
/**
 * A weekday as the file spells it ("Friday", "fri"). Kept verbatim so a save
 * never rewrites what the user wrote by hand.
 */
export type DayToken = Brand<string, "DayToken">;

export const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] as const;
export type Weekday = (typeof WEEKDAYS)[number];

export type WeeklyBound = { readonly day: DayToken; readonly time: Time };

/** Both ends share one kind. Rust rejects a mixed pair, so the type can't hold one. */
export type TimeRange =
	| { readonly kind: "daily"; readonly start: Time; readonly end: Time }
	| { readonly kind: "weekly"; readonly start: WeeklyBound; readonly end: WeeklyBound };

export type RangeSide = "start" | "end";

/**
 * What sets the status: a screen lock, the time frame starting, or only you, from
 * the rule's card. A time rule's status clears when its time frame ends, so it has
 * no wait and no clear setting. An on-demand rule has no time frame either.
 */
export type Trigger = "lock" | "time" | "onDemand";

/** When Slack drops a status that a lock set, if the unlock hasn't cleared it first. */
export type ClearAfter =
	| { readonly kind: "unlock" }
	| { readonly kind: "minutes"; readonly minutes: number }
	| { readonly kind: "rangeEnd" };

export type Rule = {
	readonly id: RuleId;
	/** A Unicode emoji or a custom `:shortcode:`. Sent to Slack unchanged. */
	readonly emoji: string;
	/** Slack status text, at most 100 characters. */
	readonly label: string;
	readonly trigger: Trigger;
	readonly delaySeconds: number;
	readonly clearAfter: ClearAfter;
	readonly ranges: readonly TimeRange[];
	/** In week order, as Rust saves them. Empty means the rule never applies. */
	readonly days: readonly Weekday[];
	readonly enabled: boolean;
	/** Whether the user opted in to logging this rule in the local history. */
	readonly tracked: boolean;
};

/** What the editor may change. `id` is not editable. */
export type RulePatch = Partial<
	Pick<
		Rule,
		"emoji" | "label" | "trigger" | "delaySeconds" | "clearAfter" | "ranges" | "days" | "enabled" | "tracked"
	>
>;

export const DEFAULT_RANGE: TimeRange = {
	kind: "daily",
	start: "09:00" as Time,
	end: "17:00" as Time,
};

/** A range that ends where it starts lasts the whole day. */
export const ALL_DAY: TimeRange = { kind: "daily", start: "00:00" as Time, end: "00:00" as Time };

export function isAllDay(range: TimeRange): boolean {
	return range.kind === "daily" && range.start === ALL_DAY.start && range.end === ALL_DAY.end;
}

export function ruleId(raw: string): RuleId {
	return raw as RuleId;
}

export function newRule(): Rule {
	return {
		id: ruleId(crypto.randomUUID()),
		emoji: "🙂",
		label: "New status",
		trigger: "lock",
		delaySeconds: 0,
		clearAfter: { kind: "unlock" },
		ranges: [DEFAULT_RANGE],
		days: ["Mon", "Tue", "Wed", "Thu", "Fri"],
		enabled: true,
		tracked: false,
	};
}

/** Replaces one side's time. A weekly bound keeps its day. */
export function withRangeTime(
	ranges: readonly TimeRange[],
	index: number,
	side: RangeSide,
	time: Time,
): readonly TimeRange[] {
	return ranges.map((range, i) => {
		if (i !== index) return range;
		return range.kind === "daily"
			? { ...range, [side]: time }
			: { ...range, [side]: { ...range[side], time } };
	});
}

export function withDayToggled(days: readonly Weekday[], day: Weekday): readonly Weekday[] {
	return WEEKDAYS.filter((d) => (d === day) !== days.includes(d));
}

export function withRangeAdded(ranges: readonly TimeRange[]): readonly TimeRange[] {
	return [...ranges, DEFAULT_RANGE];
}

export function withRangeRemoved(ranges: readonly TimeRange[], index: number): readonly TimeRange[] {
	return ranges.filter((_, i) => i !== index);
}

/** "9:15 AM" for an "HH:MM" time, else the raw value. */
export function timeLabel(time: Time): string {
	const match = /^(\d{2}):(\d{2})$/.exec(time);
	if (!match) return time;
	const hours = Number(match[1]);
	// A narrow no-break space keeps "AM" on the same line as its time.
	return `${hours % 12 || 12}:${match[2]}\u202f${hours < 12 ? "AM" : "PM"}`;
}

export type TimeOption = { readonly value: Time; readonly label: string };

/** 00:00 to 23:45 in 15-minute steps. */
export const TIME_OPTIONS: readonly TimeOption[] = Array.from({ length: 96 }, (_, i) => {
	const value = `${String(Math.floor(i / 4)).padStart(2, "0")}:${String((i % 4) * 15).padStart(2, "0")}` as Time;
	return { value, label: timeLabel(value) };
});

/** "Fri" for "Friday" or "fri"; the token itself if unrecognized. */
export function dayAbbrev(day: DayToken): string {
	return WEEKDAYS.find((d) => d.toLowerCase() === day.slice(0, 3).toLowerCase()) ?? day;
}

function boundLabel(bound: Time | WeeklyBound): string {
	return typeof bound === "string" ? timeLabel(bound) : `${dayAbbrev(bound.day)} ${timeLabel(bound.time)}`;
}

/** "9:00 AM–5:00 PM", "All day", or "Fri 3:00 PM–Mon 7:00 AM" for weekly. */
export function rangeLabel(range: TimeRange): string {
	if (isAllDay(range)) return "All day";
	// Word joiners stop a line from breaking at the dash, so a range wraps whole.
	return `${boundLabel(range.start)}\u2060–\u2060${boundLabel(range.end)}`;
}

/** What a rule card shows under its name. `days` is null for a rule with no time frame. */
export type CardSummary = { readonly days: readonly Weekday[] | null; readonly lines: readonly string[] };

export function cardSummary(rule: Rule): CardSummary {
	if (rule.trigger === "onDemand") return { days: null, lines: ["On demand only"] };
	return { days: rule.days, lines: [rangesSummary(rule), triggerSummary(rule)] };
}

/** The rule card's time ranges line. */
function rangesSummary(rule: Rule): string {
	return rule.ranges.length === 0 ? "No hours set" : rule.ranges.map(rangeLabel).join(", ");
}

/** "Every day", "No days set", "Mon–Fri" for a run of three or more days, else "Mon, Wed". */
export function daysLabel(days: readonly Weekday[]): string {
	if (days.length === WEEKDAYS.length) return "Every day";
	if (days.length === 0) return "No days set";
	const first = WEEKDAYS.indexOf(days[0]);
	const isRun = days.every((day, i) => WEEKDAYS.indexOf(day) === first + i);
	return isRun && days.length > 2 ? `${days[0]}–${days[days.length - 1]}` : days.join(", ");
}

/** "30 s", "1 min". */
export function waitLabel(seconds: number): string {
	return seconds > 0 && seconds % 60 === 0 ? `${seconds / 60} min` : `${seconds} s`;
}

/** "Screen locked · Slack", "Screen locked 30 s · Slack", or "Time frame starts · Slack". */
function triggerSummary(rule: Rule): string {
	if (rule.trigger === "time") return "Time frame starts · Slack";
	return rule.delaySeconds === 0
		? "Screen locked · Slack"
		: `Screen locked ${waitLabel(rule.delaySeconds)} · Slack`;
}

export type WaitOption = { readonly seconds: number; readonly label: string };

const WAIT_SECONDS = [0, 10, 30, 60, 120];

/** The standard waits, plus the current one when a hand-edited file holds another. */
export function waitOptions(current: number): readonly WaitOption[] {
	const seconds = WAIT_SECONDS.includes(current)
		? WAIT_SECONDS
		: [...WAIT_SECONDS, current].sort((a, b) => a - b);
	return seconds.map((s) => ({ seconds: s, label: waitLabel(s) }));
}

export type ClearAfterOption = {
	readonly value: ClearAfter;
	/** Stable `<option>` value. */
	readonly key: string;
	readonly label: string;
};

export function clearAfterKey(clearAfter: ClearAfter): string {
	return clearAfter.kind === "minutes" ? `minutes:${clearAfter.minutes}` : clearAfter.kind;
}

function minutesLabel(minutes: number): string {
	if (minutes % 60 !== 0) return `${minutes} minutes`;
	return minutes === 60 ? "1 hour" : `${minutes / 60} hours`;
}

function clearAfterOption(value: ClearAfter): ClearAfterOption {
	const label =
		value.kind === "unlock"
			? "When I unlock"
			: value.kind === "rangeEnd"
				? "End of time frame"
				: minutesLabel(value.minutes);
	return { value, key: clearAfterKey(value), label };
}

const CLEAR_AFTER_OPTIONS: readonly ClearAfterOption[] = [
	{ kind: "unlock" } as const,
	{ kind: "minutes", minutes: 30 } as const,
	{ kind: "minutes", minutes: 60 } as const,
	{ kind: "minutes", minutes: 240 } as const,
	{ kind: "rangeEnd" } as const,
].map(clearAfterOption);

/** The standard choices, plus the current one when a hand-edited file holds other minutes. */
export function clearAfterOptions(current: ClearAfter): readonly ClearAfterOption[] {
	const key = clearAfterKey(current);
	if (CLEAR_AFTER_OPTIONS.some((o) => o.key === key)) return CLEAR_AFTER_OPTIONS;
	return [...CLEAR_AFTER_OPTIONS.slice(0, -1), clearAfterOption(current), ...CLEAR_AFTER_OPTIONS.slice(-1)];
}

/** The screen-lock condition's line about what unlocking does. */
export function unlockSummary(clearAfter: ClearAfter): string {
	switch (clearAfter.kind) {
		case "unlock":
			return "Your status clears as soon as you unlock.";
		case "minutes":
			return `Your status clears when you unlock, or after ${minutesLabel(clearAfter.minutes)} if you're still away.`;
		case "rangeEnd":
			return "Your status clears when you unlock, or when this time frame ends.";
	}
}

/** Time rules aren't logged, so they count as untracked whatever they hold. */
export function isTracked(rule: Rule): boolean {
	return rule.tracked && rule.trigger !== "time";
}

export function historyDeletePrompt(rule: Rule): ConfirmPrompt {
	return {
		title: `Delete the history for "${rule.label}"?`,
		detail: "Every logged break for this rule is removed from this computer, and your dashboard stops showing them. You can't undo this.",
		action: "Delete",
	};
}

/** The list with that rule moved so it ends up at `toIndex`. The same array when nothing moves. */
export function moveRule(rules: readonly Rule[], id: RuleId, toIndex: number): readonly Rule[] {
	const from = rules.findIndex((r) => r.id === id);
	const to = Math.max(0, Math.min(toIndex, rules.length - 1));
	if (from === -1 || from === to) return rules;
	const next = rules.filter((r) => r.id !== id);
	next.splice(to, 0, rules[from]);
	return next;
}

export type ConfirmPrompt = {
	readonly title: string;
	readonly detail: string;
	readonly action: "Delete";
};

/** Null when the rule no longer exists. */
export function deletePrompt(rules: readonly Rule[], id: RuleId): ConfirmPrompt | null {
	const rule = rules.find((r) => r.id === id);
	if (!rule) return null;
	return {
		title: `Delete "${rule.label}"?`,
		detail: "Its emoji, status, and hours are removed. You can't undo this.",
		action: "Delete",
	};
}

/** The list after the delete, and the selection that follows it. Deleting the selected rule selects its neighbor. */
export function applyDelete(
	rules: readonly Rule[],
	selectedId: RuleId | null,
	id: RuleId,
): { rules: readonly Rule[]; selectedId: RuleId | null } {
	const index = rules.findIndex((r) => r.id === id);
	const next = rules.filter((r) => r.id !== id);
	return {
		rules: next,
		selectedId: id === selectedId ? (next[Math.min(index, next.length - 1)]?.id ?? null) : selectedId,
	};
}
