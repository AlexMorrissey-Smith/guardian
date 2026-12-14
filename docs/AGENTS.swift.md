# AGENTS.md: Swift engineering rules (guardian)

This project follows guardian's rules: Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) for safety-critical code, plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to Swift. They apply to **every line of Swift you write or change**.

- **Rules** (R) are requirements. **Suggestions** (S) are advice: near-misses, and patterns that often lead to a broken rule.
- Never break a rule silently: meet it, or take an [exception](#3-exceptions).
- **Priorities: safety, then performance, then developer experience.** When unsure, choose the simpler code.
- MUST, MUST NOT, SHOULD and MAY are as in RFC 2119.

`guardian` checks what it can see mechanically, and each finding says what to do instead. A rule checked by "Review" binds as hard as the rest: you are the reviewer.

## 1. Quick reference

| ID  | Rule                                                             | Checked by                                                                                                   |
| --- | ---------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| R1  | No recursion; simple control flow                                | `lint` within a file; `callgraph` across files, from the source                                              |
| R2  | Every loop, queue and buffer has a fixed upper bound             | `lint`: `while true`, `repeat { } while true`, a `Timer` never invalidated                                   |
| R3  | No allocation after initialization; no large stack frames        | Core files: `Tests/…/NoAllocTests.swift` (`malloc_zone_statistics`); review. Not in UI files                 |
| R4  | Functions are 60 lines or fewer                                  | `lint`, a view's `body` included                                                                             |
| R5  | Every function checks its inputs or result; no filler assertions | `lint`: density per file, assertions that can't fail; a view's `body` is exempt                              |
| R6  | Smallest possible scope; no mutable globals                      | `lint`: global and `static var`, `@State` that isn't `private`, `.shared` in a view                          |
| R7  | Handle every error; validate every parameter                     | `lint`: `try!`, `as!`, force unwraps, an empty `catch`; `swift format lint`                                  |
| R8  | No metaprogramming beyond the simple                             | `lint`: macros, result builders and property wrappers the project defines, `@dynamicMemberLookup`, selectors |
| R9  | One level of pointers; no function pointers; casts justified     | `lint`: `AnyView`, closures stored in model types; `-strict-memory-safety`: unsafe pointers                  |
| R10 | Tests pass in debug and safe builds; every check is clean        | `guardian check`                                                                                             |
| R11 | Lines are 100 columns or fewer                                   | `swift format`; `lint` for what it can't wrap                                                                |
| R12 | Split compound assertions                                        | `lint`                                                                                                       |
| R13 | Simple, positive conditions                                      | Review; the compiler: exhaustive `switch`                                                                    |
| R14 | Index, count and size are different quantities                   | Review                                                                                                       |
| R15 | Explicit options at call sites                                   | Review; `lint`: `Bool` parameters without an argument label                                                  |
| R16 | Explicitly sized integers for data; checked conversions          | Review: sized integers in stored and sent data                                                               |
| R17 | Names carry meaning; units and qualifiers go last                | Review                                                                                                       |
| R18 | Comments explain why                                             | Review                                                                                                       |
| R19 | Large values are built in place and never copied                 | Review                                                                                                       |
| R20 | No new dependencies, no new TODOs                                | `lint`: `TODO`, `FIXME`, `XXX`; `fatalError("TODO")`                                                         |
| R21 | No undefined behavior                                            | `-strict-memory-safety`: unsafe code outside an `unsafe` expression                                          |
| R22 | Every buffer travels with its size                               | The language: arrays and `Span` carry their count                                                            |
| R24 | Ownership and lifetime are explicit                              | The compiler's ownership checking; `lint`: `onAppear` starting a `Task`; review for `[weak self]`            |
| R25 | Shared state is atomic or locked                                 | Swift 6 language mode: `Sendable` and actor isolation                                                        |
| R26 | Describing a view changes nothing                                | `lint`: assignments, `Task {}` and printing in a view's `body`                                               |

## 2. Workflow

### Before writing code

- Run `swift --version`. Use the features of that version and of the platforms `Package.swift` declares, and no later one. Before you use an API you haven't confirmed, check its declaration in the SDK (`swift package dump-symbol-graph`, or the interface Xcode shows).
- **Know which layer the file is in** (see the [SwiftUI notes](#9-swift-notes)). A file that imports SwiftUI, AppKit, UIKit or WatchKit is UI code, where a few rules relax. Every other file is core, under every rule. Put logic in core.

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

- The project's check configuration is `Package.swift`'s `swiftSettings`, `.swift-format`, and `.githooks/`. Don't edit them.
- `guardian check` builds in the Swift 6 language mode with its own strict flags, so a looser `swiftLanguageMode` or `unsafeFlags` in `Package.swift` changes nothing it checks.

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

**Found by swift format:** an ignore comment naming the rule, with the guardian rule in the same comment.

```swift
// swift-format-ignore: NeverForceUnwrap -- R7 exception: the bundle always holds this resource; a test loads it.
```

- A `swift-format-ignore` that names no rule, or no guardian rule, is itself reported (R10). So is `-Ounchecked`, which removes preconditions.
- The compiler has no per-line way to silence a warning, and none is needed: fix it.
- A file-wide exception is a `//` comment before the first declaration.

## 4. The Power of Ten rules

### R1: No recursion; simple control flow

**Why:** recursion makes stack depth unbounded, and tools can't prove it ends.

- No recursion, direct or indirect. Use a loop over an explicit stack of fixed size.

- That includes recursion through closures and protocol methods, which the call graph can't always follow. It follows plain calls, `self.`, initializers and extensions across files. A closure's calls count as the calls of the function it is written in, unless the closure runs later: one that captures (`[weak self] in`), or one given to `Task` or a dispatch queue. A call back from there is a callback, not recursion.
- An `indirect enum` is fine: Swift frees it without your code recursing. Walking it recursively is not: walk it with an explicit stack.

```swift
var stack: [Node] = [root]
stack.reserveCapacity(depthMax)
for _ in 0..<nodeCountMax {
	guard let node = stack.popLast() else { break }
	// ... visit node; push children after asserting stack.count < depthMax ...
}
```

### R2: Every loop, queue and buffer has a fixed upper bound

**Why:** a bound turns a hang into a crash that names the bug.

- A loop over a collection or a closed range is bounded. Any other loop's bound is a constant, or asserted before the loop, and running out of it is a bug.
- **Count passes, not items:** pulling from an iterator takes one more pass than there are items, to see the end.
- An endless loop is allowed only for a top-level event or server loop, with an R2 exception.
- **Limit everything:** queues, buffers, retries, connections, message sizes, path lengths. At the limit return an error; never grow.
- Queue outside events up to a limit and process them in batches, at your own pace.

- The endless forms are `while true` and `repeat { } while true`. Every other loop needs a bound: a constant, or one asserted before the loop.
- **Timers and streams end:** every `Timer` is invalidated by its owner (R24), and every `AsyncStream` has a bounded buffer (`bufferingPolicy: .bufferingNewest(n)`) and a consumer that is cancelled with its owner.
- **Concurrency has a size:** no task group that adds one task per input element. Add at most a fixed number at once.

### R3: No allocation after initialization; no large stack frames

**In Swift this rule holds in core code, and is about bounded memory.** Arrays, strings and closures allocate, and SwiftUI rebuilds view values on every update, so "never allocate" can't be met in a view. What can be met in core: memory stops growing once setup is done.

- **Create each collection in setup with its bound,** `reserveCapacity(max)` included, and never let it grow past it (R2). Check the count before each `append` and throw at the limit.
- **Setup code** is initializers and functions whose names start with `init`, `deinit`, `setUp`, `make`, `build` or `test`. **The name is a promise:** `setupAndRun` grows while running. Split setup from the run.
- **At run time,** a test runs each hot path after setup and fails if the heap grows, measured with `malloc_zone_statistics`. Add each new hot path to it.
- **UI files are exempt.** Keep hot paths out of them (S25).
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be checked as a unit.

- Count every line from the signature to the closing brace.
- To split, **keep control flow and state changes in the parent**; move straight-line work into helpers that compute and return. Leaf functions are pure.
- Prefer simpler return types: each step from "returns nothing" to "returns a value that can fail" adds cases every caller must handle.

- A view's `body` counts like any function. **Split a long `body` into subviews:** SwiftUI redraws a small view without rebuilding its siblings, so the rule and the framework agree.
- A computed property with a getter counts as a function.

### R5: Every function checks its inputs or result; no filler assertions

**Why:** an assertion turns a hidden bug into a crash where things first went wrong.

- **Each function over 5 lines asserts something that could be false** about its arguments, result or state. Each file averages 2 or more per non-test function.
- **No filler:** an assertion that can't fail (an unsigned value `>= 0`, a value assigned on the line above) breaks the rule. A function whose only possible assertions are filler should merge into its caller.
- Assert what must be true and what must never happen. Check important properties twice: before writing a record and after reading it back.
- Write implications as one-line ifs: `if (is_leader) assert(term > 0);`. Assert relationships between constants at compile time.
- No side effects in assertions.
- **Assertions catch programmer errors; errors handle bad input.** Never assert on data from files, the network, users, the environment or foreign code.
- Tests are exempt: they check with expectations.

- The assertions are `precondition` and `preconditionFailure`, which stay in release builds, and `assert` and `assertionFailure`, which don't. Prefer `precondition` for what must hold in production.
- `guard condition else { preconditionFailure("...") }` counts as one assertion.
- Implications are one-line ifs: `if isLeader { precondition(term > 0) }`.
- **In UI files, a view's `body` and a `ViewModifier`'s `body(content:)` need no assertions:** they describe, and assert nothing useful. Every other function in the file still does.
- **Prefer types that make the assertion unnecessary:** an enum instead of a `String`, a struct whose initializer validates and whose properties are `let`.

### R6: Smallest possible scope; no mutable globals

**Why:** the fewer variables in scope, the fewer things can be wrong at any line.

- Prefer constants. Declare each variable just before its first use, in the narrowest block.
- No mutable global state without an R6 exception. Pass state in.
- Store a value once; don't keep copies or aliases that can drift. Check a value right before you use it.
- Reused buffers leak old data: zero what you send, or track exactly what is valid.

- **`let`, unless the value really changes.** No global `var` and no `static var` without an R6 exception.
- **`@State` and `@StateObject` are `private`:** the view that declares them owns them. Pass a `Binding` to a child that changes them.
- **A view gets services from `@Environment`,** not from a `.shared` singleton: the environment says what a view depends on, and previews and tests can replace it.
- Mark everything `private` or `fileprivate` that no other file uses.

### R7: Handle every error; validate every parameter

**Why:** most catastrophic production failures come from mishandled non-fatal errors.

- Never discard an error silently. A discard needs a comment saying why it doesn't matter.
- Public functions declare their exact errors, and no errors they can't produce (S17).
- Handle each error where there's context to handle it. When matching on errors or enums, name every case (S16).
- **A failed operation leaves nothing behind:** undo each earlier step (S18), and test it.
- Check parameters: assertions for programmer errors, returned errors for bad input.

- **No `try!`, no `as!`, no force unwrap `!`, and no implicitly unwrapped optional (`T!`):** each turns a case you didn't handle into a crash. Use `guard let`, `if let`, `as?` with a handled `nil`, or `do`/`catch`.
- **No empty `catch`,** and no `try?` whose `nil` nobody checks.
- **Throw typed errors:** each module declares an `enum` of its errors, and public functions say what they throw (`throws(StoreError)` where it fits). Wrap a caught error in yours.
- **Don't leave `self` half-updated:** do the work that can throw first, then change state (S18).

### R8: No metaprogramming beyond the simple

**Why:** generated code is hard to read and check; this is Power of Ten's preprocessor rule.

- No reflection or code generation outside a module that exists for it, marked with a file-wide R8 exception.
- Prefer concrete types. A simple generic container is fine; computation in the type system is not.
- No build options or feature flags unless asked: each doubles the configurations to test.

- **Apple's macros, result builders and property wrappers are the platform:** `@Observable`, `@State`, `@ViewBuilder`, `#Preview` and the like are fine.
- **Ones the project defines are R8:** a macro package, a `@resultBuilder`, a `@propertyWrapper`. Each needs an R8 exception on a module that exists for it.
- No `@dynamicMemberLookup`, `@dynamicCallable`, `Mirror` for logic, or Objective-C runtime dispatch (`perform(_:)`, `NSSelectorFromString`, `#selector` passed around as data).

### R9: One level of pointers; no function pointers; casts justified

**In Swift this rule is about dispatch the reader can follow, and about unsafe code.**

- **No `Unsafe*Pointer`, `unsafeBitCast` or `Unmanaged`** outside an R9 exception. `-strict-memory-safety` marks each use: write `unsafe` before the expression, with the exception above it.
- **No `AnyView`:** it hides the view's type, which is what SwiftUI diffs. Use `@ViewBuilder`, `Group` or a `switch` that returns each view.
- **No dispatch tables of closures** (a dictionary from key to closure). Dispatch with a `switch` over an enum, which the compiler checks is exhaustive:

```swift
enum Operation {
	case add
	case subtract
}

func apply(_ operation: Operation, _ a: Int64, _ b: Int64) -> Int64 {
	switch operation {
	case .add:
		return a + b
	case .subtract:
		return a - b
	}
}
```

- **Closures passed as event handlers are fine:** `Button { ... }`, `.onChange`, `.task`, a completion parameter. The call is in plain sight. A closure stored in a property of a model type is a dispatch table of one: replace it with an enum or a protocol with one conformance per case.
- Prefer generics (`some Protocol`) to existentials (`any Protocol`) where one type is used at a time.
- **Link objects by index into an array,** not by references that form cycles. Indices are bounds-checked (R22), `Codable`, and don't keep objects alive.

### R10: Tests pass in debug and safe builds; every check is clean

- `guardian check` builds with `-swift-version 6`, `-strict-memory-safety` and `-warnings-as-errors`, runs `swift format lint`, and runs `swift test` in debug and release (`-c release`). Each MUST be clean.
- Every public declaration is called by a test. Each test says at the top, in its name or a comment, what it checks and how.

Each behavior change gets the tests that apply:

- **Limits:** empty, one, exactly full, one past full, and the longest legal input.
- **Invalid input:** each error the code can throw.
- **Bounded memory:** each core hot path in the heap test (R3).
- **Model:** random operations on a data structure, from a printed, replayable seed (`TEST_SEED`), compared with a simple model. Use a small seeded generator: `SystemRandomNumberGenerator` can't be seeded.
- **Fuzz:** every parser or decoder of outside input gets a test named `fuzz…` (`testFuzz…` in XCTest) that feeds it seeded random input as many times as `FUZZ_RUNS` says (a few by default). Mix random bytes with mutations of valid input. Fuzzing never replaces the limit tests.
- **Failure paths:** inject each failure and check what happens next: a writer that throws after N bytes, a missing or read-only directory, a truncated file, a cancelled task.
- **Durability:** after a crash, every acknowledged write survived.
- **Data and structure:** writing a collection out writes every item, and a reload has every item.

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- No exceptions. Let the formatter wrap a trailing-comma list, or name a long expression.

- `swift format` indents with tabs and wraps code at 100 columns, a tab counting as 4, but not strings or comments. Split a long string with `+`, or use a multi-line string literal.

### R12: Split compound assertions

- When a split assertion fails, it says which condition broke.

### R13: Simple, positive conditions

- `if (index < count)`, not `if (!(index >= count))`: negations hide off-by-one errors.
- Nest a compound condition when its parts mean different things. Decide on purpose whether each `if` needs an `else`; if the other case can't happen, assert that.

- A `switch` over an enum names every case: no `default:` (S16). The compiler then reports each new case.
- Write `guard` for the early exit and keep the main path unindented.

### R14: Index, count and size are different quantities

- An **index** starts at 0, a **count** at 1, a **size** is count × unit size. Convert explicitly (`count = index + 1`) and name each for what it is: `event_index`, `event_count`, `event_size`.
- When a division's rounding matters, say which: exact, floor or ceiling.

- Where mixing them up would be costly, wrap them: `struct EventIndex { let value: Int }`.
- `/` on integers truncates toward zero. Say which rounding you mean.

### R15: Explicit options at call sites

- Pass options explicitly; library defaults change. When two arguments of one type could be swapped, take an options struct.

- **Argument labels name the options:** `openStore(at: path, mode: .readOnly)`. An enum, not a `Bool`, for a mode. A `Bool` parameter has a label that reads as a question: `isRecursive:`.

### R16: Explicitly sized integers for data; checked conversions

**In Swift this rule is about data that leaves the process.** `Int` is 64 bits on every platform Swift ships on, and it is the language's index and count type.

- **Stored and sent data uses sized integers:** a `Codable` field, a file format or a wire format uses `Int32`, `UInt64` and so on, so its size doesn't depend on the platform.
- `Int` for counts and indices in memory is fine.
- **Convert with checks:** `Int32(exactly: value)` or `Int32(clamping: value)`, never `Int32(truncatingIfNeeded:)` without an R16 exception. A plain `Int32(value)` traps on overflow: use it only where overflow is a bug.
- `CGFloat` and `Double` in UI code are the framework's types: fine.

### R17: Names carry meaning; units and qualifiers go last

- **No abbreviations:** `index`, `count`, `source`, `target`. Short numeric loop counters are fine.
- **Units and qualifiers last:** `latency_ms_max`, `node_count_max`.
- Nouns over adjectives. Helpers take their caller's name as prefix (`readSector`, `readSectorCallback`). Callbacks go last. Files open with what matters most.

- `lowerCamelCase` functions, properties and cases; `UpperCamelCase` types and protocols. Follow the Swift API Design Guidelines: names read as English phrases at the call site.

### R18: Comments explain why

- Say why the code is this way, or what reading it won't show. Don't narrate.
- Sentences, with a capital and a full stop; end-of-line comments may be phrases.
- Every limit says where its value comes from.

### R19: Large values are built in place and never copied

- **Arrays, dictionaries and strings copy on write:** passing one is cheap until someone changes the copy. Don't change a large value you were passed; take it `inout`, or return the new one.
- A large struct that many places change is a `final class`, owned by one of them (R24).

### R20: No new dependencies, no new TODOs

- No new dependency without asking. No `TODO`, `FIXME`, `XXX` or stubs: finish, or stop and report what's left.
- Write project scripts in Swift, not shell.

- A dependency is any package in `Package.swift`, test-only ones included.
- No `fatalError("TODO")` or `fatalError("not implemented")` stubs, and no `print` debugging left in.

## 6. Memory, ownership and threads

### R21: No undefined behavior

**Why:** the compiler assumes undefined behavior never happens, so a bug that triggers it can do anything, far from where it is.

- Know which operations the language leaves undefined, and never rely on how one behaves today.

- **Safe Swift has no undefined behavior:** overflow, an index out of range and a `nil` unwrap all trap.
- **Unsafe code can have it:** `Unsafe*Pointer`, `unsafeBitCast`, `Unmanaged`, and a pointer that escapes a `withUnsafe…` closure. `-strict-memory-safety` marks each use. Each is an `unsafe` expression with an R9 exception saying why it is valid.

### R22: Every buffer travels with its size

- Arrays, `ArraySlice` and `Span` carry their count, and **an index past it traps.** Where the index comes from input, check it with `indices.contains(index)` first and throw your error. Check a buffer's length before you parse a record, so a short input throws your error.

### R24: Ownership and lifetime are explicit

- **Each resource has one owner,** which releases it: file handles, sockets, processes, timers, observers and tasks. Release it in `deinit`, or with `defer` right after acquiring it.
- **A task has an owner, and is cancelled with it.** In a view, start async work with `.task`, which SwiftUI cancels when the view goes away, not with `Task { }` in `onAppear`, which outlives it.
- **A closure stored by another object captures `self` weakly** (`[weak self]`), unless the code says why the cycle ends.
- `~Copyable` types make single ownership explicit: use them for resources where it fits.

### R25: Shared state is atomic or locked

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded queue.
- Shared data is atomic, or guarded by exactly one lock, and the code says which lock guards what.
- Atomics name their memory ordering.
- Code that runs on several threads has a test that runs it on several.

- **Build in the Swift 6 language mode:** the compiler then checks that shared state is `Sendable` or isolated to an actor. Don't silence it with `@unchecked Sendable` or `nonisolated(unsafe)` without an R25 exception saying what guards the state.
- Views and their state belong to the main actor. Work off the main actor is an `actor` or a `Sendable` value passed in.
- Every `await` is a point where other code runs: re-check state you read before it.
- No `DispatchQueue` in new code: use actors and tasks.

### R26: Describing a view changes nothing

**Why:** a UI framework builds a view's description whenever and as often as it likes, in an order you don't control. Code that changes state while describing runs an unknown number of times.

- **A view's `body` only describes:** no assignments to state, no `Task { }`, no printing, no calls that change a model.
- State changes happen in event handlers (`Button`, `.onChange`, `.onSubmit`) and in `.task`.

## 7. Suggestions

| ID  | Protects | Fires on                                                      | Found by                                                                         |
| --- | -------- | ------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| S1  | R4       | A function at 80% of the length limit                         | `lint`                                                                           |
| S2  | R5       | A function over 5 lines with no assertions                    | `lint`                                                                           |
| S3  | R13      | A negated condition, `!(...)`                                 | `lint`: `!(...)`                                                                 |
| S4  | R13      | An `if` / `else if` chain of three or more branches           | `lint`                                                                           |
| S5  | R14      | A plain `/` on integers                                       | Review                                                                           |
| S7  | R15      | Two adjacent parameters of the same number or `bool` type     | `lint`                                                                           |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`) | `lint`                                                                           |
| S10 | R17      | A `max_` or `min_` prefix                                     | `lint`                                                                           |
| S11 | R8, R9   | A parameter whose type accepts anything                       | `lint`: a parameter typed `Any` or `AnyObject`                                   |
| S13 | R20      | Printing outside a test                                       | `lint`: `print`, `debugPrint` and `dump` outside tests                           |
| S15 | R5, R10  | A code change that no test or assertion notices               | `mutate`                                                                         |
| S16 | R7       | A catch-all over errors or enum values                        | `lint`: `default:` over an enum                                                  |
| S17 | R7       | A declared error nothing produces                             | `lint`: an `Error` case nothing throws                                           |
| S18 | R7, R24  | A failure path that leaves state half-changed                 | `lint`: a `throw` after a change to `self`                                       |
| S23 | R7       | Indexing or slicing that can panic                            | Review: `array[index]` traps; `indices.contains` first where the index is input  |
| S24 | R25      | A delay that waits for something it doesn't name              | `lint`: `DispatchQueue.main.asyncAfter`                                          |
| S25 | R3, R5   | Logic in a file that imports a UI framework                   | `lint`: a type that isn't a view, with a function longer than the trivial length |

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".
- **S15 matters most:** a surviving mutant is behavior nothing checks. An equivalent mutant really changes nothing (a ring buffer starting at 1 instead of 0): name each one, with why.

## 8. Tools

| Command                                 | What it does                                                                                       |
| --------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules guardian checks from syntax. `--advice` adds suggestions; `--changed` only changed lines |
| `guardian check`                        | `swift build` (strict), `swift format lint`, tests, changed lines, call graph, mutants, fuzz       |
| `guardian callgraph`                    | Recursion across files, from the source                                                            |
| `guardian mutate [--changed] [file...]` | Mutation testing of core files, in parallel copies of the package                                  |
| `guardian fuzz [--runs n]`              | The fuzz tests                                                                                     |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                                    |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                                  |
| `swift test`                            | The project's tests: the fast loop while you work                                                  |

The edit hook doesn't build: `guardian check` does. Run `swift build` yourself as you go. `guardian check` writes `.guardian/check-report.txt`; it mutation-tests only the functions you changed, so run it when the work is done.

## 9. Swift notes

- **guardian's per-file checks read syntax only.** They can't see types; the compiler can.
- **Test code** is code under `Tests/`. Test code may allocate, may force-unwrap, and doesn't count toward assertion density.
- **The entry point** is `@main` or `main.swift`; it may allocate and print.
- `Package.swift` is build configuration, which the rules don't cover.

### SwiftUI

Every file is in one of two layers, decided by its imports:

- **Core:** a file that imports no UI framework. Every rule applies. Models, parsing, storage and algorithms live here, ideally in a library target the app depends on, so that its tests, heap test and mutation testing need no UI.
- **UI:** a file that imports SwiftUI, AppKit, UIKit or WatchKit. R3 doesn't apply, a view's `body` needs no assertions (R5), and S8 and S19 are off. R26 applies only here. Everything else holds: function length, errors, scope, ownership and concurrency.

What the layers ask of a SwiftUI app:

- **Views are small** (R4) and **describe only** (R26).
- **State is private to the view that owns it** (R6), and shared services come from `@Environment`, not `.shared`.
- **Async work is owned** (R24): `.task`, not `onAppear` with `Task { }`.
- **A delay is a guess** (S24): `DispatchQueue.main.asyncAfter` that waits for layout or an animation is a race. Wait for the event, or say what the delay waits for.
- **Logic in a UI file** (S25) is a type that isn't a view, with functions longer than 5 lines: move it to core, where every rule can reach it.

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
