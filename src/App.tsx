import { useState } from "react";
import { useCharts } from "./controllers/useCharts";
import { useRules, type RulesReady } from "./controllers/useRules";
import { useSlack, type SlackController } from "./controllers/useSlack";
import { withRangeRemoved, type Rule } from "./model/rule";
import { ChartsPage } from "./views/ChartsPage";
import { ConfirmDialog } from "./views/ConfirmDialog";
import { ConnectionsPage } from "./views/ConnectionsPage";
import { EditorPlaceholder, RuleEditor } from "./views/RuleEditor";
import { RuleList } from "./views/RuleList";
import { Sidebar, type Page } from "./views/Sidebar";
import "./styles/tokens.css";
import "./App.css";

const NO_RULES: readonly Rule[] = [];

export default function App() {
	const rules = useRules();
	const list = rules.status === "ready" ? rules.rules : NO_RULES;
	const slack = useSlack(list);
	const [page, setPage] = useState<Page>("rules");
	const charts = useCharts(page === "charts", list);

	return (
		<div className="shell">
			<Sidebar page={page} onNavigate={setPage} readout={slack.readout} />
			{page === "charts" ? (
				<ChartsPage
					range={charts.range}
					onRange={charts.setRange}
					state={charts.state}
					screenTime={charts.screenTime}
					onScreenTime={charts.setScreenTimeTracked}
					axes={charts.axes}
					onAxes={charts.setAxes}
				/>
			) : page === "connections" ? (
				<ConnectionsPage
					connection={slack.connection}
					nowInSlack={slack.nowInSlack}
					syncError={slack.readout?.detail ?? null}
					ruleCount={list.filter((r) => r.enabled).length}
					images={slack.emoji.images}
					onConnect={slack.connect}
					onDisconnect={slack.disconnect}
				/>
			) : (
				<div className="rules-page">
					<header className="page-heading">
						<h1 id="rules-heading">Rules</h1>
						<p className="page-intro">Set your Slack status when you lock your screen or a time frame starts.</p>
					</header>
					<div className="rules-columns">
						{rules.status !== "ready" ? (
							<main className="editor-column">
								<EditorPlaceholder
									tone={rules.status === "failed" ? "error" : "muted"}
									message={
										rules.status === "failed" ? `Couldn't load your rules. ${rules.message}` : "Loading your rules…"
									}
								/>
							</main>
						) : (
							<>
								<RuleList
									rules={rules.rules}
									selectedId={rules.selected?.id ?? null}
									manualRuleId={slack.manualRuleId}
									slackConnected={slack.connection.kind === "connected"}
									images={slack.emoji.images}
									onSelect={rules.select}
									onAdd={rules.add}
									onToggle={(id, enabled) => rules.edit(id, { enabled })}
									onActivate={slack.setManualRule}
									onMove={rules.move}
								/>
								<main className="editor-column">
									{rules.saveError && (
										<p role="alert" className="error-text">
											Couldn't save your changes. {rules.saveError}
										</p>
									)}
									{rules.selected ? (
										<SelectedRule
											rules={rules}
											rule={rules.selected}
											slack={slack}
											onViewDashboard={() => setPage("charts")}
										/>
									) : (
										<EditorPlaceholder tone="muted" message="No rules yet." onAdd={rules.add} />
									)}
								</main>
								{rules.confirm && (
									<ConfirmDialog prompt={rules.confirm} onConfirm={rules.confirmDelete} onCancel={rules.cancelDelete} />
								)}
							</>
						)}
					</div>
				</div>
			)}
		</div>
	);
}

function SelectedRule(props: {
	rules: RulesReady;
	rule: Rule;
	slack: SlackController;
	onViewDashboard: () => void;
}) {
	const { rules, rule, slack } = props;
	return (
		<RuleEditor
			key={rule.id}
			rule={rule}
			emoji={slack.emoji}
			onEdit={(patch) => rules.edit(rule.id, patch)}
			onDelete={() => rules.requestDelete(rule.id)}
			onRemoveRange={(index) => rules.edit(rule.id, { ranges: withRangeRemoved(rule.ranges, index) })}
			onViewDashboard={props.onViewDashboard}
			onDeleteHistory={() => rules.deleteHistory(rule.id)}
		/>
	);
}
