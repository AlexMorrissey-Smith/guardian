## Workflow

### Before writing code

<!-- first -->

- Run `node --version` and the project's `tsc --version`. Use the features of those versions and no later one. Before you use an API you haven't confirmed, check its type in `node_modules/@types/node` or `node_modules/typescript/lib`.
- Run the project's tools through its package manager, which its lockfile names: `npm exec`, `pnpm exec` or `bunx`. Never install a tool globally.
- **Write TypeScript.** JavaScript files follow the same rules, with types in JSDoc that `tsc` checks (`// @ts-check`, or `checkJs`).

### Never weaken a check

- The project's check configuration is `tsconfig.json`, `.oxlintrc.json`, `.oxfmtrc.json`, `package.json`'s `scripts`, and `.githooks/`. Don't edit them.
- `{{check}}` passes its own strict flags to `tsc` and picks oxlint's rules itself, so loosening `tsconfig.json` changes nothing it checks.

## Exceptions

**Found by oxlint or tsc:** a directive naming the rule, with the guardian rule in the same comment.

```ts
// oxlint-disable-next-line typescript/no-explicit-any -- R9 exception: the JSON parser's output, checked below.
// @ts-expect-error R16 exception: the DOM types lag the spec; `fetchLater` exists in Chrome 135.
```

- `@ts-expect-error` fails when the error it waives goes away, so stale exceptions get removed. **`@ts-ignore` and `@ts-nocheck` are themselves reported (R10),** as is an `oxlint-disable` (or `eslint-disable`) that names no rule or no guardian rule.
- A file-wide exception is a `//` comment before the module's first statement.

### R1

- That includes recursion through parameters, variables and objects of functions, which the call graph can't follow. It follows plain calls, `this.`, `super`, `new`, and names imported by relative path or `require`, across modules. A callback's calls count as the calls of the function it is written in, so `.forEach(() => walk(child))` inside `walk` is recursion.
- A recursive type is fine: the garbage collector frees it without recursing. Walking it recursively is not: walk it with an explicit stack.
- `JSON.parse` and `JSON.stringify` recurse into nested input: bound the depth of what they see, or parse untrusted input with a parser that does.

```ts
const stack: Node[] = [root];
for (let step = 0; step < NODE_COUNT_MAX; step += 1) {
	const node = stack.pop();
	if (node === undefined) break;
	// ... visit node; push children after asserting stack.length < DEPTH_MAX ...
}
```

### R2

- The endless forms are `while (true)`, `for (;;)` and `do { } while (true)`. Every other loop needs a bound: a constant, or one asserted before the loop.
- **Timers end:** every `setInterval` has its `clearInterval`, owned by the same object (R24).
- **Iterators and streams can be endless:** a generator with an endless loop inside, a `for await` over a socket. Take at most a limit from each, and give each stream a `highWaterMark`.
- **Concurrency has a size:** no `Promise.all` over an array whose length comes from input. Run at most a fixed number of tasks at once, from a fixed pool.

```ts
let cursor: number | null = start;
// A list of n nodes takes at most n hops, plus one pass to see the end.
for (let hop = 0; hop <= nodes.length; hop += 1) {
	if (cursor === null) return null;
	const node = nodes[cursor];
	assert(node !== undefined);
	if (node.value === target) return cursor;
	cursor = node.next;
}
throw new Error("more hops than nodes: the list has a cycle");
```

### R3

<!-- replace -->

**In TypeScript this rule is about bounded memory.** JavaScript allocates on almost every line (a closure, a string, an object literal), so "never allocate" can't be met. What can be met: memory stops growing once setup is done.

- **Create each collection in setup, with its bound,** and never let it grow past it (R2). Check the length before each `push` and return an error at the limit. Prefer typed arrays (`Uint8Array`, `Float64Array`), which can't grow.
- **Setup code** is constructors and functions whose names start with {{setup_prefixes}}. **The name is a promise:** `setupAndRun` grows while running. Split setup from the run.
- **At run time,** `tests/no_alloc.test.ts` runs each hot path after setup, under `--expose-gc`, and fails if the heap it holds grows. Add each new hot path to it.
- Reuse buffers instead of building new ones in a loop: `subarray` a preallocated `Uint8Array`, and `join` an array of parts once, not `+=` on a string.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4

- Count from the function's first line to its closing brace. An arrow function or method counts the same as a `function`.
- Simpler return types, in order: `void`, `boolean`, `number`, `number | null`, a result that can throw.

### R5

- The assertion is `assert` from `node:assert`, or the project's own function declared `asserts condition` that throws. **`console.assert` only logs:** it is not an assertion.
- Implications are one-line ifs: `if (isLeader) assert(term > 0);`.
- Assert relationships between constants when the module loads, next to the constants:

```ts
const NODE_COUNT_MAX = 1 << 16;
const EVENT_SIZE = 5;
assert(EVENT_SIZE === 4 + 1); // The wire format is a u32 then a u8.
```

- **Prefer types that make the assertion unnecessary:** a union of string literals instead of a `string`, a class whose constructor validates and whose fields are `readonly`.

### R6

- **`const`, never `var`.** `let` only inside a function, for a value that really changes.
- Mutable global state is a module-level `let`, and a module-level array, object, `Map` or `Set` that anything changes. Module-level constants are `UPPER_CASE`, `as const` or `readonly`, and frozen when exported.
- Don't reuse a name for an unrelated value. Shadowing a name from an outer scope counts.
- Export only what another module uses.

### R7

- **No empty `catch`,** and no `.catch(() => {})`: both drop the error.
- **Every promise is awaited, returned, or handed to a function that handles its rejection.** A promise nobody awaits loses its error, and an unhandled rejection kills Node.
- **Throw `Error` objects,** never strings or plain objects. Each module defines its errors as subclasses of one base error, and a public function says in its doc comment which it throws. Wrap a caught error in yours with `{ cause }`.
- A `catch (error)` gets an `unknown`: narrow it with `instanceof` and rethrow what you don't handle.
- **Don't leave `this` half-updated:** do the work that can throw first, then change state (S18).
- Never catch an assertion's error to keep going: the state that failed the check is still there.

### R8

- No `eval`, `new Function`, `with`, or `setTimeout` with a string.
- **No `Proxy`,** no `Reflect` writes, no `Object.defineProperty` outside a constructor, and no changes to a prototype: `__proto__`, `Object.setPrototypeOf`, or assigning to `X.prototype`.
- No `import()` with a computed path, and no `require` with one.
- No computed property writes on ordinary objects (`object[key] = value` with a computed `key`): use a `Map`.
- **No monkeypatching:** never assign to another module's exports or a built-in. Tests use dependency injection, or the test runner's mocks, restored after each test.
- Decorators are fine when a framework requires them. A decorator you write is a function that returns a function: keep it to one level.

### R9

<!-- replace -->

**In TypeScript this rule is about dispatch the reader can follow.** There are no raw pointers, but indirection hides the same way: behind a value whose type says nothing, or a cast that lies.

- **No `any`,** explicit or implicit. `unknown` with a check, an interface, or a union says what the code accepts.
- **No casts that lie:** no `as unknown as T`, and no non-null `!`. Narrow with a check instead. `as const` is fine.
- **No dispatch tables of functions** (an object or `Map` from key to function). Dispatch with a `switch` over a discriminated union, which tsc checks is exhaustive through `never`:

```ts
type Operation = { kind: "add" } | { kind: "subtract" };

function apply(operation: Operation, a: number, b: number): number {
	switch (operation.kind) {
		case "add":
			return a + b;
		case "subtract":
			return a - b;
		default: {
			const unhandled: never = operation;
			throw new Error(`unhandled operation: ${JSON.stringify(unhandled)}`);
		}
	}
}
```

- Passing a function to `map`, `sort`, an event's `addEventListener` or a callback parameter is fine: the call is in plain sight.
- **Link objects by index into an array,** not by references that form cycles. Indices are bounds-checked (R22), serializable, and don't keep objects alive.

### R10

<!-- replace -->

- `{{check}}` runs `tsc --noEmit` with `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, `noImplicitOverride` and `noFallthroughCasesInSwitch`. It also runs `oxlint --type-aware`, `oxfmt --check`, and the project's `test` script. Each MUST be clean.
- The tests run with deprecations thrown as errors (`--throw-deprecation`), and an unhandled rejection fails them.
- Every exported function is called by a test. Each test says at the top, in its description or a comment, what it checks and how.

Each behavior change gets the tests that apply:

- **Limits:** empty, one, exactly full, one past full, and the longest legal input.
- **Invalid input:** each error the code can throw.
- **Bounded memory:** each hot path in `tests/no_alloc.test.ts` (R3).
- **Model:** random operations on a data structure, from a printed, replayable seed (`TEST_SEED`), compared with a simple model. `Math.random` can't be seeded: use a small seeded generator.
- **Fuzz:** every parser or decoder of outside input gets a test named `fuzz <name>` that feeds it seeded random input as many times as `FUZZ_RUNS` says (a few by default). Mix random bytes with mutations of valid input. Fuzzing never replaces the limit tests. `guardian fuzz` runs the `test` script with `FUZZ_RUNS` set, narrowed to the `fuzz` tests under node:test, Vitest and Jest.
- **Failure paths:** inject each failure and check what happens next: a writer that throws after N bytes, a missing or read-only directory, a truncated file, a rejected promise. Setting a state field by hand tests the field, not the path.
- **Durability:** after a crash, every acknowledged write survived.
- **Data and structure:** writing a collection out writes every item, and a reload has every item.

### R11

- oxfmt wraps code at 100 columns, but not strings, template literals or comments. Split a long string with `+` across lines.

### R13

- A `switch` over a union handles every member, and its `default` assigns to `never` (R9).
- Compare with `===` and `!==`. Don't lean on truthiness for a value that can be `0` or `""`: write `value !== undefined`.

### R14

- Where mixing them up would be costly, make them branded types: `type EventIndex = number & { readonly brand: "EventIndex" }`.
- `/` gives a fraction. Use `Math.floor`, `Math.ceil` or `Math.trunc` on the result, and say which rounding you mean.

### R15

- Options go in an object with named fields, so the call site names them: `openStore(path, { mode: "read-only" })`.
- **A union of string literals, not a `boolean` parameter.** Where a `boolean` stays, it is a named field of an options object.

### R16

<!-- replace -->

**In TypeScript this rule is about types.** `number` is a 64-bit float, so what the rule asks for is that every value's type is written down and checked, and that integers are checked where they matter.

- **Every exported function has explicit parameter and return types,** and `tsc` with guardian's strict flags is clean. No `any` (R9).
- **Integers are asserted:** where a value must be an integer in a range, for an index or a wire format, assert it where it is built (`assert(Number.isInteger(index) && index >= 0)`, split per R12). Use `bigint` past 2⁵³, and typed arrays for sized data.
- **Check outside data where it enters:** `JSON.parse` returns `any`. Treat it as `unknown`, and parse it with a function that returns a typed value or throws the module's own error.
- **Every `as` cast** other than `as const` needs an R16 exception saying why the cast is valid.

### R17

- `camelCase` functions and variables; `PascalCase` types, classes and interfaces; `UPPER_CASE` constants. A module runs: imports, constants, types, functions, then the entry point.

### R19

<!-- replace -->

- **Don't copy large values by accident.** Spread (`[...items]`, `{ ...state }`), `slice`, `Array.from` and `structuredClone` copy. Use `subarray` on typed arrays, and pass indices rather than sub-arrays.
- Build a large structure once, where it will live, and pass it by reference (every object is).

### R20

- A dependency is any package in `package.json`, `devDependencies` included.
- No `debugger` statements, and no `console.log` debugging left in.

### R22

<!-- replace -->

- An array carries its length, but **reading past it gives `undefined`, not an error.** `noUncheckedIndexedAccess` makes every index read possibly `undefined`: check it, don't cast it away. Check the length before you parse a record, so a short input throws your error. A `DataView` read past the end throws a `RangeError`.

### R24

<!-- replace -->

- **Each resource has one owner,** which releases it: file handles, sockets, child processes, timers, event listeners, `AbortController`s and workers. Release it with `using` (or `await using`) and `[Symbol.dispose]`, or in a `finally`.
- A class that owns a resource implements `[Symbol.dispose]` (or `[Symbol.asyncDispose]`), and its owner declares it with `using`.
- Never rely on garbage collection or a `FinalizationRegistry` to release anything.
- A borrowed object isn't stored past the call unless the function's doc comment says how long it is kept.

### R25

- **Every `await` is a point where other code runs.** State another task can change across an `await` is owned by one task, or guarded by one lock (a promise chain that serializes the writes), and the code says which.
- Workers share nothing by default: pass messages through a bounded queue. Memory shared through a `SharedArrayBuffer` is read and written only with `Atomics`.

## Tools

| Command                                 | What it does                                                                                       |
| --------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules guardian checks from syntax. `--advice` adds suggestions; `--changed` only changed lines |
| `guardian check`                        | Tests, `tsc`, oxlint, oxfmt, changed lines, call graph, mutants, fuzz                              |
| `guardian callgraph`                    | Recursion across modules, from the source                                                          |
| `guardian mutate [--changed] [file...]` | Mutation testing, in parallel copies of the project                                                |
| `guardian fuzz [--runs n]`              | The fuzz tests                                                                                     |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                                    |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                                  |
| `{{unit}}`                              | The project's tests: the fast loop while you work                                                  |

`guardian check` runs the project's `test` script through its package manager, with deprecations thrown. It runs `oxfmt --check` (tabs, 100 columns, a tab counting as 4), `oxlint --type-aware` and `tsc --noEmit` with `--strict`, `--noUncheckedIndexedAccess` and `--exactOptionalPropertyTypes`, on top of the project's `tsconfig.json`. The tools come from the project's `node_modules/.bin`, then `PATH`; a missing tool fails the check. oxlint's rules come from guardian, written to `.guardian/oxlintrc.json`; a project's own `.oxlintrc.json` can't loosen them. In JavaScript, the rules about `any` are off: tsc's `checkJs` checks JSDoc types.

The edit hook doesn't run `tsc` or oxlint's type-aware rules, which take seconds; `guardian check` does. Run `tsc --noEmit` yourself as you go. `guardian check` writes `.guardian/check-report.txt`; it mutation-tests only the functions you changed, so run it when the work is done.

## TypeScript notes

- **guardian's per-file checks read syntax only.** They can't see types; `tsc` and oxlint `--type-aware` can.
- **TypeScript and JavaScript** (`.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.jsx`, `.mjs`, `.cjs`) follow the same rules. Declaration files (`.d.ts`) only declare.
- **Test code** is code under `test/`, `tests/` or `__tests__/`, or in a file named `*.test.*` or `*.spec.*`. Test code may allocate, may use `any` in test doubles, and doesn't count toward assertion density.
- **The entry point** is one call to a `main()` function; `main` may allocate and print.
- **Type checking is part of the build:** code `tsc` rejects doesn't pass `{{check}}`, even where Node would run it with the types stripped.
