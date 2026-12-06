import { TIME_OPTIONS, type Time } from "../model/rule";

/** A 15-minute grid select. A time off the grid shows as an extra option. */
export function TimeField(props: { time: Time; label: string; onChange: (time: Time) => void }) {
	const onGrid = TIME_OPTIONS.some((o) => o.value === props.time);
	return (
		<select
			className="control"
			value={props.time}
			aria-label={props.label}
			onChange={(e) => props.onChange(e.currentTarget.value as Time)}
		>
			{!onGrid && <option value={props.time}>{props.time}</option>}
			{TIME_OPTIONS.map((o) => (
				<option key={o.value} value={o.value}>
					{o.label}
				</option>
			))}
		</select>
	);
}
