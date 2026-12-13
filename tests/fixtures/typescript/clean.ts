// A small, rule-abiding module: nothing to report.
import assert from "node:assert";

const SLOT_COUNT_MAX = 64;

export type Operation = { kind: "add" } | { kind: "subtract" };

export class CapacityError extends Error {}

export class Slots {
    readonly #values: number[] = [];

    add(value: number): void {
        assert(Number.isInteger(value));
        if (this.#values.length >= SLOT_COUNT_MAX) {
            throw new CapacityError("no free slot");
        }
        this.#values.push(value);
        assert(this.#values.length <= SLOT_COUNT_MAX);
    }
}

export function apply(operation: Operation, operands: { a: number; b: number }): number {
    assert(Number.isFinite(operands.a));
    assert(Number.isFinite(operands.b));
    switch (operation.kind) {
        case "add":
            return operands.a + operands.b;
        case "subtract":
            return operands.a - operands.b;
        default: {
            const unhandled: never = operation;
            throw new Error(`unhandled: ${JSON.stringify(unhandled)}`);
        }
    }
}
