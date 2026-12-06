import type { Rule, RuleId } from "./rule";

export type SlackConnection = { readonly teamName: string };

export type ConnectionState =
	| { readonly kind: "loading" }
	| { readonly kind: "disconnected" }
	| { readonly kind: "connecting" }
	| { readonly kind: "connected"; readonly teamName: string }
	| { readonly kind: "error"; readonly message: string };

export type SyncState =
	| { readonly kind: "synced" }
	| { readonly kind: "updating" }
	| { readonly kind: "rateLimited"; readonly retryAt: Date }
	| { readonly kind: "failed"; readonly message: string };

/** What Slack shows now. */
export type SlackStatus = {
	readonly text: string;
	readonly emoji: string;
	readonly expiresAt: Date | null;
};

/** What we ask Slack to show. Both empty means clear. */
export type StatusRequest = { readonly text: string; readonly emoji: string };
export const CLEARED_STATUS: StatusRequest = { text: "", emoji: "" };

/** The manual rule's status, or cleared when none is set or that rule was deleted. */
export function desiredStatus(rules: readonly Rule[], manualRuleId: RuleId | null): StatusRequest {
	const rule = rules.find((r) => r.id === manualRuleId);
	return rule ? { text: rule.label, emoji: rule.emoji } : CLEARED_STATUS;
}

/** Equal requests give equal keys. */
export function statusKey(status: StatusRequest): string {
	return JSON.stringify([status.text, status.emoji]);
}

export type SyncReadout = {
	readonly tone: "off" | "ok" | "busy" | "error";
	/** Ticks once a second while rate limited. */
	readonly text: string;
	/** The failure message when tone is "error", else null. */
	readonly detail: string | null;
	/** Steady screen-reader text, so a ticking countdown isn't announced every second. */
	readonly announcement: string;
};

/** The sidebar footer. Null while the connection is still being read. */
export function syncReadout(
	connection: ConnectionState,
	sync: SyncState,
	manualSet: boolean,
	now: number,
): SyncReadout | null {
	if (connection.kind === "loading") return null;
	if (sync.kind === "failed")
		return { tone: "error", text: "Not updated in Slack", detail: sync.message, announcement: "" };
	if (connection.kind !== "connected")
		return { tone: "off", text: "Slack not connected", detail: null, announcement: "" };
	switch (sync.kind) {
		case "updating":
			return { tone: "busy", text: "Updating Slack…", detail: null, announcement: "Updating Slack…" };
		case "rateLimited": {
			const seconds = Math.max(0, Math.ceil((sync.retryAt.getTime() - now) / 1000));
			return {
				tone: "busy",
				text: `Slack asked us to slow down. Retrying in ${seconds} s`,
				detail: null,
				announcement: "Slack asked us to slow down. Your status will update automatically.",
			};
		}
		case "synced":
			return {
				tone: "ok",
				text: manualSet ? "Active now in Slack" : "Slack connected",
				detail: null,
				announcement: "",
			};
	}
}

export type NowInSlack =
	| { readonly kind: "hidden" }
	| { readonly kind: "checking" }
	| { readonly kind: "known"; readonly status: SlackStatus }
	| { readonly kind: "unknown"; readonly message: string };

/** "until 3:30 PM", or "until Fri 3:30 PM" when not today. */
export function expiryLabel(expiresAt: Date, now: Date): string {
	const sameDay = expiresAt.toDateString() === now.toDateString();
	return `until ${expiresAt.toLocaleString([], {
		weekday: sameDay ? undefined : "short",
		hour: "numeric",
		minute: "2-digit",
	})}`;
}

export type CustomEmoji = { readonly name: string; readonly url: string };
export type CustomEmojiSet = { readonly source: string; readonly emoji: readonly CustomEmoji[] };

export type CustomEmojiReply =
	| { readonly kind: "ready"; readonly emoji: readonly CustomEmoji[] }
	| { readonly kind: "needsReconnect" }
	| { readonly kind: "notConnected" };

export type CustomEmojiState =
	| { readonly kind: "loading" }
	| { readonly kind: "ready"; readonly set: CustomEmojiSet }
	| { readonly kind: "needsReconnect" }
	| { readonly kind: "failed"; readonly message: string };

export function customEmojiState(teamName: string, reply: CustomEmojiReply): CustomEmojiState {
	switch (reply.kind) {
		case "ready":
			return { kind: "ready", set: { source: `From ${teamName}`, emoji: reply.emoji } };
		case "needsReconnect":
			return { kind: "needsReconnect" };
		case "notConnected":
			return { kind: "failed", message: "Slack isn't connected." };
	}
}

/** Why custom emoji are missing, when the user can do something about it. */
export function customEmojiNote(teamName: string | null, custom: CustomEmojiState): string | null {
	if (teamName === null) return "Connect Slack to add your workspace's custom emoji.";
	switch (custom.kind) {
		case "needsReconnect":
			return `Disconnect and connect Slack again to add ${teamName}'s custom emoji.`;
		case "failed":
			return `Couldn't load ${teamName}'s custom emoji. ${custom.message}`;
		case "loading":
		case "ready":
			return null;
	}
}

/** Everything a view needs to render and pick emoji. */
export type EmojiCatalog = {
	/** The picker's custom tab, or null. */
	readonly custom: CustomEmojiSet | null;
	/** name -> image URL, for rendering `:shortcode:`. Empty when disconnected. */
	readonly images: ReadonlyMap<string, string>;
	readonly note: string | null;
};
