import { Pie, PieChart, ResponsiveContainer, Tooltip } from "recharts";
import { CHART_RANGES, formatDuration, rangePhrase, type ChartAxes, type ChartRange, type ChartsState, type Slice } from "../model/charts";
import type { ScreenTimeSwitch } from "../controllers/useCharts";
import { HourChart } from "./HourChart";
import "./ChartsPage.css";

export function ChartsPage(props: {
	range: ChartRange;
	onRange: (range: ChartRange) => void;
	state: ChartsState;
	screenTime: ScreenTimeSwitch;
	onScreenTime: (track: boolean) => void;
	axes: ChartAxes;
	onAxes: (axes: ChartAxes) => void;
}) {
	const { range, state } = props;
	return (
		<main className="charts">
			<div className="charts-heading">
				<div className="charts-title">
					<h1>Dashboard</h1>
					<p className="charts-intro">Your breaks under tracked rules, from the private log on this computer.</p>
				</div>
				<div className="range-options" role="group" aria-label="Show breaks from">
					{CHART_RANGES.map((r) => (
						<button
							key={r.value}
							type="button"
							className="range-option"
							aria-pressed={range === r.value}
							onClick={() => props.onRange(r.value)}
						>
							{r.label}
						</button>
					))}
				</div>
			</div>
			{state.kind === "failed" ? (
				<p role="alert" className="error-text">
					Couldn't load your breaks. {state.message}
				</p>
			) : state.kind === "loading" ? (
				<p className="muted">Loading…</p>
			) : (
				<>
					{!state.rulesTracked ? (
						<p className="muted">
							No rules are tracked yet. Turn on "Track this rule on your dashboard" under a rule's Local history.
						</p>
					) : (
						state.slices.length === 0 && <p className="muted">No breaks logged {rangePhrase(range)}.</p>
					)}
					<div className="chart-cards">
						<HourChart
							range={range}
							chart={state.hours}
							screenTime={props.screenTime}
							onScreenTime={props.onScreenTime}
							axes={props.axes}
							onAxes={props.onAxes}
						/>
						{state.slices.length > 0 && <ChartCards range={range} slices={state.slices} />}
					</div>
				</>
			)}
		</main>
	);
}

function ChartCards(props: { range: ChartRange; slices: readonly Slice[] }) {
	const { range, slices } = props;
	const totalSeconds = slices.reduce((sum, s) => sum + s.seconds, 0);
	return (
		<>
			<section aria-labelledby="time-share" className="card">
				<div className="card-heading">
					<h3 id="time-share">Time away</h3>
					<span className="muted">{formatDuration(totalSeconds)} {rangePhrase(range)}</span>
				</div>
				{totalSeconds === 0 ? (
					<p className="muted">No finished breaks {rangePhrase(range)} yet, so there's no time to chart.</p>
				) : (
					<div className="pie">
						<ResponsiveContainer>
							<PieChart>
								<Pie
									data={slices.map((s) => ({ ...s, fill: s.color }))}
									dataKey="seconds"
									nameKey="status"
									outerRadius="75%"
									stroke="#ffffff"
									strokeWidth={2}
									isAnimationActive={false}
								/>
								<Tooltip formatter={(value) => formatDuration(Number(value))} />
							</PieChart>
						</ResponsiveContainer>
					</div>
				)}
			</section>
			<section aria-labelledby="break-table" className="card">
				<div className="card-heading">
					<h3 id="break-table">Breaks {rangePhrase(range)}</h3>
				</div>
				<table className="break-table">
					<thead>
						<tr>
							<th>Status</th>
							<th>Breaks</th>
							<th>Time</th>
							<th>Share</th>
						</tr>
					</thead>
					<tbody>
						{slices.map((s) => (
							<tr key={s.status}>
								<td>
									<span className="swatch" aria-hidden="true" style={{ background: s.color }} />
									{s.status}
								</td>
								<td>{s.count}</td>
								<td>{formatDuration(s.seconds)}</td>
								<td>{totalSeconds === 0 ? "–" : `${Math.round((s.seconds / totalSeconds) * 100)}%`}</td>
							</tr>
						))}
					</tbody>
				</table>
			</section>
		</>
	);
}
