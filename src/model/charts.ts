import { isTracked, type Rule, type RuleId } from "./rule";

export type ChartRange = "day" | "week" | "month" | "year";

export const CHART_RANGES: readonly { readonly value: ChartRange; readonly label: string }[] = [
	{ value: "day", label: "Day" },
	{ value: "week", label: "Week" },
	{ value: "month", label: "Month" },
	{ value: "year", label: "Year" },
];

/** "today", "this week". */
export function rangePhrase(range: ChartRange): string {
	return range === "day" ? "today" : `this ${range}`;
}

/**
 * One rule and status's breaks in the range, as `load_pie_report` returns them.
 * `ruleId` is null for entries logged before rule ids were recorded.
 */
export type PieReport = {
	readonly ruleId: string | null;
	readonly status: string;
	readonly count: number;
	readonly seconds: number;
};

/** One tracked rule's breaks, under its current label. */
export type RuleTotal = { readonly status: string; readonly count: number; readonly seconds: number };

export type Slice = RuleTotal & { readonly color: string };

export type ChartsState =
	| { readonly kind: "loading" }
	| { readonly kind: "failed"; readonly message: string }
	| {
			readonly kind: "ready";
			readonly rulesTracked: boolean;
			readonly slices: readonly Slice[];
			readonly hours: HourChart;
	  };

// Categorical colors in a fixed order, checked for colorblind separation on white.
// A 9th status is never given a new color: the smallest ones fold into "Other".
const SERIES_COLORS = ["#2a78d6", "#eb6834", "#1baf7a", "#eda100", "#e87ba4", "#008300", "#6250d6", "#e34948"];
const OTHER = "Other";
const OTHER_COLOR = "#8a8f98";
const NO_STATUS = "No status";

/** Keeps at most 8 slices, largest first, folding the smallest of the rest into "Other". */
function fold(report: readonly RuleTotal[]): readonly RuleTotal[] {
	const named = report
		.map((r) => ({ ...r, status: r.status || NO_STATUS }))
		.sort((a, b) => b.seconds - a.seconds);
	if (named.length <= SERIES_COLORS.length) return named;
	const kept = named.slice(0, SERIES_COLORS.length - 1);
	const rest = named.slice(SERIES_COLORS.length - 1);
	return [
		...kept,
		{
			status: OTHER,
			count: rest.reduce((sum, r) => sum + r.count, 0),
			seconds: rest.reduce((sum, r) => sum + r.seconds, 0),
		},
	];
}

/** The tracked rule a logged row belongs to: by id, or by status text when it predates rule ids. */
function trackedRuleFor(row: { readonly ruleId: string | null; readonly status: string }, rules: readonly Rule[]): Rule | null {
	const rule = rules.find((r) => (row.ruleId === null ? r.label === row.status : r.id === row.ruleId));
	return rule && isTracked(rule) ? rule : null;
}

/**
 * The tracked rules' totals, one per rule under its current label. A row names
 * its rule by id, or by status text when it predates rule ids.
 */
export function trackedTotals(report: readonly PieReport[], rules: readonly Rule[]): readonly RuleTotal[] {
	const totals = new Map<RuleId, RuleTotal>();
	for (const row of report) {
		const rule = trackedRuleFor(row, rules);
		if (!rule) continue;
		const sum = totals.get(rule.id) ?? { status: rule.label, count: 0, seconds: 0 };
		totals.set(rule.id, { ...sum, count: sum.count + row.count, seconds: sum.seconds + row.seconds });
	}
	return [...totals.values()];
}

/**
 * The report's slices, colored. `known` maps each status to the color it
 * first got, so switching ranges doesn't repaint a status; the returned map
 * adds any new ones.
 */
export function toSlices(
	report: readonly RuleTotal[],
	known: ReadonlyMap<string, string>,
): { slices: readonly Slice[]; colors: ReadonlyMap<string, string> } {
	const colors = new Map(known);
	const slices = fold(report).map((r) => {
		if (r.status !== OTHER && !colors.has(r.status))
			colors.set(r.status, SERIES_COLORS[colors.size % SERIES_COLORS.length]);
		return { ...r, color: r.status === OTHER ? OTHER_COLOR : colors.get(r.status)! };
	});
	return { slices, colors };
}

/** Seconds in each hour of the day, 0 to 23, as `load_hour_report` returns them. */
export type HourReport = {
	readonly slotMinutes: number;
	/** Days the range has run so far, today included. */
	readonly days: number;
	readonly active: readonly number[];
	readonly breaks: readonly { readonly ruleId: string | null; readonly status: string; readonly seconds: readonly number[] }[];
};

/** `key` is a safe Recharts dataKey; a rule label could hold a dot, which Recharts reads as a path. */
export type HourSeries = { readonly key: string; readonly name: string; readonly color: string };

/** One bar: `start` is its first minute of the day, then seconds per series key. */
export type HourRow = { readonly start: number } & Readonly<Record<string, number>>;

export const BUCKET_MINUTES = [60, 30, 15] as const;
export type BucketMinutes = (typeof BUCKET_MINUTES)[number];
export type ChartScale = "total" | "perDay";

/** The hourly chart's settings: the hours shown, from `fromHour` up to `toHour`, the bar size, and the y scale. */
export type ChartAxes = {
	readonly fromHour: number;
	readonly toHour: number;
	readonly bucketMinutes: BucketMinutes;
	readonly scale: ChartScale;
};

export const DEFAULT_AXES: ChartAxes = { fromHour: 0, toHour: 24, bucketMinutes: 60, scale: "total" };

/** Saved settings, or the defaults for anything missing or out of range. */
export function parseAxes(raw: unknown): ChartAxes {
	const v = (raw ?? {}) as Partial<Record<keyof ChartAxes, unknown>>;
	const hour = (h: unknown, min: number, max: number, fallback: number) =>
		Number.isInteger(h) && (h as number) >= min && (h as number) <= max ? (h as number) : fallback;
	const fromHour = hour(v.fromHour, 0, 23, DEFAULT_AXES.fromHour);
	const toHour = hour(v.toHour, fromHour + 1, 24, DEFAULT_AXES.toHour);
	return {
		fromHour,
		toHour,
		bucketMinutes: BUCKET_MINUTES.find((b) => b === v.bucketMinutes) ?? DEFAULT_AXES.bucketMinutes,
		scale: v.scale === "perDay" ? "perDay" : "total",
	};
}

/** Series run bottom to top: screen time first, then rules largest first. */
export type HourChart = { readonly rows: readonly HourRow[]; readonly series: readonly HourSeries[] };

const ACTIVE: HourSeries = { key: "active", name: "Screen active", color: "#c9ced6" };

/**
 * The hourly chart for the tracked rules and, while tracked or logged, screen
 * time. Rules take their colors from `colors`, which the pie filled first, so a
 * rule has one color across both charts. Returns `colors` with any new ones.
 */
export function toHourChart(
	report: HourReport,
	rules: readonly Rule[],
	screenTimeTracked: boolean,
	known: ReadonlyMap<string, string>,
	axes: ChartAxes,
): { chart: HourChart; colors: ReadonlyMap<string, string> } {
	const slotCount = report.active.length;
	const perRule = new Map<RuleId, { status: string; seconds: number[] }>();
	for (const row of report.breaks) {
		const rule = trackedRuleFor(row, rules);
		if (!rule) continue;
		const sum = perRule.get(rule.id) ?? { status: rule.label, seconds: new Array<number>(slotCount).fill(0) };
		row.seconds.forEach((s, slot) => (sum.seconds[slot] += s));
		perRule.set(rule.id, sum);
	}
	const hourly = new Map([...perRule.values()].map((r) => [r.status || NO_STATUS, r.seconds]));
	const totals = [...perRule.values()].map((r) => ({ status: r.status, count: 0, seconds: r.seconds.reduce((a, b) => a + b, 0) }));
	const { slices, colors } = toSlices(totals, known);

	const ruleSeries = slices.map((s, i) => ({ key: `s${i}`, name: s.status, color: s.color }));
	const seriesSeconds = (series: HourSeries): readonly number[] => {
		if (series === ACTIVE) return report.active;
		if (series.name !== OTHER) return hourly.get(series.name) ?? [];
		const named = new Set(ruleSeries.map((r) => r.name));
		const rest = new Array<number>(slotCount).fill(0);
		for (const [status, seconds] of hourly) if (!named.has(status)) seconds.forEach((s, h) => (rest[h] += s));
		return rest;
	};
	const showActive = screenTimeTracked || report.active.some((s) => s > 0);
	const series = [...(showActive ? [ACTIVE] : []), ...ruleSeries];
	const columns = series.map((s) => [s.key, seriesSeconds(s)] as const);
	const perSlot = axes.bucketMinutes / report.slotMinutes;
	const divisor = axes.scale === "perDay" ? Math.max(1, report.days) : 1;
	const firstSlot = (axes.fromHour * 60) / report.slotMinutes;
	const bars = ((axes.toHour - axes.fromHour) * 60) / axes.bucketMinutes;
	const rows = Array.from({ length: bars }, (_, bar) => {
		const slot = firstSlot + bar * perSlot;
		const row: Record<string, number> = { start: slot * report.slotMinutes };
		for (const [key, seconds] of columns) {
			let sum = 0;
			for (let i = slot; i < slot + perSlot; i++) sum += seconds[i] ?? 0;
			row[key] = sum / divisor;
		}
		return row as HourRow;
	});
	return { chart: { rows, series }, colors };
}

const TICK_STEPS = [5, 10, 15, 30, 60, 120, 180, 360, 720, 1440, 2880, 7200, 14400].map((m) => m * 60);

/** Clean y-axis ticks in seconds, at most 5 above zero. */
export function durationTicks(maxSeconds: number): readonly number[] {
	const step = TICK_STEPS.find((s) => maxSeconds / s <= 5) ?? TICK_STEPS[TICK_STEPS.length - 1];
	const count = Math.max(1, Math.ceil(maxSeconds / step));
	return Array.from({ length: count + 1 }, (_, i) => i * step);
}

/** "0", "15m", "1h", "1.5h". */
export function formatTick(seconds: number): string {
	if (seconds === 0) return "0";
	if (seconds < 3600) return `${Math.round(seconds / 60)}m`;
	return `${Math.round((seconds / 3600) * 10) / 10}h`;
}

/** "~1h 5m", "~2m", "<1m". For live totals, which run ahead of the last refresh. */
export function formatRoughDuration(totalSeconds: number): string {
	const minutes = Math.round(totalSeconds / 60);
	if (minutes === 0) return totalSeconds > 0 ? "<1m" : "0m";
	const hours = Math.floor(minutes / 60);
	return hours > 0 ? `~${hours}h ${minutes % 60}m` : `~${minutes}m`;
}

/** "1h 5m", "4m 30s", "45s". */
export function formatDuration(totalSeconds: number): string {
	const hours = Math.floor(totalSeconds / 3600);
	const minutes = Math.floor((totalSeconds % 3600) / 60);
	const seconds = Math.round(totalSeconds % 60);
	if (hours > 0) return `${hours}h ${minutes}m`;
	if (minutes > 0) return `${minutes}m ${seconds}s`;
	return `${seconds}s`;
}
