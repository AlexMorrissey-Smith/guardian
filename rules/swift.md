## Workflow

### Before writing code

<!-- first -->

- Run `swift --version`. Use the features of that version and of the platforms `Package.swift` declares, and no later one. Before you use an API you haven't confirmed, check its declaration in the SDK (`swift package dump-symbol-graph`, or the interface Xcode shows).
- **Know which layer the file is in** (see the [SwiftUI notes](#9-swift-notes)). A file that imports SwiftUI, AppKit, UIKit or WatchKit is UI code, where a few rules relax. Every other file is core, under every rule. Put logic in core.

### Never weaken a check

- The project's check configuration is `Package.swift`'s `swiftSettings`, `.swift-format`, and `.githooks/`. Don't edit them.
- `{{check}}` builds in the Swift 6 language mode with its own strict flags, so a looser `swiftLanguageMode` or `unsafeFlags` in `Package.swift` changes nothing it checks.

## Exceptions

**Found by swift format:** an ignore comment naming the rule, with the guardian rule in the same comment.

```swift
// swift-format-ignore: NeverForceUnwrap -- R7 exception: the bundle always holds this resource; a test loads it.
```

- A `swift-format-ignore` that names no rule, or no guardian rule, is itself reported (R10). So is `-Ounchecked`, which removes preconditions.
- The compiler has no per-line way to silence a warning, and none is needed: fix it.
- A file-wide exception is a `//` comment before the first declaration.

### R1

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

### R2

- The endless forms are `while true` and `repeat { } while true`. Every other loop needs a bound: a constant, or one asserted before the loop.
- **Timers and streams end:** every `Timer` is invalidated by its owner (R24), and every `AsyncStream` has a bounded buffer (`bufferingPolicy: .bufferingNewest(n)`) and a consumer that is cancelled with its owner.
- **Concurrency has a size:** no task group that adds one task per input element. Add at most a fixed number at once.

### R3

<!-- replace -->

**In Swift this rule holds in core code, and is about bounded memory.** Arrays, strings and closures allocate, and SwiftUI rebuilds view values on every update, so "never allocate" can't be met in a view. What can be met in core: memory stops growing once setup is done.

- **Create each collection in setup with its bound,** `reserveCapacity(max)` included, and never let it grow past it (R2). Check the count before each `append` and throw at the limit.
- **Setup code** is initializers and functions whose names start with {{setup_prefixes}}. **The name is a promise:** `setupAndRun` grows while running. Split setup from the run.
- **At run time,** a test runs each hot path after setup and fails if the heap grows, measured with `malloc_zone_statistics`. Add each new hot path to it.
- **UI files are exempt.** Keep hot paths out of them (S25).
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4

- A view's `body` counts like any function. **Split a long `body` into subviews:** SwiftUI redraws a small view without rebuilding its siblings, so the rule and the framework agree.
- A computed property with a getter counts as a function.

### R5

- The assertions are `precondition` and `preconditionFailure`, which stay in release builds, and `assert` and `assertionFailure`, which don't. Prefer `precondition` for what must hold in production.
- `guard condition else { preconditionFailure("...") }` counts as one assertion.
- Implications are one-line ifs: `if isLeader { precondition(term > 0) }`.
- **In UI files, a view's `body` and a `ViewModifier`'s `body(content:)` need no assertions:** they describe, and assert nothing useful. Every other function in the file still does.
- **Prefer types that make the assertion unnecessary:** an enum instead of a `String`, a struct whose initializer validates and whose properties are `let`.

### R6

- **`let`, unless the value really changes.** No global `var` and no `static var` without an R6 exception.
- **`@State` and `@StateObject` are `private`:** the view that declares them owns them. Pass a `Binding` to a child that changes them.
- **A view gets services from `@Environment`,** not from a `.shared` singleton: the environment says what a view depends on, and previews and tests can replace it.
- Mark everything `private` or `fileprivate` that no other file uses.

### R7

- **No `try!`, no `as!`, no force unwrap `!`, and no implicitly unwrapped optional (`T!`):** each turns a case you didn't handle into a crash. Use `guard let`, `if let`, `as?` with a handled `nil`, or `do`/`catch`.
- **No empty `catch`,** and no `try?` whose `nil` nobody checks.
- **Throw typed errors:** each module declares an `enum` of its errors, and public functions say what they throw (`throws(StoreError)` where it fits). Wrap a caught error in yours.
- **Don't leave `self` half-updated:** do the work that can throw first, then change state (S18).

### R8

- **Apple's macros, result builders and property wrappers are the platform:** `@Observable`, `@State`, `@ViewBuilder`, `#Preview` and the like are fine.
- **Ones the project defines are R8:** a macro package, a `@resultBuilder`, a `@propertyWrapper`. Each needs an R8 exception on a module that exists for it.
- No `@dynamicMemberLookup`, `@dynamicCallable`, `Mirror` for logic, or Objective-C runtime dispatch (`perform(_:)`, `NSSelectorFromString`, `#selector` passed around as data).

### R9

<!-- replace -->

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

### R10

<!-- replace -->

- `{{check}}` builds with `-swift-version 6`, `-strict-memory-safety` and `-warnings-as-errors`, runs `swift format lint`, and runs `swift test` in debug and release (`-c release`). Each MUST be clean.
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

### R11

- `swift format` indents with tabs and wraps code at 100 columns, a tab counting as 4, but not strings or comments. Split a long string with `+`, or use a multi-line string literal.

### R13

- A `switch` over an enum names every case: no `default:` (S16). The compiler then reports each new case.
- Write `guard` for the early exit and keep the main path unindented.

### R14

- Where mixing them up would be costly, wrap them: `struct EventIndex { let value: Int }`.
- `/` on integers truncates toward zero. Say which rounding you mean.

### R15

- **Argument labels name the options:** `openStore(at: path, mode: .readOnly)`. An enum, not a `Bool`, for a mode. A `Bool` parameter has a label that reads as a question: `isRecursive:`.

### R16

<!-- replace -->

**In Swift this rule is about data that leaves the process.** `Int` is 64 bits on every platform Swift ships on, and it is the language's index and count type.

- **Stored and sent data uses sized integers:** a `Codable` field, a file format or a wire format uses `Int32`, `UInt64` and so on, so its size doesn't depend on the platform.
- `Int` for counts and indices in memory is fine.
- **Convert with checks:** `Int32(exactly: value)` or `Int32(clamping: value)`, never `Int32(truncatingIfNeeded:)` without an R16 exception. A plain `Int32(value)` traps on overflow: use it only where overflow is a bug.
- `CGFloat` and `Double` in UI code are the framework's types: fine.

### R17

- `lowerCamelCase` functions, properties and cases; `UpperCamelCase` types and protocols. Follow the Swift API Design Guidelines: names read as English phrases at the call site.

### R19

<!-- replace -->

- **Arrays, dictionaries and strings copy on write:** passing one is cheap until someone changes the copy. Don't change a large value you were passed; take it `inout`, or return the new one.
- A large struct that many places change is a `final class`, owned by one of them (R24).

### R20

- A dependency is any package in `Package.swift`, test-only ones included.
- No `fatalError("TODO")` or `fatalError("not implemented")` stubs, and no `print` debugging left in.

### R21

- **Safe Swift has no undefined behavior:** overflow, an index out of range and a `nil` unwrap all trap.
- **Unsafe code can have it:** `Unsafe*Pointer`, `unsafeBitCast`, `Unmanaged`, and a pointer that escapes a `withUnsafe…` closure. `-strict-memory-safety` marks each use. Each is an `unsafe` expression with an R9 exception saying why it is valid.

### R22

<!-- replace -->

- Arrays, `ArraySlice` and `Span` carry their count, and **an index past it traps.** Where the index comes from input, check it with `indices.contains(index)` first and throw your error. Check a buffer's length before you parse a record, so a short input throws your error.

### R24

<!-- replace -->

- **Each resource has one owner,** which releases it: file handles, sockets, processes, timers, observers and tasks. Release it in `deinit`, or with `defer` right after acquiring it.
- **A task has an owner, and is cancelled with it.** In a view, start async work with `.task`, which SwiftUI cancels when the view goes away, not with `Task { }` in `onAppear`, which outlives it.
- **A closure stored by another object captures `self` weakly** (`[weak self]`), unless the code says why the cycle ends.
- `~Copyable` types make single ownership explicit: use them for resources where it fits.

### R25

- **Build in the Swift 6 language mode:** the compiler then checks that shared state is `Sendable` or isolated to an actor. Don't silence it with `@unchecked Sendable` or `nonisolated(unsafe)` without an R25 exception saying what guards the state.
- Views and their state belong to the main actor. Work off the main actor is an `actor` or a `Sendable` value passed in.
- Every `await` is a point where other code runs: re-check state you read before it.
- No `DispatchQueue` in new code: use actors and tasks.

### R26

- **A view's `body` only describes:** no assignments to state, no `Task { }`, no printing, no calls that change a model.
- State changes happen in event handlers (`Button`, `.onChange`, `.onSubmit`) and in `.task`.

## Tools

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

## Swift notes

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
- **Logic in a UI file** (S25) is a type that isn't a view, with functions longer than {{function_lines_trivial}} lines: move it to core, where every rule can reach it.
