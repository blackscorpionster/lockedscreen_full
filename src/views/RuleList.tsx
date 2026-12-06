import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { cardSummary, daysLabel, WEEKDAYS, type Rule, type RuleId } from "../model/rule";
import { Emoji } from "./Emoji";
import { PlusIcon } from "./PlusIcon";
import "./RuleList.css";

type Drag = { readonly id: RuleId; readonly toIndex: number; readonly offsetY: number };

/** Measured once at pointerdown, from the layout before anything shifts. */
type DragStart = {
	readonly id: RuleId;
	readonly pointerId: number;
	readonly startY: number;
	/** The other cards' vertical midpoints, in list order. */
	readonly midpoints: readonly number[];
};

export function RuleList(props: {
	rules: readonly Rule[];
	selectedId: RuleId | null;
	manualRuleId: RuleId | null;
	slackConnected: boolean;
	images: ReadonlyMap<string, string>;
	onSelect: (id: RuleId) => void;
	onAdd: () => void;
	onToggle: (id: RuleId, enabled: boolean) => void;
	/** Sets that rule's status in Slack now, or clears it with null. */
	onActivate: (id: RuleId | null) => void;
	/** Moves that rule so it ends up at `toIndex`. */
	onMove: (id: RuleId, toIndex: number) => void;
}) {
	const [drag, setDrag] = useState<Drag | null>(null);
	const dragStart = useRef<DragStart | null>(null);
	const listRef = useRef<HTMLUListElement>(null);
	const handles = useRef(new Map<RuleId, HTMLButtonElement>());
	// A keyboard move re-orders the DOM, which can drop focus from the moved handle.
	const keyboardMoved = useRef<RuleId | null>(null);

	useLayoutEffect(() => {
		if (keyboardMoved.current) handles.current.get(keyboardMoved.current)?.focus();
		keyboardMoved.current = null;
	}, [props.rules]);

	const dragging = drag !== null;
	useEffect(() => {
		if (!dragging) return;
		function onKeyDown(e: globalThis.KeyboardEvent) {
			if (e.key === "Escape") endDrag();
		}
		window.addEventListener("keydown", onKeyDown);
		return () => window.removeEventListener("keydown", onKeyDown);
	}, [dragging]);

	function targetIndex(start: DragStart, clientY: number): number {
		return start.midpoints.filter((mid) => mid < clientY).length;
	}

	function endDrag() {
		const start = dragStart.current;
		dragStart.current = null;
		setDrag(null);
		if (start) handles.current.get(start.id)?.releasePointerCapture(start.pointerId);
	}

	function onPointerDown(e: PointerEvent<HTMLButtonElement>, id: RuleId) {
		const list = listRef.current;
		const card = e.currentTarget.closest("li");
		if (e.button !== 0 || !list || !card) return;
		e.currentTarget.setPointerCapture(e.pointerId);
		const midpoints = Array.from(list.children)
			.filter((li) => li !== card)
			.map((li) => {
				const rect = li.getBoundingClientRect();
				return rect.top + rect.height / 2;
			});
		const gap = parseFloat(getComputedStyle(list).rowGap) || 0;
		list.style.setProperty("--drag-shift", `${card.getBoundingClientRect().height + gap}px`);
		const start = { id, pointerId: e.pointerId, startY: e.clientY, midpoints };
		dragStart.current = start;
		setDrag({ id, toIndex: targetIndex(start, e.clientY), offsetY: 0 });
	}

	function onPointerMove(e: PointerEvent<HTMLButtonElement>) {
		const start = dragStart.current;
		if (!start || e.pointerId !== start.pointerId) return;
		setDrag({ id: start.id, toIndex: targetIndex(start, e.clientY), offsetY: e.clientY - start.startY });
	}

	function onPointerUp(e: PointerEvent<HTMLButtonElement>) {
		const start = dragStart.current;
		if (!start || e.pointerId !== start.pointerId) return;
		endDrag();
		props.onMove(start.id, targetIndex(start, e.clientY));
	}

	function onHandleKeyDown(e: KeyboardEvent<HTMLButtonElement>, id: RuleId, index: number) {
		if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
		e.preventDefault();
		const toIndex = e.key === "ArrowUp" ? index - 1 : index + 1;
		if (toIndex < 0 || toIndex >= props.rules.length) return;
		keyboardMoved.current = id;
		props.onMove(id, toIndex);
	}

	const fromIndex = drag ? props.rules.findIndex((r) => r.id === drag.id) : -1;

	function cardClass(rule: Rule, index: number): string {
		const classes = ["rule-card"];
		if (rule.id === props.selectedId) classes.push("selected");
		if (drag) {
			if (rule.id === drag.id) classes.push("dragging");
			else if (fromIndex < index && index <= drag.toIndex) classes.push("shift-up");
			else if (drag.toIndex <= index && index < fromIndex) classes.push("shift-down");
		}
		return classes.join(" ");
	}

	return (
		<section aria-labelledby="rules-heading" className="rule-list">
			<ul ref={listRef} className={drag ? "rule-cards reordering" : "rule-cards"}>
				{props.rules.map((rule, index) => {
					const active = rule.id === props.manualRuleId;
					const { days, lines } = cardSummary(rule);
					return (
						<li
							key={rule.id}
							className={cardClass(rule, index)}
							style={drag?.id === rule.id ? { transform: `translateY(${drag.offsetY}px)` } : undefined}
						>
							<button
								type="button"
								className="rule-handle"
								aria-label={`Reorder ${rule.label}`}
								title="Drag to reorder, or press Alt+Up or Alt+Down"
								ref={(el) => {
									if (el) handles.current.set(rule.id, el);
									else handles.current.delete(rule.id);
								}}
								onPointerDown={(e) => onPointerDown(e, rule.id)}
								onPointerMove={onPointerMove}
								onPointerUp={onPointerUp}
								onPointerCancel={endDrag}
								onKeyDown={(e) => onHandleKeyDown(e, rule.id, index)}
							>
								<svg aria-hidden="true" width="10" height="16" viewBox="0 0 10 16" fill="currentColor">
									<circle cx="2.5" cy="3" r="1.5" />
									<circle cx="7.5" cy="3" r="1.5" />
									<circle cx="2.5" cy="8" r="1.5" />
									<circle cx="7.5" cy="8" r="1.5" />
									<circle cx="2.5" cy="13" r="1.5" />
									<circle cx="7.5" cy="13" r="1.5" />
								</svg>
							</button>
							<button
								type="button"
								className="rule-activate"
								aria-label={`Activate ${rule.label} now`}
								aria-pressed={active}
								title={active ? "Clear status" : "Activate now"}
								disabled={!props.slackConnected}
								onClick={() => props.onActivate(active ? null : rule.id)}
							>
								<span className="rule-activate-emoji" aria-hidden="true">
									<Emoji value={rule.emoji} images={props.images} />
								</span>
								<svg className="rule-activate-icon" aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
									{active ? <rect x="6" y="6" width="12" height="12" rx="2" /> : <path d="M8 5.5v13a1 1 0 0 0 1.5.86l11-6.5a1 1 0 0 0 0-1.72l-11-6.5A1 1 0 0 0 8 5.5z" />}
								</svg>
							</button>
							<button
								type="button"
								className="rule-card-select"
								aria-current={rule.id === props.selectedId || undefined}
								title={props.slackConnected ? "Double-click to activate now" : undefined}
								onClick={() => props.onSelect(rule.id)}
								onDoubleClick={() => {
									if (props.slackConnected) props.onActivate(rule.id);
								}}
							>
								<span className="rule-card-text">
									<span className="rule-card-title">
										<span className="rule-name">{rule.label || "Untitled"}</span>
										{active && <span className="badge badge-success">Active now</span>}
									</span>
									{days && (
										<span className="day-strip" role="img" aria-label={daysLabel(days)}>
											{WEEKDAYS.map((day) => (
												<span key={day} className={days.includes(day) ? "day-on" : undefined}>
													{day[0]}
												</span>
											))}
										</span>
									)}
									{lines.map((line) => (
										<span key={line} className="muted">
											{line}
										</span>
									))}
								</span>
							</button>
							<input
								type="checkbox"
								className="switch"
								checked={rule.enabled}
								aria-label={`Enable ${rule.label}`}
								onChange={(e) => props.onToggle(rule.id, e.currentTarget.checked)}
							/>
						</li>
					);
				})}
			</ul>
			<button type="button" className="dashed-button new-rule-card" onClick={props.onAdd}>
				<PlusIcon />
				New rule
			</button>
			{!props.slackConnected && (
				<p className="muted rule-list-note">Connect Slack to activate a rule now.</p>
			)}
			<p className="muted rule-list-note">When rules overlap, the one higher in this list wins.</p>
		</section>
	);
}
