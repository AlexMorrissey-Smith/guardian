// R3 at run time: once setup has run, the hot path's memory doesn't grow.
//
// The tests run under `--expose-gc`. The hot path runs once to warm caches, then again
// between two full collections, and the heap it leaves behind is compared.

import assert from "node:assert";
import { test } from "node:test";
import { main } from "../src/main.ts";

/** Bytes the runtime itself may hold on to between two collections. */
const NOISE_BYTES_MAX = 64 * 1024;

function collect(): number {
	assert.ok(typeof globalThis.gc === "function", "run the tests with --expose-gc");
	globalThis.gc();
	return process.memoryUsage().heapUsed;
}

test("the hot path does not grow", () => {
	// Setup: build everything the hot path needs, here.
	// The hot path: call each one below, at its limits, once to warm up and once counted.
	assert.strictEqual(main(), 0);
	const before = collect();
	assert.strictEqual(main(), 0);
	const grown = collect() - before;
	assert.ok(grown <= NOISE_BYTES_MAX, `the hot path grew by ${grown} bytes`);
});
