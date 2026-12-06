import { Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis, type TooltipContentProps } from "recharts";
import type { NameType, ValueType } from "recharts/types/component/DefaultTooltipContent";
import type { ScreenTimeSwitch } from "../controllers/useCharts";
import {
	durationTicks,
	formatRoughDuration,
	formatTick,
	BUCKET_MINUTES,
	rangePhrase,
	type ChartAxes,
	type ChartRange,
	type HourChart as HourChartData,
	type HourRow,
} from "../model/charts";

const hourFormat = new Intl.DateTimeFormat(undefined, { hour: "numeric" });
const timeFormat = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });

/** "9 am" on the hour, "9:15 am" otherwise, for a minute of the day. */
function timeLabel(minute: number): string {
	const at = new Date(2000, 0, 1, Math.floor(minute / 60), minute % 60);
	return (minute % 60 === 0 ? hourFormat : timeFormat).format(at);
}

const HOURS = Array.from({ length: 25 }, (_, h) => h);
const BUCKET_LABELS: Record<ChartAxes["bucketMinutes"], string> = { 60: "1h", 30: "30m", 15: "15m" };

export function HourChart(props: {
	range: ChartRange;
	chart: HourChartData;
	screenTime: ScreenTimeSwitch;
	onScreenTime: (track: boolean) => void;
	axes: ChartAxes;
	onAxes: (axes: ChartAxes) => void;
}) {
	const { range, chart, screenTime, axes } = props;
	const span = axes.toHour - axes.fromHour;
	// The finest step that keeps the labels from crowding: about 13 fit across the card.
	const tickEvery =
		[15, 30, 60, 120, 180].find((m) => m >= axes.bucketMinutes && (span * 60) / m <= 13) ?? 180;
	const xTicks = chart.rows.map((r) => r.start).filter((m) => m % tickEvery === 0);
	const per = axes.scale === "perDay" ? " a day" : "";
	const totals = chart.series.map((s) => chart.rows.reduce((sum, row) => sum + (row[s.key] ?? 0), 0));
	const active = chart.series.findIndex((s) => s.key === "active");
	const activeSeconds = active < 0 ? 0 : totals[active];
	const awaySeconds = totals.reduce((a, b) => a + b, 0) - activeSeconds;
	const max = Math.max(0, ...chart.rows.map((row) => chart.series.reduce((sum, s) => sum + (row[s.key] ?? 0), 0)));

	const summary = [
		active >= 0 ? `${formatRoughDuration(activeSeconds)} active` : null,
		`${formatRoughDuration(awaySeconds)} away`,
	]
		.filter(Boolean)
		.join(", ");

	return (
		<section aria-labelledby="hour-chart" className="card hour-card">
			<div className="card-heading">
				<h3 id="hour-chart">Screen time through the day</h3>
				<span className="muted">
					{summary}
					{per} {rangePhrase(range)}
				</span>
			</div>
			<div className="hour-controls">
				<label>
					From{" "}
					<select
						value={axes.fromHour}
						onChange={(e) => {
							const fromHour = Number(e.currentTarget.value);
							props.onAxes({ ...axes, fromHour, toHour: Math.max(axes.toHour, fromHour + 1) });
						}}
					>
						{HOURS.slice(0, 24).map((h) => (
							<option key={h} value={h}>
								{timeLabel(h * 60)}
							</option>
						))}
					</select>
				</label>
				<label>
					to{" "}
					<select
						value={axes.toHour}
						onChange={(e) => props.onAxes({ ...axes, toHour: Number(e.currentTarget.value) })}
					>
						{HOURS.slice(axes.fromHour + 1).map((h) => (
							<option key={h} value={h}>
								{h === 24 ? "Midnight" : timeLabel(h * 60)}
							</option>
						))}
					</select>
				</label>
				<div className="range-options" role="group" aria-label="Bar size">
					{BUCKET_MINUTES.map((b) => (
						<button
							key={b}
							type="button"
							className="range-option"
							aria-pressed={axes.bucketMinutes === b}
							onClick={() => props.onAxes({ ...axes, bucketMinutes: b })}
						>
							{BUCKET_LABELS[b]}
						</button>
					))}
				</div>
				<div className="range-options" role="group" aria-label="Show">
					<button
						type="button"
						className="range-option"
						aria-pressed={axes.scale === "total"}
						onClick={() => props.onAxes({ ...axes, scale: "total" })}
					>
						Total
					</button>
					<button
						type="button"
						className="range-option"
						aria-pressed={axes.scale === "perDay"}
						onClick={() => props.onAxes({ ...axes, scale: "perDay" })}
					>
						Daily average
					</button>
				</div>
			</div>
			{max === 0 ? (
				<p className="muted">
					Nothing logged {rangePhrase(range)} yet.
					{!screenTime.tracked && " Turn on Track screen time to see when your screen is active."}
				</p>
			) : (
				<>
					{chart.series.length > 1 && (
						<ul className="hour-legend">
							{chart.series.map((s) => (
								<li key={s.key}>
									<span className="swatch" aria-hidden="true" style={{ background: s.color }} />
									{s.name}
								</li>
							))}
						</ul>
					)}
					<div className="hour-bars">
						<ResponsiveContainer>
							<BarChart data={[...chart.rows]} margin={{ top: 8, right: 8, bottom: 0, left: 0 }}>
								<CartesianGrid vertical={false} stroke="#dcdfe4" />
								<XAxis
									dataKey="start"
									ticks={xTicks}
									interval="preserveStartEnd"
									minTickGap={4}
									tickFormatter={timeLabel}
									tickLine={false}
									axisLine={{ stroke: "#dcdfe4" }}
									tick={{ fill: "#565a63", fontSize: 12 }}
								/>
								<YAxis
									ticks={[...durationTicks(max)]}
									domain={[0, "dataMax"]}
									tickFormatter={formatTick}
									tickLine={false}
									axisLine={false}
									width={44}
									tick={{ fill: "#565a63", fontSize: 12 }}
								/>
								<Tooltip
									cursor={{ fill: "rgb(0 0 0 / 0.04)" }}
									content={(p) => <HourTooltip {...p} chart={chart} axes={axes} />}
								/>
								{chart.series.map((s) => (
									<Bar
										key={s.key}
										dataKey={s.key}
										name={s.name}
										stackId="hour"
										fill={s.color}
										stroke="#ffffff"
										strokeWidth={2}
										maxBarSize={24}
										isAnimationActive={false}
									/>
								))}
							</BarChart>
						</ResponsiveContainer>
					</div>
				</>
			)}
			<div className="screen-toggle">
				<div className="screen-toggle-text">
					<label htmlFor="track-screen-time">Track screen time</label>
					<span id="track-screen-time-detail" className="screen-toggle-note">
						Keeps a private log of when your screen is unlocked, so this chart can show your active time. It’s stored
						only on this computer and is never sent to Slack, your team or anyone else.
					</span>
				</div>
				<input
					id="track-screen-time"
					type="checkbox"
					className="switch"
					checked={screenTime.tracked}
					disabled={screenTime.saving}
					aria-describedby="track-screen-time-detail"
					onChange={(e) => props.onScreenTime(e.currentTarget.checked)}
				/>
			</div>
			{screenTime.error && (
				<p role="alert" className="error-text">
					Couldn't change screen time tracking. {screenTime.error}
				</p>
			)}
		</section>
	);
}

function HourTooltip(props: TooltipContentProps<ValueType, NameType> & { chart: HourChartData; axes: ChartAxes }) {
	const row = props.payload?.[0]?.payload as HourRow | undefined;
	if (!props.active || !row) return null;
	const shown = props.chart.series.filter((s) => (row[s.key] ?? 0) > 0);
	return (
		<div className="hour-tooltip">
			<strong>
				{timeLabel(row.start)} – {timeLabel((row.start + props.axes.bucketMinutes) % (24 * 60))}
				{props.axes.scale === "perDay" && ", daily average"}
			</strong>
			{shown.length === 0 ? (
				<span className="muted">Nothing logged</span>
			) : (
				shown.map((s) => (
					<span key={s.key}>
						<span className="swatch" aria-hidden="true" style={{ background: s.color }} />
						{s.name} {formatRoughDuration(row[s.key])}
					</span>
				))
			)}
		</div>
	);
}
