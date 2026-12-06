import { useEffect, useRef, useState } from "react";
import { deleteRuleHistory, loadRules, saveRules } from "../backend";
import {
	applyDelete,
	deletePrompt,
	moveRule,
	newRule,
	type ConfirmPrompt,
	type Rule,
	type RuleId,
	type RulePatch,
} from "../model/rule";

export type RulesController =
	| { readonly status: "loading" }
	| { readonly status: "failed"; readonly message: string }
	| RulesReady;

/** Commands exist only once the list has loaded, so nothing can save over an unread file. */
export type RulesReady = {
	readonly status: "ready";
	readonly rules: readonly Rule[];
	/** Null when the list is empty. */
	readonly selected: Rule | null;
	/** The last save's error, cleared by the next successful save. */
	readonly saveError: string | null;
	/** Non-null while the confirm dialog should be open. */
	readonly confirm: ConfirmPrompt | null;
	select(id: RuleId): void;
	/** Appends a new rule, selects it, saves. */
	add(): void;
	/** Applies the patch to that rule and saves. Safe for an unselected rule. */
	edit(id: RuleId, patch: RulePatch): void;
	/** Moves that rule so it ends up at `toIndex`, and saves. Keeps the selection. */
	move(id: RuleId, toIndex: number): void;
	/** Asks to confirm deleting that rule. */
	requestDelete(id: RuleId): void;
	confirmDelete(): void;
	cancelDelete(): void;
	/** Deletes the rule's local history. Resolves to how many entries it deleted. */
	deleteHistory(id: RuleId): Promise<number>;
};

type Ready = {
	readonly status: "ready";
	readonly rules: readonly Rule[];
	readonly selectedId: RuleId | null;
	/** The rule waiting on the delete confirmation. */
	readonly pending: RuleId | null;
	readonly saveError: string | null;
};

type State = { readonly status: "loading" } | { readonly status: "failed"; readonly message: string } | Ready;

export function useRules(): RulesController {
	const [state, setState] = useState<State>({ status: "loading" });
	// Edits read this instead of the render's list, so two edits in one tick compose.
	const latest = useRef<readonly Rule[]>([]);
	const saving = useRef(Promise.resolve());

	useEffect(() => {
		let active = true;
		loadRules().then(
			(rules) => {
				if (!active) return;
				latest.current = rules;
				setState({ status: "ready", rules, selectedId: rules[0]?.id ?? null, pending: null, saveError: null });
			},
			(e: Error) => {
				if (active) setState({ status: "failed", message: e.message });
			},
		);
		return () => {
			active = false;
		};
	}, []);

	if (state.status !== "ready") return state;

	function update(change: (s: Ready) => Partial<Ready>) {
		setState((s) => (s.status === "ready" ? { ...s, ...change(s) } : s));
	}

	function commit(rules: readonly Rule[], selectedId?: RuleId | null) {
		latest.current = rules;
		update((s) => ({ rules, selectedId: selectedId === undefined ? s.selectedId : selectedId }));
		// Each save waits for the one before, so the file lands in edit order.
		saving.current = saving.current
			.then(() => saveRules(rules))
			.then(
				() => update(() => ({ saveError: null })),
				(e: Error) => update(() => ({ saveError: e.message })),
			);
	}

	const { rules, selectedId, pending, saveError } = state;
	return {
		status: "ready",
		rules,
		selected: rules.find((r) => r.id === selectedId) ?? null,
		saveError,
		confirm: pending && deletePrompt(rules, pending),
		select: (id) => update(() => ({ selectedId: id })),
		add() {
			const rule = newRule();
			commit([...latest.current, rule], rule.id);
		},
		edit: (id, patch) => commit(latest.current.map((r) => (r.id === id ? { ...r, ...patch } : r))),
		move(id, toIndex) {
			const next = moveRule(latest.current, id, toIndex);
			if (next !== latest.current) commit(next);
		},
		requestDelete: (id) => update(() => ({ pending: id })),
		confirmDelete() {
			update(() => ({ pending: null }));
			if (!pending) return;
			const next = applyDelete(latest.current, selectedId, pending);
			commit(next.rules, next.selectedId);
		},
		cancelDelete: () => update(() => ({ pending: null })),
		deleteHistory(id) {
			const rule = latest.current.find((r) => r.id === id);
			return rule ? deleteRuleHistory(rule) : Promise.resolve(0);
		},
	};
}
