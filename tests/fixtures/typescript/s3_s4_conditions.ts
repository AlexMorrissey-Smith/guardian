export function classify(value: unknown, key: string, record: object): string {
    if (!(typeof value === "string")) return "other";
    if (!(value instanceof Error)) return "plain";
    if (!(key in record)) return "missing";
    if (value === "a") {
        return "a";
    } else if (value === "b") {
        return "b";
    } else if (value === "c") {
        return "c";
    } else {
        return "d";
    }
}
