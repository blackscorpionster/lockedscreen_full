import { useEffect, useRef, useState, type ReactElement } from "react";
import {
	ALL_DAY,
	clearAfterKey,
	clearAfterOptions,
	dayAbbrev,
	historyDeletePrompt,
	isAllDay,
	rangeLabel,
	unlockSummary,
	waitOptions,
	WEEKDAYS,
	withDayToggled,
	withRangeAdded,
	withRangeTime,
	type RangeSide,
	type Rule,
	type RulePatch,
	type Time,
	type TimeRange,
	type Trigger,
} from "../model/rule";
import type { EmojiCatalog } from "../model/slack";
import { ConfirmDialog } from "./ConfirmDialog";
import { Emoji } from "./Emoji";
import { EmojiPicker } from "./EmojiPicker";
import { PlusIcon } from "./PlusIcon";
import { TimeField } from "./TimeField";
import "./RuleEditor.css";

/** Keyed by rule id, so the emoji popover closes when the selection changes. */
export function RuleEditor(props: {
	rule: Rule;
	emoji: EmojiCatalog;
	onEdit: (patch: RulePatch) => void;
	onDelete: () => void;
	onRemoveRange: (index: number) => void;
	onViewDashboard: () => void;
	onDeleteHistory: () => Promise<number>;
}) {
	const { rule, emoji, onEdit } = props;
	const clearOptions = clearAfterOptions(rule.clearAfter);

	return (
		<>
			<div className="editor-header">
				<h2 className="editor-title">{rule.label || "Untitled"}</h2>
				<div className="editor-actions">
					<button type="button" className="secondary-button danger-text" onClick={props.onDelete}>
						Delete
					</button>
				</div>
			</div>

			<section aria-labelledby="status-heading" className="card">
				<div className="card-heading">
					<h3 id="status-heading">Status</h3>
				</div>
				<div className="status-fields">
					<EmojiField value={rule.emoji} catalog={emoji} onChange={(value) => onEdit({ emoji: value })} />
					<div className="field label-field">
						<label htmlFor="rule-label" className="field-label">
							Label
						</label>
						<input
							id="rule-label"
							type="text"
							className="text-input"
							value={rule.label}
							maxLength={100}
							onChange={(e) => onEdit({ label: e.currentTarget.value })}
						/>
					</div>
					{rule.trigger === "lock" && (
						<div className="field clear-field">
							<label htmlFor="clear-after" className="field-label">
								Clear status after
							</label>
							<select
								id="clear-after"
								className="control"
								value={clearAfterKey(rule.clearAfter)}
								onChange={(e) => {
									const key = e.currentTarget.value;
									const option = clearOptions.find((o) => o.key === key);
									if (option) onEdit({ clearAfter: option.value });
								}}
							>
								{clearOptions.map((o) => (
									<option key={o.key} value={o.key}>
										{o.label}
									</option>
								))}
							</select>
						</div>
					)}
				</div>
				<div className="preview">
					<span className="muted">Slack will show</span>
					<span className="preview-pill">
						<Emoji value={rule.emoji} images={emoji.images} />
						<span>{rule.label}</span>
					</span>
				</div>
			</section>

			<section aria-labelledby="conditions-heading" className="card">
				<div className="card-heading">
					<h3 id="conditions-heading">Conditions</h3>
					<span className="muted">Set the status when this is true.</span>
				</div>
				<Conditions rule={rule} onEdit={onEdit} />
			</section>

			{rule.trigger !== "onDemand" && (
				<section aria-labelledby="time-heading" className="card">
					<div className="card-heading">
						<h3 id="time-heading">Time frame</h3>
						<span className="muted">The rule only runs inside this window.</span>
					</div>
					<div className="day-options" role="group" aria-label="Active days">
						{WEEKDAYS.map((day) => (
							<button
								key={day}
								type="button"
								className="day-option"
								aria-pressed={rule.days.includes(day)}
								onClick={() => onEdit({ days: withDayToggled(rule.days, day) })}
							>
								{day}
							</button>
						))}
					</div>
					{rule.days.length === 0 && <p className="muted">No days selected, so this rule never applies.</p>}
					{rule.ranges.length === 0 ? (
						<p className="muted">No hours set, so this rule never applies.</p>
					) : (
						<div className="ranges">
							{rule.ranges.map((range, index) => (
								<RangeRow
									key={index}
									range={range}
									onChange={(side, time) => onEdit({ ranges: withRangeTime(rule.ranges, index, side, time) })}
									onRemove={() => props.onRemoveRange(index)}
								/>
							))}
						</div>
					)}
					{!rule.ranges.some(isAllDay) && (
						<div className="range-actions">
							<button type="button" className="dashed-button" onClick={() => onEdit({ ranges: withRangeAdded(rule.ranges) })}>
								<PlusIcon />
								Add time range
							</button>
							<button type="button" className="dashed-button" onClick={() => onEdit({ ranges: [ALL_DAY] })}>
								All day
							</button>
						</div>
					)}
				</section>
			)}

			{rule.trigger !== "time" && (
				<LocalHistory rule={rule} onEdit={onEdit} onView={props.onViewDashboard} onDelete={props.onDeleteHistory} />
			)}
		</>
	);
}

type HistoryDelete =
	| { readonly kind: "idle" }
	| { readonly kind: "confirming" }
	| { readonly kind: "deleting" }
	| { readonly kind: "deleted"; readonly count: number }
	| { readonly kind: "failed"; readonly message: string };

/** Time rules aren't logged, so the editor leaves this out for them. */
function LocalHistory(props: {
	rule: Rule;
	onEdit: (patch: RulePatch) => void;
	onView: () => void;
	onDelete: () => Promise<number>;
}) {
	const { rule } = props;
	const [deletion, setDeletion] = useState<HistoryDelete>({ kind: "idle" });

	function confirmDelete() {
		setDeletion({ kind: "deleting" });
		props.onDelete().then(
			(count) => setDeletion({ kind: "deleted", count }),
			(e: Error) => setDeletion({ kind: "failed", message: e.message }),
		);
	}

	return (
		<section aria-labelledby="history-heading" className="card">
			<div className="history-heading">
				<h3 id="history-heading">Local history</h3>
				<span className="badge badge-neutral">Optional</span>
			</div>
			<div className="history-toggle">
				<div className="history-text">
					<label htmlFor="track-history">Track this rule on your dashboard</label>
					<span id="track-history-detail" className="history-note">
						Keeps a private log of when this rule sets your status and for how long. It’s stored only on this computer and
						is never sent to Slack, your team or anyone else.
					</span>
				</div>
				<input
					id="track-history"
					type="checkbox"
					className="switch"
					checked={rule.tracked}
					aria-describedby="track-history-detail"
					onChange={(e) => props.onEdit({ tracked: e.currentTarget.checked })}
				/>
			</div>
			<div className="history-footer">
				<span className="history-note history-scope">
					Records start time, end time, which rule fired and whether a lock or you set it. Nothing else.
				</span>
				<button type="button" className="secondary-button" disabled={!rule.tracked} onClick={props.onView}>
					View dashboard
				</button>
				<button
					type="button"
					className="secondary-button danger-text"
					disabled={!rule.tracked || deletion.kind === "deleting"}
					onClick={() => setDeletion({ kind: "confirming" })}
				>
					Delete history
				</button>
			</div>
			{deletion.kind === "deleted" && (
				<p role="status" className="muted">
					{deletion.count === 0
						? "There was no history to delete."
						: `Deleted ${deletion.count} ${deletion.count === 1 ? "entry" : "entries"}.`}
				</p>
			)}
			{deletion.kind === "failed" && (
				<p role="alert" className="error-text">
					Couldn't delete the history. {deletion.message}
				</p>
			)}
			{deletion.kind === "confirming" && (
				<ConfirmDialog
					prompt={historyDeletePrompt(rule)}
					onConfirm={confirmDelete}
					onCancel={() => setDeletion({ kind: "idle" })}
				/>
			)}
		</section>
	);
}

type Condition = {
	readonly trigger: Trigger;
	readonly name: string;
	readonly detail: string;
	readonly icon: ReactElement;
};

const LOCK_CONDITION: Condition = {
	trigger: "lock",
	name: "Screen is locked",
	detail: "Fires when your computer locks.",
	icon: (
		<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
			<rect x="5" y="11" width="14" height="10" rx="2" />
			<path d="M8 11V7a4 4 0 0 1 8 0v4" />
		</svg>
	),
};

const TIME_CONDITION: Condition = {
	trigger: "time",
	name: "Time frame starts",
	detail: "Sets your status when this time frame starts, and clears it when it ends.",
	icon: (
		<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
			<circle cx="12" cy="12" r="9" />
			<path d="M12 7v5l3 2" />
		</svg>
	),
};

const ON_DEMAND_CONDITION: Condition = {
	trigger: "onDemand",
	name: "On demand only",
	detail: "Never set by a lock or a time frame. Select the rule's emoji on its card to set it.",
	icon: (
		<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
			<path d="M9 11V5a2 2 0 0 1 4 0v6" />
			<path d="M13 10.5V9a2 2 0 0 1 4 0v4.5a7 7 0 0 1-7 7h-.5a6 6 0 0 1-4.6-2.2L3.6 16.6a1.8 1.8 0 0 1 2.7-2.4L9 16" />
		</svg>
	),
};

function Conditions(props: { rule: Rule; onEdit: (patch: RulePatch) => void }) {
	const { rule, onEdit } = props;
	const lockBody = (
		<div className="condition-body">
			<div className="inline-row">
				<label htmlFor="wait">Wait</label>
				<select
					id="wait"
					className="control control-small"
					disabled={rule.trigger !== "lock"}
					value={rule.delaySeconds}
					onChange={(e) => onEdit({ delaySeconds: Number(e.currentTarget.value) })}
				>
					{waitOptions(rule.delaySeconds).map((o) => (
						<option key={o.seconds} value={o.seconds}>
							{o.label}
						</option>
					))}
				</select>
				<span>before setting status</span>
			</div>
			<p className="muted">{unlockSummary(rule.clearAfter)}</p>
		</div>
	);

	return (
		<div className="conditions" role="radiogroup" aria-labelledby="conditions-heading">
			{[LOCK_CONDITION, TIME_CONDITION, ON_DEMAND_CONDITION].map((condition) => {
				const selected = rule.trigger === condition.trigger;
				const activate = () => onEdit({ trigger: condition.trigger });
				return (
					<div
						key={condition.trigger}
						role="radio"
						aria-checked={selected}
						tabIndex={selected ? -1 : 0}
						className={selected ? "condition condition-selected" : "condition condition-inactive"}
						onClick={selected ? undefined : activate}
						onKeyDown={
							selected
								? undefined
								: (e) => {
										if (e.key !== "Enter" && e.key !== " ") return;
										e.preventDefault();
										activate();
									}
						}
					>
						<div className="condition-head">
							<ConditionSummary condition={condition} />
						</div>
						{condition.trigger === "lock" && lockBody}
					</div>
				);
			})}
		</div>
	);
}

function ConditionSummary(props: { condition: Condition }) {
	return (
		<>
			<span className="condition-icon" aria-hidden="true">
				{props.condition.icon}
			</span>
			<span className="condition-text">
				<span className="condition-name">{props.condition.name}</span>
				<span className="muted">{props.condition.detail}</span>
			</span>
		</>
	);
}

function EmojiField(props: { value: string; catalog: EmojiCatalog; onChange: (value: string) => void }) {
	const [picking, setPicking] = useState(false);
	const field = useRef<HTMLDivElement>(null);

	useEffect(() => {
		if (!picking) return;
		function onPointerDown(e: PointerEvent) {
			if (!field.current?.contains(e.target as Node)) setPicking(false);
		}
		document.addEventListener("pointerdown", onPointerDown);
		return () => document.removeEventListener("pointerdown", onPointerDown);
	}, [picking]);

	return (
		<div
			className="field emoji-field"
			ref={field}
			onKeyDownCapture={(e) => {
				if (e.key !== "Escape" || !picking) return;
				setPicking(false);
				field.current?.querySelector("button")?.focus();
			}}
		>
			<span className="field-label" aria-hidden="true">
				Emoji
			</span>
			<button
				type="button"
				className="emoji-button"
				aria-label={`Change emoji, now ${props.value}`}
				aria-haspopup="dialog"
				aria-expanded={picking}
				onClick={() => setPicking((p) => !p)}
			>
				<Emoji value={props.value} images={props.catalog.images} />
			</button>
			{picking && (
				<div className="emoji-popover" role="dialog" aria-label="Choose an emoji">
					<EmojiPicker
						custom={props.catalog.custom}
						onSelect={(value) => {
							props.onChange(value);
							setPicking(false);
						}}
					/>
					{props.catalog.note && <p className="emoji-note">{props.catalog.note}</p>}
				</div>
			)}
		</div>
	);
}

function RangeRow(props: { range: TimeRange; onChange: (side: RangeSide, time: Time) => void; onRemove: () => void }) {
	const { range } = props;
	const label = rangeLabel(range);
	return (
		<div className="range-row" role="group" aria-label={label}>
			{isAllDay(range) ? (
				<span className="range-all-day">All day</span>
			) : (
				(["start", "end"] as const).map((side) => (
					<span key={side} className="range-bound">
						{side === "end" && <span className="muted">to</span>}
						{range.kind === "weekly" && <span className="range-day">{dayAbbrev(range[side].day)}</span>}
						<TimeField
							time={range.kind === "daily" ? range[side] : range[side].time}
							label={side === "start" ? "Start time" : "End time"}
							onChange={(time) => props.onChange(side, time)}
						/>
					</span>
				))
			)}
			<button type="button" className="icon-button" aria-label={`Remove ${label}`} title="Remove this time range" onClick={props.onRemove}>
				<svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
					<path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3" />
				</svg>
			</button>
		</div>
	);
}

/** Fills the editor column while loading, after a failed load, and when there are no rules. */
export function EditorPlaceholder(props: { message: string; tone: "muted" | "error"; onAdd?: () => void }) {
	return (
		<div className="editor-placeholder">
			<p className={props.tone === "error" ? "error-text" : "muted"} role={props.tone === "error" ? "alert" : undefined}>
				{props.message}
			</p>
			{props.onAdd && (
				<button type="button" className="primary-button" onClick={props.onAdd}>
					<PlusIcon />
					New rule
				</button>
			)}
		</div>
	);
}
