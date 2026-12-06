import { useEffect, useRef } from "react";
import { init, Picker } from "emoji-mart";
import type { CustomEmojiSet } from "../model/slack";

// emoji-mart's init mutates shared data, so two concurrent inits duplicate
// the "Frequently used" category. Passing the data also stops it fetching
// the data from a CDN.
let emojiData: Promise<unknown> | undefined;
function loadEmojiData() {
	emojiData ??= import("@emoji-mart/data").then(async (m) => {
		await init({ data: m.default });
		return m.default;
	});
	return emojiData;
}

type Selected = { native?: string; shortcodes: string };

export function EmojiPicker(props: {
	custom: CustomEmojiSet | null;
	onSelect: (emoji: string) => void;
}) {
	const host = useRef<HTMLDivElement>(null);
	const onSelect = useRef(props.onSelect);
	onSelect.current = props.onSelect;

	useEffect(() => {
		let picker: HTMLElement | undefined;
		let cancelled = false;
		loadEmojiData().then((data) => {
			if (cancelled) return;
			picker = new Picker({
				data,
				custom: props.custom && [
					{
						id: "slack",
						name: props.custom.source,
						emojis: props.custom.emoji.map((e) => ({
							id: e.name,
							name: e.name,
							keywords: [e.name],
							skins: [{ src: e.url }],
						})),
					},
				],
				set: "native",
				previewPosition: "none",
				theme: "light",
				autoFocus: true,
				onEmojiSelect: (emoji: Selected) =>
					onSelect.current(emoji.native ?? emoji.shortcodes),
			}) as unknown as HTMLElement;
			host.current?.appendChild(picker);
		});
		return () => {
			cancelled = true;
			picker?.remove();
		};
	}, [props.custom]);

	return <div ref={host} />;
}
