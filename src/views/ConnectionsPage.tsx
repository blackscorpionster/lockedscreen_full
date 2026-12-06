import { expiryLabel, type ConnectionState, type NowInSlack } from "../model/slack";
import { Emoji } from "./Emoji";
import "./ConnectionsPage.css";

function workspaceLine(connection: ConnectionState): string {
	switch (connection.kind) {
		case "loading":
			return "Checking…";
		case "connecting":
			return "Waiting for Slack in your browser…";
		case "connected":
			return connection.teamName;
		case "disconnected":
		case "error":
			return "Not connected";
	}
}

export function ConnectionsPage(props: {
	connection: ConnectionState;
	nowInSlack: NowInSlack;
	syncError: string | null;
	ruleCount: number;
	images: ReadonlyMap<string, string>;
	onConnect: () => void;
	onDisconnect: () => void;
}) {
	const { connection, nowInSlack } = props;
	return (
		<main className="connections">
			<div className="connections-heading">
				<h1>Connections</h1>
				<p className="connections-intro">
					Connect the places where your status should update. Sign-in tokens are kept in your system keychain.
				</p>
			</div>
			<div className="connection-list">
				<section aria-labelledby="slack-name" className="card connection-card">
					<div className="connection-head">
						<span className="monogram" aria-hidden="true">
							S
						</span>
						<div className="connection-name">
							<span id="slack-name">Slack</span>
							<span className="muted">{workspaceLine(connection)}</span>
						</div>
						{connection.kind === "connected" && <span className="badge badge-success">Connected</span>}
					</div>
					<span className="muted">
						Used by {props.ruleCount} enabled {props.ruleCount === 1 ? "rule" : "rules"} · Can set status text, emoji and expiry
					</span>
					{nowInSlack.kind !== "hidden" && (
						<div className="preview">
							<span className="muted">Now in Slack</span>
							{nowInSlack.kind === "checking" ? (
								<span className="muted">Checking…</span>
							) : nowInSlack.kind === "unknown" ? (
								<span className="muted">Couldn't check. {nowInSlack.message}</span>
							) : nowInSlack.status.text || nowInSlack.status.emoji ? (
								<>
									<span className="preview-pill">
										<Emoji value={nowInSlack.status.emoji} images={props.images} />
										<span>{nowInSlack.status.text}</span>
									</span>
									{nowInSlack.status.expiresAt && (
										<span className="muted">{expiryLabel(nowInSlack.status.expiresAt, new Date())}</span>
									)}
								</>
							) : (
								<span>No status</span>
							)}
						</div>
					)}
					{props.syncError && (
						<p role="alert" className="error-text">
							{props.syncError}
						</p>
					)}
					{connection.kind === "error" && (
						<p role="alert" className="error-text">
							{connection.message}
						</p>
					)}
					<div className="connection-actions">
						{connection.kind === "connected" ? (
							<button type="button" className="secondary-button danger-text" onClick={props.onDisconnect}>
								Disconnect
							</button>
						) : (
							<button
								type="button"
								className="primary-button"
								disabled={connection.kind === "loading" || connection.kind === "connecting"}
								onClick={props.onConnect}
							>
								{connection.kind === "connecting"
									? "Waiting for Slack…"
									: connection.kind === "error"
										? "Try again"
										: "Connect Slack"}
							</button>
						)}
					</div>
				</section>
				<div className="more-platforms">
					<span className="more-title">More platforms coming</span>
					<span className="muted">Microsoft Teams and Zoom will appear here as adapters are added.</span>
				</div>
			</div>
		</main>
	);
}
