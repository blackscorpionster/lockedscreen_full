import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { loadHourReport, loadPieReport, screenTimeTracking, setScreenTimeTracking } from "../backend";
import {
	parseAxes,
	toHourChart,
	type ChartAxes,
	toSlices,
	trackedTotals,
	type ChartRange,
	type ChartsState,
	type HourReport,
	type PieReport,
} from "../model/charts";
import { isTracked, type Rule } from "../model/rule";

export type ScreenTimeSwitch = {
	readonly tracked: boolean;
	readonly saving: boolean;
	readonly error: string | null;
};

export type ChartsController = {
	readonly range: ChartRange;
	setRange(range: ChartRange): void;
	readonly state: ChartsState;
	readonly screenTime: ScreenTimeSwitch;
	setScreenTimeTracked(track: boolean): void;
	readonly axes: ChartAxes;
	setAxes(axes: ChartAxes): void;
};

const AXES_KEY = "hourChartAxes";

function loadAxes(): ChartAxes {
	try {
		return parseAxes(JSON.parse(localStorage.getItem(AXES_KEY) ?? "null"));
	} catch {
		return parseAxes(null);
	}
}

function saveAxes(axes: ChartAxes): void {
	try {
		localStorage.setItem(AXES_KEY, JSON.stringify(axes));
	} catch {
		// The settings are a convenience; without storage they last until the app closes.
	}
}

const REFRESH_MS = 15_000;

type Reports =
	| { readonly kind: "loading" }
	| { readonly kind: "failed"; readonly message: string }
	| { readonly kind: "ready"; readonly pie: readonly PieReport[]; readonly hours: HourReport };

/**
 * Loads the reports each time the charts page opens, whenever the range
 * changes, and after screen time is turned on or off. Charts only the tracked rules.
 */
export function useCharts(active: boolean, rules: readonly Rule[]): ChartsController {
	const [range, setRange] = useState<ChartRange>("day");
	const [reports, setReports] = useState<Reports>({ kind: "loading" });
	const [screenTime, setScreenTime] = useState<ScreenTimeSwitch>({ tracked: false, saving: false, error: null });
	const [reload, setReload] = useState(0);
	const [axes, setAxesState] = useState(loadAxes);
	const setAxes = useCallback((next: ChartAxes) => {
		setAxesState(next);
		saveAxes(next);
	}, []);
	const colors = useRef<ReadonlyMap<string, string>>(new Map());

	useEffect(() => {
		if (!active) return;
		let current = true;
		setReports((r) => (r.kind === "ready" ? r : { kind: "loading" }));
		Promise.all([loadPieReport(range), loadHourReport(range), screenTimeTracking()]).then(
			([pie, hours, tracked]) => {
				if (!current) return;
				setReports({ kind: "ready", pie, hours });
				setScreenTime((s) => ({ ...s, tracked }));
			},
			(e: Error) => {
				if (current) setReports({ kind: "failed", message: e.message });
			},
		);
		return () => {
			current = false;
		};
	}, [active, range, reload]);

	// About one pixel of a day's bar, so the chart keeps up without redrawing for nothing.
	useEffect(() => {
		if (!active) return;
		const timer = setInterval(() => setReload((n) => n + 1), REFRESH_MS);
		return () => clearInterval(timer);
	}, [active]);

	const setScreenTimeTracked = useCallback((track: boolean) => {
		setScreenTime((s) => ({ ...s, saving: true, error: null }));
		setScreenTimeTracking(track).then(
			() => {
				setScreenTime({ tracked: track, saving: false, error: null });
				setReload((n) => n + 1);
			},
			(e: Error) => setScreenTime((s) => ({ ...s, saving: false, error: e.message })),
		);
	}, []);

	const state = useMemo((): ChartsState => {
		if (reports.kind !== "ready") return reports;
		// Safe to run twice: a second pass finds every color already assigned.
		const pie = toSlices(trackedTotals(reports.pie, rules), colors.current);
		const hours = toHourChart(reports.hours, rules, screenTime.tracked, pie.colors, axes);
		colors.current = hours.colors;
		return { kind: "ready", rulesTracked: rules.some(isTracked), slices: pie.slices, hours: hours.chart };
	}, [reports, rules, screenTime.tracked, axes]);

	return { range, setRange, state, screenTime, setScreenTimeTracked, axes, setAxes };
}
