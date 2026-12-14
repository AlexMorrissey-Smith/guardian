# AGENTS.md: TypeScript engineering rules (guardian)

This project follows guardian's rules: Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) for safety-critical code, plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to TypeScript. They apply to **every line of TypeScript you write or change**.

- **Rules** (R) are requirements. **Suggestions** (S) are advice: near-misses, and patterns that often lead to a broken rule.
- Never break a rule silently: meet it, or take an [exception](#3-exceptions).
- **Priorities: safety, then performance, then developer experience.** When unsure, choose the simpler code.
- MUST, MUST NOT, SHOULD and MAY are as in RFC 2119.

`guardian` checks what it can see mechanically, and each finding says what to do instead. A rule checked by "Review" binds as hard as the rest: you are the reviewer.

## 1. Quick reference

| ID  | Rule                                                             | Checked by                                                                 |
| --- | ---------------------------------------------------------------- | -------------------------------------------------------------------------- |
| R1  | No recursion; simple control flow                                | `lint` within a file; `callgraph` across modules, from the source          |
| R2  | Every loop, queue and buffer has a fixed upper bound             | `lint`: `while (true)`, `for (;;)`, `setInterval` never cleared            |
| R3  | No allocation after initialization; no large stack frames        | `tests/no_alloc.test.ts` (the heap after garbage collection); review       |
| R4  | Functions are 60 lines or fewer                                  | `lint`                                                                     |
| R5  | Every function checks its inputs or result; no filler assertions | `lint`: density per file, assertions that can't fail                       |
| R6  | Smallest possible scope; no mutable globals                      | `lint`: `var`, module-level `let`, exported mutable objects                |
| R7  | Handle every error; validate every parameter                     | `lint`: empty `catch`, non-`Error` throws; oxlint: promises nobody awaits  |
| R8  | No metaprogramming beyond the simple                             | `lint`: `eval`, `new Function`, `with`, `Proxy`, prototype changes         |
| R9  | One level of pointers; no function pointers; casts justified     | `lint`: `any`, `as unknown as`, non-null `!`, dispatch tables of functions |
| R10 | Tests pass in debug and safe builds; every check is clean        | `guardian check`: tests, `tsc` strict, oxlint `--type-aware`, oxfmt        |
| R11 | Lines are 100 columns or fewer                                   | oxfmt; `lint` for what it can't wrap                                       |
| R12 | Split compound assertions                                        | `lint`                                                                     |
| R13 | Simple, positive conditions                                      | Review; oxlint: exhaustive `switch`                                        |
| R14 | Index, count and size are different quantities                   | Review                                                                     |
| R15 | Explicit options at call sites                                   | Review; `lint`: `boolean` parameters                                       |
| R16 | Explicitly sized integers for data; checked conversions          | `tsc` strict; `lint`: exported functions without types, `as` casts         |
| R17 | Names carry meaning; units and qualifiers go last                | Review                                                                     |
| R18 | Comments explain why                                             | Review                                                                     |
| R19 | Large values are built in place and never copied                 | Review                                                                     |
| R20 | No new dependencies, no new TODOs                                | `lint`: `TODO`, `FIXME`, `XXX`, `debugger`                                 |
| R22 | Every buffer travels with its size                               | `tsc`: `noUncheckedIndexedAccess`                                          |
| R24 | Ownership and lifetime are explicit                              | Review                                                                     |
| R25 | Shared state is atomic or locked                                 | Review                                                                     |

## 2. Workflow

### Before writing code

- Run `node --version` and the project's `tsc --version`. Use the features of those versions and no later one. Before you use an API you haven't confirmed, check its type in `node_modules/@types/node` or `node_modules/typescript/lib`.
- Run the project's tools through its package manager, which its lockfile names: `npm exec`, `pnpm exec` or `bunx`. Never install a tool globally.
- **Write TypeScript.** JavaScript files follow the same rules, with types in JSDoc that `tsc` checks (`// @ts-check`, or `checkJs`).

- Read the code around your change: its limits (`*_max`), error types, assertions and owners. Follow them.
- **Decide limits and owners first.** Every loop, queue and buffer gets a named maximum, and every resource an owner, before you write it.

### While writing code

- Write the assertions with the code: what must be true on entry, and what is true on exit.
- Add a test with each behavior change, including one with invalid input.
- Apply the rules to code you add or change. **Don't refactor untouched code** to comply: fix a break in a function you're changing if the fix is small, otherwise list it in your summary.
- **Read guardian's output after every edit.** A rule finding comes back as an error: fix it before you move on. A suggestion comes back as a note. If nothing reports after your edits, no hook is running: run `guardian lint --changed` yourself.

### Before you say you're done

- Run `guardian check`. It MUST pass. If you can't run it, say so; never claim it passed.
- Cover each surviving mutant in its report with a test or an assertion, or name it as equivalent (S15).
- Act on the suggestions `guardian lint --advice` shows in code you changed, where the fix is cheap.
- Go through the [checklist](#10-before-you-finish) and write the [summary](#summary-format).

### Never weaken a check

MUST NOT delete an assertion, raise a limit, add an exception to get past a finding, raise a baseline count, skip a git hook (`--no-verify`), or change guardian's or the project's check configuration. **If a check seems wrong, stop and ask.** If no one will answer, write the code the check wants; if you can't, record the conflict and your choice in your summary.

- The project's check configuration is `tsconfig.json`, `.oxlintrc.json`, `.oxfmtrc.json`, `package.json`'s `scripts`, and `.githooks/`. Don't edit them.
- `guardian check` passes its own strict flags to `tsc` and picks oxlint's rules itself, so loosening `tsconfig.json` changes nothing it checks.

## 3. Exceptions

```
// R2 exception: the event loop runs until the process receives SIGTERM.
```

- **Format:** `// <ID> exception: <reason>`, on the line or in the comment block directly above it; above the function for R3 and R4. The reason says why the code is still safe. "Needed for this to work" is not a reason.
- **File-wide:** a `//` comment at the top, only when the whole file is the exception: `// R8 exception: this module is the serializer.`
- **A proof is not an exception.** Code that assumes something can't happen (an `unreachable`, a discarded error) carries a comment of at least 4 words saying what was checked, and where.
- MUST NOT add exceptions to code you weren't asked to touch, or before trying to meet the rule. MUST list every new one in your summary.
- A suggestion you judge wrong for this code needs no exception: leave it, and list it under "Suggestions left".

**Baseline.** In an older codebase, `guardian-baseline.txt` records each file's existing violations, and a file fails only when a count rises. It never covers lines you changed. MUST NOT add to it or raise it; when your fixes lower a count, run `guardian baseline` and say so.

**Found by oxlint or tsc:** a directive naming the rule, with the guardian rule in the same comment.

```ts
// oxlint-disable-next-line typescript/no-explicit-any -- R9 exception: the JSON parser's output, checked below.
// @ts-expect-error R16 exception: the DOM types lag the spec; `fetchLater` exists in Chrome 135.
```

- `@ts-expect-error` fails when the error it waives goes away, so stale exceptions get removed. **`@ts-ignore` and `@ts-nocheck` are themselves reported (R10),** as is an `oxlint-disable` (or `eslint-disable`) that names no rule or no guardian rule.
- A file-wide exception is a `//` comment before the module's first statement.

## 4. The Power of Ten rules

### R1: No recursion; simple control flow

**Why:** recursion makes stack depth unbounded, and tools can't prove it ends.

- No recursion, direct or indirect. Use a loop over an explicit stack of fixed size.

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

### R2: Every loop, queue and buffer has a fixed upper bound

**Why:** a bound turns a hang into a crash that names the bug.

- A loop over a collection or a closed range is bounded. Any other loop's bound is a constant, or asserted before the loop, and running out of it is a bug.
- **Count passes, not items:** pulling from an iterator takes one more pass than there are items, to see the end.
- An endless loop is allowed only for a top-level event or server loop, with an R2 exception.
- **Limit everything:** queues, buffers, retries, connections, message sizes, path lengths. At the limit return an error; never grow.
- Queue outside events up to a limit and process them in batches, at your own pace.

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

### R3: No allocation after initialization; no large stack frames

**In TypeScript this rule is about bounded memory.** JavaScript allocates on almost every line (a closure, a string, an object literal), so "never allocate" can't be met. What can be met: memory stops growing once setup is done.

- **Create each collection in setup, with its bound,** and never let it grow past it (R2). Check the length before each `push` and return an error at the limit. Prefer typed arrays (`Uint8Array`, `Float64Array`), which can't grow.
- **Setup code** is constructors and functions whose names start with `constructor`, `new`, `init`, `create`, `setup`, `build` or `test`. **The name is a promise:** `setupAndRun` grows while running. Split setup from the run.
- **At run time,** `tests/no_alloc.test.ts` runs each hot path after setup, under `--expose-gc`, and fails if the heap it holds grows. Add each new hot path to it.
- Reuse buffers instead of building new ones in a loop: `subarray` a preallocated `Uint8Array`, and `join` an array of parts once, not `+=` on a string.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be checked as a unit.

- Count every line from the signature to the closing brace.
- To split, **keep control flow and state changes in the parent**; move straight-line work into helpers that compute and return. Leaf functions are pure.
- Prefer simpler return types: each step from "returns nothing" to "returns a value that can fail" adds cases every caller must handle.

- Count from the function's first line to its closing brace. An arrow function or method counts the same as a `function`.
- Simpler return types, in order: `void`, `boolean`, `number`, `number | null`, a result that can throw.

### R5: Every function checks its inputs or result; no filler assertions

**Why:** an assertion turns a hidden bug into a crash where things first went wrong.

- **Each function over 5 lines asserts something that could be false** about its arguments, result or state. Each file averages 2 or more per non-test function.
- **No filler:** an assertion that can't fail (an unsigned value `>= 0`, a value assigned on the line above) breaks the rule. A function whose only possible assertions are filler should merge into its caller.
- Assert what must be true and what must never happen. Check important properties twice: before writing a record and after reading it back.
- Write implications as one-line ifs: `if (is_leader) assert(term > 0);`. Assert relationships between constants at compile time.
- No side effects in assertions.
- **Assertions catch programmer errors; errors handle bad input.** Never assert on data from files, the network, users, the environment or foreign code.
- Tests are exempt: they check with expectations.

- The assertion is `assert` from `node:assert`, or the project's own function declared `asserts condition` that throws. **`console.assert` only logs:** it is not an assertion.
- Implications are one-line ifs: `if (isLeader) assert(term > 0);`.
- Assert relationships between constants when the module loads, next to the constants:

```ts
const NODE_COUNT_MAX = 1 << 16;
const EVENT_SIZE = 5;
assert(EVENT_SIZE === 4 + 1); // The wire format is a u32 then a u8.
```

- **Prefer types that make the assertion unnecessary:** a union of string literals instead of a `string`, a class whose constructor validates and whose fields are `readonly`.

### R6: Smallest possible scope; no mutable globals

**Why:** the fewer variables in scope, the fewer things can be wrong at any line.

- Prefer constants. Declare each variable just before its first use, in the narrowest block.
- No mutable global state without an R6 exception. Pass state in.
- Store a value once; don't keep copies or aliases that can drift. Check a value right before you use it.
- Reused buffers leak old data: zero what you send, or track exactly what is valid.

- **`const`, never `var`.** `let` only inside a function, for a value that really changes.
- Mutable global state is a module-level `let`, and a module-level array, object, `Map` or `Set` that anything changes. Module-level constants are `UPPER_CASE`, `as const` or `readonly`, and frozen when exported.
- Don't reuse a name for an unrelated value. Shadowing a name from an outer scope counts.
- Export only what another module uses.

### R7: Handle every error; validate every parameter

**Why:** most catastrophic production failures come from mishandled non-fatal errors.

- Never discard an error silently. A discard needs a comment saying why it doesn't matter.
- Public functions declare their exact errors, and no errors they can't produce (S17).
- Handle each error where there's context to handle it. When matching on errors or enums, name every case (S16).
- **A failed operation leaves nothing behind:** undo each earlier step (S18), and test it.
- Check parameters: assertions for programmer errors, returned errors for bad input.

- **No empty `catch`,** and no `.catch(() => {})`: both drop the error.
- **Every promise is awaited, returned, or handed to a function that handles its rejection.** A promise nobody awaits loses its error, and an unhandled rejection kills Node.
- **Throw `Error` objects,** never strings or plain objects. Each module defines its errors as subclasses of one base error, and a public function says in its doc comment which it throws. Wrap a caught error in yours with `{ cause }`.
- A `catch (error)` gets an `unknown`: narrow it with `instanceof` and rethrow what you don't handle.
- **Don't leave `this` half-updated:** do the work that can throw first, then change state (S18).
- Never catch an assertion's error to keep going: the state that failed the check is still there.

### R8: No metaprogramming beyond the simple

**Why:** generated code is hard to read and check; this is Power of Ten's preprocessor rule.

- No reflection or code generation outside a module that exists for it, marked with a file-wide R8 exception.
- Prefer concrete types. A simple generic container is fine; computation in the type system is not.
- No build options or feature flags unless asked: each doubles the configurations to test.

- No `eval`, `new Function`, `with`, or `setTimeout` with a string.
- **No `Proxy`,** no `Reflect` writes, no `Object.defineProperty` outside a constructor, and no changes to a prototype: `__proto__`, `Object.setPrototypeOf`, or assigning to `X.prototype`.
- No `import()` with a computed path, and no `require` with one.
- No computed property writes on ordinary objects (`object[key] = value` with a computed `key`): use a `Map`.
- **No monkeypatching:** never assign to another module's exports or a built-in. Tests use dependency injection, or the test runner's mocks, restored after each test.
- Decorators are fine when a framework requires them. A decorator you write is a function that returns a function: keep it to one level.

### R9: One level of pointers; no function pointers; casts justified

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

### R10: Tests pass in debug and safe builds; every check is clean

- `guardian check` runs `tsc --noEmit` with `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, `noImplicitOverride` and `noFallthroughCasesInSwitch`. It also runs `oxlint --type-aware`, `oxfmt --check`, and the project's `test` script. Each MUST be clean.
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

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- No exceptions. Let the formatter wrap a trailing-comma list, or name a long expression.

- oxfmt wraps code at 100 columns, but not strings, template literals or comments. Split a long string with `+` across lines.

### R12: Split compound assertions

- When a split assertion fails, it says which condition broke.

### R13: Simple, positive conditions

- `if (index < count)`, not `if (!(index >= count))`: negations hide off-by-one errors.
- Nest a compound condition when its parts mean different things. Decide on purpose whether each `if` needs an `else`; if the other case can't happen, assert that.

- A `switch` over a union handles every member, and its `default` assigns to `never` (R9).
- Compare with `===` and `!==`. Don't lean on truthiness for a value that can be `0` or `""`: write `value !== undefined`.

### R14: Index, count and size are different quantities

- An **index** starts at 0, a **count** at 1, a **size** is count × unit size. Convert explicitly (`count = index + 1`) and name each for what it is: `event_index`, `event_count`, `event_size`.
- When a division's rounding matters, say which: exact, floor or ceiling.

- Where mixing them up would be costly, make them branded types: `type EventIndex = number & { readonly brand: "EventIndex" }`.
- `/` gives a fraction. Use `Math.floor`, `Math.ceil` or `Math.trunc` on the result, and say which rounding you mean.

### R15: Explicit options at call sites

- Pass options explicitly; library defaults change. When two arguments of one type could be swapped, take an options struct.

- Options go in an object with named fields, so the call site names them: `openStore(path, { mode: "read-only" })`.
- **A union of string literals, not a `boolean` parameter.** Where a `boolean` stays, it is a named field of an options object.

### R16: Explicitly sized integers for data; checked conversions

**In TypeScript this rule is about types.** `number` is a 64-bit float, so what the rule asks for is that every value's type is written down and checked, and that integers are checked where they matter.

- **Every exported function has explicit parameter and return types,** and `tsc` with guardian's strict flags is clean. No `any` (R9).
- **Integers are asserted:** where a value must be an integer in a range, for an index or a wire format, assert it where it is built (`assert(Number.isInteger(index) && index >= 0)`, split per R12). Use `bigint` past 2⁵³, and typed arrays for sized data.
- **Check outside data where it enters:** `JSON.parse` returns `any`. Treat it as `unknown`, and parse it with a function that returns a typed value or throws the module's own error.
- **Every `as` cast** other than `as const` needs an R16 exception saying why the cast is valid.

### R17: Names carry meaning; units and qualifiers go last

- **No abbreviations:** `index`, `count`, `source`, `target`. Short numeric loop counters are fine.
- **Units and qualifiers last:** `latency_ms_max`, `node_count_max`.
- Nouns over adjectives. Helpers take their caller's name as prefix (`readSector`, `readSectorCallback`). Callbacks go last. Files open with what matters most.

- `camelCase` functions and variables; `PascalCase` types, classes and interfaces; `UPPER_CASE` constants. A module runs: imports, constants, types, functions, then the entry point.

### R18: Comments explain why

- Say why the code is this way, or what reading it won't show. Don't narrate.
- Sentences, with a capital and a full stop; end-of-line comments may be phrases.
- Every limit says where its value comes from.

### R19: Large values are built in place and never copied

- **Don't copy large values by accident.** Spread (`[...items]`, `{ ...state }`), `slice`, `Array.from` and `structuredClone` copy. Use `subarray` on typed arrays, and pass indices rather than sub-arrays.
- Build a large structure once, where it will live, and pass it by reference (every object is).

### R20: No new dependencies, no new TODOs

- No new dependency without asking. No `TODO`, `FIXME`, `XXX` or stubs: finish, or stop and report what's left.
- Write project scripts in TypeScript, not shell.

- A dependency is any package in `package.json`, `devDependencies` included.
- No `debugger` statements, and no `console.log` debugging left in.

## 6. Memory, ownership and threads

### R22: Every buffer travels with its size

- An array carries its length, but **reading past it gives `undefined`, not an error.** `noUncheckedIndexedAccess` makes every index read possibly `undefined`: check it, don't cast it away. Check the length before you parse a record, so a short input throws your error. A `DataView` read past the end throws a `RangeError`.

### R24: Ownership and lifetime are explicit

- **Each resource has one owner,** which releases it: file handles, sockets, child processes, timers, event listeners, `AbortController`s and workers. Release it with `using` (or `await using`) and `[Symbol.dispose]`, or in a `finally`.
- A class that owns a resource implements `[Symbol.dispose]` (or `[Symbol.asyncDispose]`), and its owner declares it with `using`.
- Never rely on garbage collection or a `FinalizationRegistry` to release anything.
- A borrowed object isn't stored past the call unless the function's doc comment says how long it is kept.

### R25: Shared state is atomic or locked

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded queue.
- Shared data is atomic, or guarded by exactly one lock, and the code says which lock guards what.
- Atomics name their memory ordering.
- Code that runs on several threads has a test that runs it on several.

- **Every `await` is a point where other code runs.** State another task can change across an `await` is owned by one task, or guarded by one lock (a promise chain that serializes the writes), and the code says which.
- Workers share nothing by default: pass messages through a bounded queue. Memory shared through a `SharedArrayBuffer` is read and written only with `Atomics`.

## 7. Suggestions

| ID  | Protects | Fires on                                                      | Found by                                               |
| --- | -------- | ------------------------------------------------------------- | ------------------------------------------------------ |
| S1  | R4       | A function at 80% of the length limit                         | `lint`                                                 |
| S2  | R5       | A function over 5 lines with no assertions                    | `lint`                                                 |
| S3  | R13      | A negated condition, `!(...)`                                 | `lint`                                                 |
| S4  | R13      | An `if` / `else if` chain of three or more branches           | `lint`                                                 |
| S5  | R14      | A plain `/` on integers                                       | Review                                                 |
| S7  | R15      | Two adjacent parameters of the same number or `bool` type     | `lint`                                                 |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`) | `lint`                                                 |
| S10 | R17      | A `max_` or `min_` prefix                                     | `lint`                                                 |
| S11 | R8, R9   | A parameter whose type accepts anything                       | `lint`: a parameter typed `object`, `{}` or `Function` |
| S13 | R20      | Printing outside a test                                       | `lint`: `console` outside tests                        |
| S15 | R5, R10  | A code change that no test or assertion notices               | `mutate`                                               |
| S16 | R7       | A catch-all over errors or enum values                        | `lint`: a `catch` that never rethrows                  |
| S17 | R7       | A declared error nothing produces                             | `lint`: an `Error` subclass nothing throws             |
| S18 | R7, R24  | A failure path that leaves state half-changed                 | `lint`: a `throw` after a change to `this`             |
| S23 | R7       | Indexing or slicing that can panic                            | `tsc`: `noUncheckedIndexedAccess`                      |

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".
- **S15 matters most:** a surviving mutant is behavior nothing checks. An equivalent mutant really changes nothing (a ring buffer starting at 1 instead of 0): name each one, with why.

## 8. Tools

| Command                                 | What it does                                                                                       |
| --------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules guardian checks from syntax. `--advice` adds suggestions; `--changed` only changed lines |
| `guardian check`                        | Tests, `tsc`, oxlint, oxfmt, changed lines, call graph, mutants, fuzz                              |
| `guardian callgraph`                    | Recursion across modules, from the source                                                          |
| `guardian mutate [--changed] [file...]` | Mutation testing, in parallel copies of the project                                                |
| `guardian fuzz [--runs n]`              | The fuzz tests                                                                                     |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                                    |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                                  |
| `npm test`                              | The project's tests: the fast loop while you work                                                  |

`guardian check` runs the project's `test` script through its package manager, with deprecations thrown. It runs `oxfmt --check` (tabs, 100 columns, a tab counting as 4), `oxlint --type-aware` and `tsc --noEmit` with `--strict`, `--noUncheckedIndexedAccess` and `--exactOptionalPropertyTypes`, on top of the project's `tsconfig.json`. The tools come from the project's `node_modules/.bin`, then `PATH`; a missing tool fails the check. oxlint's rules come from guardian, written to `.guardian/oxlintrc.json`; a project's own `.oxlintrc.json` can't loosen them. In JavaScript, the rules about `any` are off: tsc's `checkJs` checks JSDoc types.

The edit hook doesn't run `tsc` or oxlint's type-aware rules, which take seconds; `guardian check` does. Run `tsc --noEmit` yourself as you go. `guardian check` writes `.guardian/check-report.txt`; it mutation-tests only the functions you changed, so run it when the work is done.

## 9. TypeScript notes

- **guardian's per-file checks read syntax only.** They can't see types; `tsc` and oxlint `--type-aware` can.
- **TypeScript and JavaScript** (`.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.jsx`, `.mjs`, `.cjs`) follow the same rules. Declaration files (`.d.ts`) only declare.
- **Test code** is code under `test/`, `tests/` or `__tests__/`, or in a file named `*.test.*` or `*.spec.*`. Test code may allocate, may use `any` in test doubles, and doesn't count toward assertion density.
- **The entry point** is one call to a `main()` function; `main` may allocate and print.
- **Type checking is part of the build:** code `tsc` rejects doesn't pass `guardian check`, even where Node would run it with the types stripped.

## 10. Before you finish

For the code you changed:

- [ ] No recursion. Every loop, queue and buffer has a named limit. Only setup allocates.
- [ ] Every function is 60 lines or fewer, with real, split assertions.
- [ ] Outside input is checked with errors; every error is handled; every proof says what was checked.
- [ ] Every resource has one owner; a failure partway leaves nothing behind.
- [ ] Tests cover valid input, invalid input, each limit and each failure path.
- [ ] `guardian check` passes, run by you after your last change; every surviving mutant is covered or named.
- [ ] No new baseline counts, dependencies, TODOs or stubs; no skipped hooks.

### Summary format

```markdown
**Changed:** <what and why, one line per file or area>
**Verified:** <commands you ran and their result>
**Check report:** <result; mutation score per file; each surviving mutant and what you did; fuzz runs>
**Exceptions added:** <ID, file:line, reason>, or "none"
**Suggestions left:** <ID, file:line, why>, or "none"
**Existing rule breaks left alone:** <ID, file:line>, or "none"
**Not done / needs a decision:** <anything left>, or "none"
```
