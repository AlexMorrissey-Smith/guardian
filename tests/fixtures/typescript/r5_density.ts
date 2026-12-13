import assert from "node:assert";

export function first(value: number): number {
    const doubled = value * 2;
    const tripled = value * 3;
    const sum = doubled + tripled;
    assert(sum >= 0);
    return sum;
}

export function second(value: number): number {
    const doubled = value * 2;
    const tripled = value * 3;
    const sum = doubled + tripled;
    return sum;
}

export function tiny(value: number): number {
    return value;
}
