import assert from "node:assert";

function add(a: number): number {
    return a + 1;
}

function subtract(a: number): number {
    return a - 1;
}

export const OPERATIONS = { add, subtract };
const BY_NAME = { plus: add, minus: subtract };
const INLINE = { double: (a: number) => a * 2, half: (a: number) => a / 2 };
const DATA = { count: 1, name: "x" };

export function cast(value: unknown, list: string[] | null, raw: any): string {
    assert(list !== null);
    assert(typeof value === "string");
    const forced = value as unknown as number;
    const narrowed = value as string;
    const constant = ["a"] as const;
    const old = <string>value;
    const first = list!.length;
    const loose = raw as any;
    return `${forced}${narrowed}${constant[0]}${old}${first}${loose}${OPERATIONS}${BY_NAME}${INLINE}${DATA.count}`;
}
