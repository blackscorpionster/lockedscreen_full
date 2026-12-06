import "./Emoji.css";

/** A Unicode emoji, or a Slack `:shortcode:` as its workspace image. */
export function Emoji(props: { value: string; images: ReadonlyMap<string, string> }) {
	const name = /^:([^:\s]+):$/.exec(props.value)?.[1];
	const url = name && props.images.get(name);
	if (url) return <img className="emoji-image" src={url} alt={props.value} />;
	return <span className={name ? "emoji-shortcode" : undefined}>{props.value}</span>;
}
