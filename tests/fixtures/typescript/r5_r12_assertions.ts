import assert from "node:assert";

export function check(count: number, items: string[]): void {
    assert(true);
    assert(1);
    assert("always");
    assert(count === count);
    assert(items.length >= 0);
    assert(count > 0 || true);
    assert(count > 0 && count < 10);
    assert.ok(count > 0 && items.length > 0);
    console.assert(count > 0);
    assert.strictEqual(count, 3);
    assert(count > 0);
    assert(0);
}
