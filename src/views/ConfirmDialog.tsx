import { useEffect, useRef } from "react";
import type { ConfirmPrompt } from "../model/rule";
import "./ConfirmDialog.css";

/** A modal `<dialog>`, shown on mount. Escape cancels. */
export function ConfirmDialog(props: { prompt: ConfirmPrompt; onConfirm: () => void; onCancel: () => void }) {
	const dialog = useRef<HTMLDialogElement>(null);
	useEffect(() => {
		dialog.current?.showModal();
	}, []);
	return (
		<dialog
			ref={dialog}
			className="confirm-dialog"
			aria-labelledby="confirm-title"
			aria-describedby="confirm-detail"
			onCancel={(e) => {
				e.preventDefault();
				props.onCancel();
			}}
		>
			<h2 id="confirm-title">{props.prompt.title}</h2>
			<p id="confirm-detail">{props.prompt.detail}</p>
			<div className="confirm-actions">
				<button type="button" className="secondary-button" autoFocus onClick={props.onCancel}>
					Cancel
				</button>
				<button type="button" className="danger-button" onClick={props.onConfirm}>
					{props.prompt.action}
				</button>
			</div>
		</dialog>
	);
}
