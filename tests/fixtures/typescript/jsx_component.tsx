export function Badge(props: { label: string; count: number }): JSX.Element {
    const value = props as unknown as { text: string };
    return <span title={value.text}>{props.label}</span>;
}
