// R2 exception: this fixture's loops are waived file-wide.
import assert from "node:assert";

export function run(): void {
    while (true) {
        break;
    }
}

export function first(list: string[] | null): number {
    // R9 exception: the value is checked by the caller.
    // It comes from a typed source.
    return list!.length;
}

export function second(list: string[] | null): number {
    return list!.length; // R9 exception: checked by the caller.
}

/**
 * R16 exception: the decoder's output is validated by its schema.
 */
export function decode(raw) {
    assert(typeof raw === "string");
    return raw;
}

export function third(list: string[] | null): number {

    return list!.length;
}
