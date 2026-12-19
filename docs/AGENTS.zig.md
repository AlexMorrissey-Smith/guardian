# AGENTS.md: Zig engineering rules (guardian)

This project follows guardian's rules: Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) for safety-critical code, plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to Zig. They apply to **every line of Zig you write or change**.

- **Rules** (R) are requirements. **Suggestions** (S) are advice: near-misses, and patterns that often lead to a broken rule.
- Never break a rule silently: meet it, or take an [exception](#3-exceptions).
- **Priorities: safety, then performance, then developer experience.** When unsure, choose the simpler code.
- MUST, MUST NOT, SHOULD and MAY are as in RFC 2119.

`guardian` checks what it can see mechanically, and each finding says what to do instead. A rule checked by "Review" binds as hard as the rest: you are the reviewer.

## 1. Quick reference

| ID  | Rule                                                             | Checked by                                                                                                            |
| --- | ---------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| R1  | No recursion; simple control flow                                | `lint` within a file; `callgraph` across files                                                                        |
| R2  | Every loop, queue and buffer has a fixed upper bound             | `lint`: `while (true)`; other loops are S26                                                                           |
| R3  | No allocation after initialization; no large stack frames        | `lint`: allocators and allocating calls outside setup, arrays with a literal size; `callgraph`: every stack array     |
| R4  | Functions are 60 lines or fewer                                  | `lint`                                                                                                                |
| R5  | Every function checks its inputs or result; no filler assertions | `lint`: density per file, assertions that can't fail                                                                  |
| R6  | Smallest possible scope; no mutable globals                      | `lint`: container-level `var`                                                                                         |
| R7  | Handle every error; validate every parameter                     | `lint`: `catch {}`, `orelse unreachable`, error switches, `_ = f()`, proofs, error sets                               |
| R8  | No metaprogramming beyond the simple                             | `lint`: reflection built-ins, `@cImport`                                                                              |
| R9  | One level of pointers; no function pointers; casts justified     | `lint`                                                                                                                |
| R10 | Tests pass in debug and safe builds; every check is clean        | `guardian check`; `lint`: files nothing imports, tests that expect nothing, `SkipZigTest`, `@setRuntimeSafety(false)` |
| R11 | Lines are 100 columns or fewer                                   | `lint`                                                                                                                |
| R12 | Split compound assertions                                        | `lint`                                                                                                                |
| R13 | Simple, positive conditions                                      | Review                                                                                                                |
| R14 | Index, count and size are different quantities                   | Review                                                                                                                |
| R15 | Explicit options at call sites                                   | Review                                                                                                                |
| R16 | Explicitly sized integers for data; checked conversions          | Review                                                                                                                |
| R17 | Names carry meaning; units and qualifiers go last                | Review                                                                                                                |
| R18 | Comments explain why                                             | Review                                                                                                                |
| R19 | Large values are built in place and never copied                 | Review                                                                                                                |
| R20 | No new dependencies, no new TODOs                                | `lint`: `TODO`, `FIXME`, `XXX`                                                                                        |
| R22 | Every buffer travels with its size                               | `lint`: many-item pointers (R9); review                                                                               |
| R24 | Ownership and lifetime are explicit                              | `lint`: a returned local, a sentinel lost before `free`; review; `std.testing.allocator` finds leaks                  |
| R25 | Shared state is atomic or locked                                 | Review                                                                                                                |

## 2. Workflow

### Before writing code

- Run `zig version`: this project targets **0.17.x**. Your training data is mostly older Zig, so read the std source (`.std_dir` in `zig env`) before using an API you haven't confirmed. See the [Zig notes](#9-zig-notes).

- Read the code around your change: its limits (`*_max`), error types, assertions and owners. Follow them.
- **Decide limits and owners first.** Every loop, queue and buffer gets a named maximum, and every resource an owner, before you write it.

### While writing code

- Write the assertions with the code: what must be true on entry, and what is true on exit.
- Add a test with each behavior change, including one with invalid input.
- Apply the rules to code you add or change. **Don't refactor untouched code** to comply: fix a break in a function you're changing if the fix is small, otherwise list it in your summary.
- **Read guardian's output after every edit.** A rule finding comes back as an error: fix it before you move on. A suggestion comes back as a note. If nothing reports after your edits, no hook is running: run `guardian lint --changed` yourself.

### Before you say you're done

- Run `guardian check`. It MUST pass. If you can't run it, say so; never claim it passed.
- Cover each surviving mutant in its report with a test or an assertion. If no test can notice it, list it in `accepted-mutants.txt` with the reason (S15).
- Act on the suggestions `guardian lint --advice` shows in code you changed, where the fix is cheap.
- Go through the [checklist](#10-before-you-finish) and write the [summary](#summary-format).

### Never weaken a check

MUST NOT delete an assertion, raise a limit, add an exception to get past a finding, raise a baseline count, skip a git hook (`--no-verify`), or change guardian's or the project's check configuration. **If a check seems wrong, stop and ask.** If no one will answer, write the code the check wants; if you can't, record the conflict and your choice in your summary.

- The one build change you may make: when the task names the command (`kv`), add `.exe_name = "kv",` to `build.zig.zon`.

## 3. Exceptions

```
// R2 exception: the event loop runs until the process receives SIGTERM.
```

- **Format:** `// <ID> exception: <reason>`, on the line or in the comment block directly above it; above the function for R3 and R4. The reason says why the code is still safe. "Needed for this to work" is not a reason.
- **File-wide:** a `//!` comment at the top, only when the whole file is the exception: `//! R8 exception: this module is the serializer.`
- **A proof is not an exception.** Code that assumes something can't happen (an `unreachable`, a discarded error) carries a comment of at least 4 words saying what was checked, and where.
- **Approved list:** in a project with a `docs/exceptions.md`, each exception to a rule needs a row there. Only the user approves a new one.
- MUST NOT add exceptions to code you weren't asked to touch, or before trying to meet the rule. MUST list every new one in your summary.
- A suggestion you judge wrong for this code needs no exception: leave it, and list it under "Suggestions left".

**Baseline.** In an older codebase, `guardian-baseline.txt` records each file's existing violations, and a file fails only when a count rises. It never covers lines you changed. MUST NOT add to it or raise it; when your fixes lower a count, run `guardian baseline` and say so.

## 4. The Power of Ten rules

### R1: No recursion; simple control flow

**Why:** recursion makes stack depth unbounded, and tools can't prove it ends.

- No recursion, direct or indirect. Use a loop over an explicit stack of fixed size.

- That includes `@call(.always_tail, ...)`. Code that only runs at compile time may recurse.
- Keep `defer` and `errdefer` bodies to one statement, with no branches.

```zig
var stack: [depth_max]NodeIndex = undefined;
var stack_count: u32 = 1;
stack[0] = root;
for (0..node_count_max) |_| {
    if (stack_count == 0) break;
    stack_count -= 1;
    const node = stack[stack_count];
    // ... visit node; push children after checking stack_count < depth_max ...
} else unreachable; // Each node is visited once.
```

### R2: Every loop, queue and buffer has a fixed upper bound

**Why:** a bound turns a hang into a crash that names the bug.

- A loop over a collection or a closed range is bounded. Any other loop's bound is a constant, or asserted before the loop, and running out of it is a bug.
- **Count passes, not items:** pulling from an iterator takes one more pass than there are items, to see the end.
- An endless loop is allowed only for a top-level event or server loop, with an R2 exception.
- **Limit everything:** queues, buffers, retries, connections, message sizes, path lengths. At the limit return an error; never grow.
- Queue outside events up to a limit and process them in batches, at your own pace.

- A `while` that doesn't count (`while (i < n) : (i += 1)`) or go through an iterator says what ends it, in a comment or an assertion on the line above (S26).

```zig
var cursor: ?u16 = start;
for (0..node_count_max) |_| {
    const index = cursor orelse return null;
    if (nodes[index].value == target) return index;
    cursor = nodes[index].next;
} else unreachable; // More hops than nodes means the list has a cycle.
```

### R3: No allocation after initialization; no large stack frames

**Why:** run-time allocation makes timing unpredictable and can fail mid-operation.

- Compute the worst case, reserve it during setup, and never allocate again. Prefer fixed-size arrays.
- Only setup code allocates: functions whose names start with `init`, `deinit`, `create`, `destroy`, `setup` or `test`, plus `main` and tests. **The name is a promise:** `setupAndRun` allocates while running. Split setup from the run.
- No array of 4096 bytes or more on the stack: put it in the struct that owns it.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

- Only setup functions take an `std.mem.Allocator`. Elsewhere, don't reach memory another way: no global allocator (`std.heap.page_allocator`, `smp_allocator`), none made on the spot (`state.allocator()`).
- Name an allocator for what it is: `gpa` when you must free, `arena` when it all goes at once.

```zig
pub fn init(gpa: std.mem.Allocator, event_count: u32) error{OutOfMemory}!Queue {
    assert(event_count <= event_count_max);
    return .{ .events = try .initCapacity(gpa, event_count) };
}

pub fn push(queue: *Queue, event: Event) error{QueueFull}!void {
    assert(queue.events.items.len <= queue.events.capacity);
    if (queue.events.items.len == queue.events.capacity) return error.QueueFull;
    queue.events.appendAssumeCapacity(event);
}
```

- In tests, build large fixtures at compile time (`const chain = comptime testLongestChain();`), not on the stack.

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be checked as a unit.

- Count every line from the signature to the closing brace.
- To split, **keep control flow and state changes in the parent**; move straight-line work into helpers that compute and return. Leaf functions are pure.
- Prefer simpler return types: each step from "returns nothing" to "returns a value that can fail" adds cases every caller must handle.

- A function that returns a type counts without the functions inside that type, which each count on their own.
- Simpler return types, in order: `void`, `bool`, `u32`, `?u32`, `!u32`.

### R5: Every function checks its inputs or result; no filler assertions

**Why:** an assertion turns a hidden bug into a crash where things first went wrong.

- **Each function over 5 lines asserts something that could be false** about its arguments, result or state. Each file averages 2 or more per non-test function.
- **No filler:** an assertion that can't fail (an unsigned value `>= 0`, a value assigned on the line above) breaks the rule. A function whose only possible assertions are filler should merge into its caller.
- Assert what must be true and what must never happen. Check important properties twice: before writing a record and after reading it back.
- Write implications as one-line ifs: `if (is_leader) assert(term > 0);`. Assert relationships between constants at compile time.
- No side effects in assertions.
- **Assertions catch programmer errors; errors handle bad input.** Never assert on data from files, the network, users, the environment or foreign code.
- Tests are exempt: they check with expectations.

- `std.debug.assert(x)` is `if (!x) unreachable`: a panic in Debug and ReleaseSafe, but **undefined behavior in ReleaseFast and ReleaseSmall**. Ship ReleaseSafe. A check that must hold in every mode is `if (!ok) @panic("why")`.
- Its argument is evaluated in every mode.
- Test code: `test` blocks, `test*` helpers, fuzz harnesses, `Test*` and `test_*` declarations, and files with tests but no `pub` declarations.

```zig
comptime {
    assert(node_count_max <= std.math.maxInt(u16)); // Node indices are u16.
    assert(@sizeOf(Header) == 64); // One cache line.
}
```

### R6: Smallest possible scope; no mutable globals

**Why:** the fewer variables in scope, the fewer things can be wrong at any line.

- Prefer constants. Declare each variable just before its first use, in the narrowest block.
- No mutable global state without an R6 exception. Pass state in.
- Store a value once; don't keep copies or aliases that can drift. Check a value right before you use it.
- Reused buffers leak old data: zero what you send, or track exactly what is valid.

- The compiler rejects unused locals, shadowing and a never-mutated `var`. Mutable global state is a container-level `var`.

### R7: Handle every error; validate every parameter

**Why:** most catastrophic production failures come from mishandled non-fatal errors.

- Never discard an error silently. A discard needs a comment saying why it doesn't matter.
- Public functions declare their exact errors, and no errors they can't produce (S17).
- Handle each error where there's context to handle it. When matching on errors or enums, name every case (S16).
- **A failed operation leaves nothing behind:** undo each earlier step (S18), and test it.
- Check parameters: assertions for programmer errors, returned errors for bad input.

- No `catch {}`, no `else => {}` in an error switch, and no `error.X => {}` or `_ = fallible();` without a comment.
- `catch unreachable`, `orelse unreachable` and `else => unreachable` need a proof comment. So do `.?` and any other `unreachable` (S27); for `.?`, a null check on that line or the one above is enough.
- Every `pub fn` except `main` returns an explicit error set: `error{QueueFull}!void`, not `!void`.
- `else => |e| return e` is fine; naming every error is better.
- Prove `errdefer` cleanup with `std.testing.checkAllAllocationFailures`.

### R8: No metaprogramming beyond the simple

**Why:** generated code is hard to read and check; this is Power of Ten's preprocessor rule.

- No reflection or code generation outside a module that exists for it, marked with a file-wide R8 exception.
- Prefer concrete types. A simple generic container is fine; computation in the type system is not.
- No build options or feature flags unless asked: each doubles the configurations to test.

- Reflection is `@typeInfo`, `@Type`, `@field`, `@hasField`, `@hasDecl` and, outside tests, `@typeName`. Prefer a concrete type or `comptime T: type` to `anytype` (S11).
- No `@import("build_options")` unless asked. Translate C with `b.addTranslateC`, not `@cImport`.

### R9: One level of pointers; no function pointers; casts justified

**Why:** each level of indirection can dangle, alias or be null, and tools can't follow it.

- At most one level of pointers. A slice of slices is fine.
- **Link objects by index into an array, not by pointer:** indices are bounds-checked, serializable and stable when the array moves.
- No function pointers or hand-written vtables: dispatch with an enum and a `switch`.
- Each pointer cast needs an R9 exception saying why it is valid.

- Slices, not `[*]T`; `[*c]T` and `anyopaque` only at the C boundary: in the signature of a function that is `extern`, `export` or has a `callconv`. No `**T`, `*[*]T` or `[*]*T`.
- `@ptrCast`, `@alignCast`, `@constCast`, `@intFromPtr`, `@ptrFromInt` and `@fieldParentPtr` each need an R9 exception.
- No `*const fn`. `std`'s `Allocator`, `Io` and `Writer` are vtables: accept them, don't build more.

```zig
const Operation = enum { add, subtract };

fn apply(operation: Operation, a: u32, b: u32) u32 {
    return switch (operation) {
        .add => a +% b,
        .subtract => a -% b,
    };
}
```

### R10: Tests pass in debug and safe builds; every check is clean

**Why:** a check that isn't run every time doesn't count.

- Tests pass in a debug build and in the safe release build that ships. Every public declaration is compiled and tested.
- Each test says at the top what it checks and how.

Each behavior change gets the tests that apply:

- **Limits:** empty, one, exactly full, one past full, and the longest legal input.
- **Invalid input:** each error the code can return.
- **Allocation failure:** setup that allocates more than once fails each allocation in turn, leaking nothing.
- **Model:** random operations on a data structure, from a printed, replayable seed, compared with a simple model.
- **Fuzz:** every parser or decoder of outside input. Fuzzing never replaces the limit tests.
- **Failure paths:** inject each failure and check what happens next. Setting a state field by hand tests the field, not the path.
- **Durability:** after a crash, every acknowledged write survived.
- **Data and structure:** writing a collection out writes every item, and a reload has every item.

- `guardian check` runs `zig build test`, and again with `-Doptimize=ReleaseSafe` when the build offers that option. A build that picks its own modes must test ReleaseSafe in its own test step.
- Zig compiles only what is used: the root test calls `std.testing.refAllDecls(@This())`. A file that nothing imports never runs its tests.
- A named test has something that can fail: a `try`, or a call whose name has `expect`, `check`, `assert`, `verify` or `fuzz` in it.
- `SkipZigTest` and `@setRuntimeSafety(false)` need an R10 exception.
- Allocation failure: `std.testing.checkAllAllocationFailures` with `std.testing.allocator`. Model tests seed from `std.testing.random_seed` (`--seed` replays). Fuzz tests use `std.testing.fuzz`. Inject failures with a test `std.Io` or a writer that fails after N bytes.

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- No exceptions. Let the formatter wrap a trailing-comma list, or name a long expression.

- Wrap with a trailing comma and let `zig fmt` lay it out.

### R12: Split compound assertions

- When a split assertion fails, it says which condition broke.

### R13: Simple, positive conditions

- `if (index < count)`, not `if (!(index >= count))`: negations hide off-by-one errors.
- Nest a compound condition when its parts mean different things. Decide on purpose whether each `if` needs an `else`; if the other case can't happen, assert that.

### R14: Index, count and size are different quantities

- An **index** starts at 0, a **count** at 1, a **size** is count × unit size. Convert explicitly (`count = index + 1`) and name each for what it is: `event_index`, `event_count`, `event_size`.
- When a division's rounding matters, say which: exact, floor or ceiling.

- `@divExact`, `@divFloor` or `std.math.divCeil` instead of `/` when rounding matters (S5).

### R15: Explicit options at call sites

- Pass options explicitly; library defaults change. When two arguments of one type could be swapped, take an options struct.

- `@prefetch(p, .{ .rw = .read, .locality = 3, .cache = .data })`, not `@prefetch(p, .{})`. Name a `?T` parameter so the call site shows what `null` means.

### R16: Explicitly sized integers for data; checked conversions

- Sized types for fields, stored or sent data, and bounded counts and indices; the platform size type only for lengths and indexing. Pick the smallest type that holds the limit, assert it at compile time, convert with a check.

- Convert `usize` at the boundary with `@intCast`, after asserting the value fits.

### R17: Names carry meaning; units and qualifiers go last

- **No abbreviations:** `index`, `count`, `source`, `target`. Short numeric loop counters are fine.
- **Units and qualifiers last:** `latency_ms_max`, `node_count_max`.
- Nouns over adjectives. Helpers take their caller's name as prefix (`readSector`, `readSectorCallback`). Callbacks go last. Files open with what matters most.

- `camelCase` functions, `TitleCase` types, `snake_case` everything else. In a struct: fields, then types, then functions.

### R18: Comments explain why

- Say why the code is this way, or what reading it won't show. Don't narrate.
- Sentences, with a capital and a full stop; end-of-line comments may be phrases.
- Every limit says where its value comes from.

### R19: Large values are built in place and never copied

- Initialize a large struct (a kilobyte or more) in its final home, through a pointer. Don't copy it afterward: others may point into it.

- Passing by value is cheap: Zig may pass by reference. Take `*const T` when you need the object's address, not for speed.

```zig
pub fn init(replica: *Replica, gpa: std.mem.Allocator) !void {
    replica.* = .{ .log = try .init(gpa), .state = .idle };
}
```

### R20: No new dependencies, no new TODOs

- No new dependency without asking. No `TODO`, `FIXME`, `XXX` or stubs: finish, or stop and report what's left.
- Write project scripts in Zig, not shell.

## 6. Memory, ownership and threads

### R22: Every buffer travels with its size

- A pointer to many elements travels with its count. Prefer a type that carries both.
- Check the space left before each write: `size - used`, after asserting `used <= size`. `used + length > size` can overflow.

- A slice carries its length. `[*:0]const u8` is for C; convert with `std.mem.span` at the boundary.

### R24: Ownership and lifetime are explicit

- **Each resource has one owner** (memory, files, sockets, locks), which releases it once, in `deinit`.
- Pair every `init` with a `deinit`, and release right next to where you acquire.
- A borrowed reference doesn't outlive the call unless the function's documentation says how long it keeps it.
- Don't hand out pointers into a container that can move: return an index, or a copy.

- Put `defer x.deinit(gpa);` or `errdefer` on the line after the acquisition. `deinit` takes the allocator `init` took.

### R25: Shared state is atomic or locked

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded queue.
- Shared data is atomic, or guarded by exactly one lock, and the code says which lock guards what.
- Atomics name their memory ordering.
- Code that runs on several threads has a test that runs it on several.

- `std.atomic.Value(T)` takes the ordering on each operation. Guard everything else with a `std.Io.Mutex`.

## 7. Suggestions

| ID  | Protects | Fires on                                                                             | Found by                                                                       |
| --- | -------- | ------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------ |
| S1  | R4       | A function at 80% of the length limit                                                | `lint`                                                                         |
| S2  | R5       | A function over 5 lines with no assertions                                           | `lint`                                                                         |
| S3  | R13      | A negated condition, `!(...)`                                                        | `lint`                                                                         |
| S4  | R13      | An `if` / `else if` chain of three or more branches                                  | `lint`                                                                         |
| S5  | R14      | A plain `/` on integers                                                              | `lint`                                                                         |
| S6  | R15      | Options left unnamed at the call site                                                | `lint`: `.{}` (format calls excepted)                                          |
| S7  | R15      | Parameters a call can mix up: two adjacent of one number or `bool` type, or too many | `lint`                                                                         |
| S8  | R16      | A platform-sized integer in a struct field                                           | `lint`: `usize`                                                                |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`)                        | `lint`                                                                         |
| S10 | R17      | A `max_` or `min_` prefix                                                            | `lint`                                                                         |
| S11 | R8, R9   | A parameter whose type accepts anything                                              | `lint`: `anytype` (format `args` excepted)                                     |
| S12 | R7       | Error propagation written the long way                                               | `lint`: `catch \|e\| return e`                                                 |
| S13 | R20      | Printing outside a test                                                              | `lint`: `std.debug.print`                                                      |
| S14 | R3       | A stack array of 1 KiB or more                                                       | `callgraph`                                                                    |
| S15 | R5, R10  | A code change that no test or assertion notices                                      | `mutate`                                                                       |
| S16 | R7       | A catch-all over errors or enum values                                               | `lint`: `else` in an error switch, or over values of an enum in the same file  |
| S17 | R7       | A declared error nothing produces                                                    | `lint`: error-set member                                                       |
| S18 | R7, R24  | A failure path that leaves state half-changed                                        | `lint`: a `try` or `return error.X` after an acquisition, with no `errdefer`   |
| S20 | R24      | A freed pointer left set                                                             | `lint`: a field that points to released memory when its function ends          |
| S26 | R2       | A `while` whose bound isn't clear                                                    | `lint`: a `while` that doesn't count, with no comment                          |
| S27 | R7       | An assumption with no reason given                                                   | `lint`: `.?` and `unreachable`                                                 |
| S28 | R10      | A clock, random source or I/O that a test can't replace                              | `lint`: `std.time` and `std.crypto.random` reads, system calls, outside `main` |
| S29 | R10      | A round trip that no test makes                                                      | `lint`: `encode`/`decode` and the like, in a file with tests                   |
| S30 | R20      | A private declaration that nothing uses                                              | `lint`                                                                         |
| S31 | R24      | Something used, released or returned after it was released                           | `lint`: follows each path, through calls to functions it can find              |
| S32 | R24      | A path that forgets to release something                                             | `lint`: what one path releases and another doesn't                             |

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".
- **S15 matters most:** a surviving mutant is behavior nothing checks. An equivalent mutant really changes nothing (a ring buffer starting at 1 instead of 0): name each one, with why.

## 8. Tools

| Command                                 | What it does                                                                                  |
| --------------------------------------- | --------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules. `--advice` adds suggestions; `--changed[=ref]` only changed lines                  |
| `guardian check`                        | Tests in Debug and ReleaseSafe, changed lines, call graph, mutants, fuzzing                   |
| `guardian callgraph`                    | Recursion across files, stack arrays, and the most stack each entry point can use |
| `guardian mutate [--changed] [file...]` | Mutation testing, in parallel copies of the project; `--changed` keeps only changed functions |
| `guardian fuzz [--runs n]`              | The fuzz tests, for `n` inputs each (default 100,000)                                         |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                               |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                             |
| `zig build test`                        | The project's own tests: the fast loop while you work                                         |

The call graph comes from the compiler's LLVM IR for `zig test src/root.zig` (or `src/main.zig`). It needs no build changes, but it can't see modules that only `build.zig` provides; then `guardian check` says it skipped the call graph. `guardian check` writes `.guardian/check-report.txt`. It mutation-tests only the functions you changed, in parallel; that takes seconds to a few minutes, so run it when the work is done. It prints its progress, also in `.guardian/progress.txt`. A check that was stopped reports `INCOMPLETE`, which is no pass; run it again and it picks up where it was. guardian's hooks lint each file you edit, lint changed lines after shell commands and at each commit, and stop you once when you finish without a passing check.

## 9. Zig notes

Checked on 0.17.1. If the compiler disagrees, it is right: read the std source, and say which note is stale.

- **`std.ArrayList(T)` is unmanaged:** `.empty` or `try .initCapacity(gpa, n)`, then `list.append(gpa, x)`, `list.deinit(gpa)`.
- **Enum and integer conversion** is `@fromBackingInt` and `@backingInt`.
- **`**` is gone:** `const filler: [n]u8 = @splat('x');`.
- **`std.builtin` is now `std.lang`.** Optimize modes are `std.lang.Optimize` (`.debug`, `.safe`, `.fast`, `.small`); `mode == .Debug` doesn't compile.
- **`std.mem.indexOf*` is `std.mem.find*`** (`find`, `findScalar`, `findAny`, `findPos`, `findLast`).
- **`main` can take `init: std.process.Init`:** `init.gpa`, `init.arena`, `init.io`, `init.minimal.args`.
- **File system calls take an `io`:** `std.Io.Dir.cwd().openDir(io, path, .{ .iterate = true })`.
- **`usingnamespace` and `async`/`await` are gone.**
- **Formatting:** `{t}` prints an enum tag. `std.mem.trimStart`/`trimEnd` replace `trimLeft`/`trimRight`.
- **Build:** `b.addTest(.{ .root_module = b.createModule(.{ ... }) })`; `b.addFmt` takes `LazyPath`s; forward arguments with `run.addPassthruArgs()`.
- **Processes:** `std.process.run(gpa, io, .{ .argv = argv })` returns `.term`; `term.success()`.
- **Fuzzing:** `fn (context, smith: *std.testing.Smith) anyerror!void`, drawing with `smith.slice`, `smith.value(T)` and `smith.eos()`. A `.corpus` entry seeds the fuzzer's choices, not your input bytes.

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
