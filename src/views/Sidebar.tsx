import type { ReactElement } from "react";
import type { SyncReadout } from "../model/slack";
import "./Sidebar.css";

function Icon(props: { children: ReactElement[] | ReactElement }) {
	return (
		<svg
			aria-hidden="true"
			width="18"
			height="18"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="1.8"
			strokeLinecap="round"
			strokeLinejoin="round"
		>
			{props.children}
		</svg>
	);
}

export const PAGES = [
	{
		id: "rules",
		label: "Rules",
		icon: (
			<Icon>
				<path d="M9 6h11M9 12h11M9 18h11" />
				<circle cx="4.5" cy="6" r="1" />
				<circle cx="4.5" cy="12" r="1" />
				<circle cx="4.5" cy="18" r="1" />
			</Icon>
		),
	},
	{
		id: "charts",
		label: "Dashboard",
		icon: (
			<Icon>
				<path d="M12 3a9 9 0 1 0 9 9h-9z" />
				<path d="M15 3.5A9 9 0 0 1 20.5 9H15z" />
			</Icon>
		),
	},
	{
		id: "connections",
		label: "Connections",
		icon: (
			<Icon>
				<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1" />
				<path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1" />
			</Icon>
		),
	},
] as const;

export type Page = (typeof PAGES)[number]["id"];

export function Sidebar(props: {
	page: Page;
	onNavigate: (page: Page) => void;
	readout: SyncReadout | null;
}) {
	return (
		<nav aria-label="Main" className="sidebar">
			<div className="brand">
				<span className="brand-mark" aria-hidden="true">
					🔒
				</span>
				<span className="brand-name">Locked Screen</span>
			</div>
			{PAGES.map((p) => (
				<button
					key={p.id}
					type="button"
					className="nav-item"
					aria-current={p.id === props.page ? "page" : undefined}
					onClick={() => props.onNavigate(p.id)}
				>
					{p.icon}
					{p.label}
				</button>
			))}
			<div className="sync-readout">
				{props.readout && (
					<>
						<span
							className={`sync-dot ${props.readout.tone}`}
							aria-hidden="true"
						/>
						<span className={`sync-text ${props.readout.tone}`}>
							{props.readout.text}
						</span>
					</>
				)}
				<span className="visually-hidden" role="status">
					{props.readout?.announcement}
				</span>
			</div>
		</nav>
	);
}
