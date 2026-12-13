# AGENTS.md: Zig engineering rules (Power of Ten + TigerStyle)

This project follows Gerard Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) rules for safety-critical code, adapted to Zig 0.17. It also follows parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md).

These rules apply to **every line of Zig you write or change**. The **rules** (R1–R20) are requirements. If you can't meet one, use the [exception process](#3-exceptions). Never break a rule silently. The **suggestions** (S1–S18) are advice: near-misses and patterns that often lead to a broken rule. See [section 6](#6-suggestions).

MUST, MUST NOT, SHOULD and MAY mean what they mean in RFC 2119.

**Priorities, in order: safety, then performance, then developer experience.** When two rules conflict, the higher priority wins. When you aren't sure, choose the simpler code.

---

## 1. Quick reference

| ID  | Rule                                                      | Checked by                                                   |
| --- | --------------------------------------------------------- | ------------------------------------------------------------ |
| R1  | No recursion; simple control flow                         | `tidy` within a file; `callgraph` across files               |
| R2  | Every loop and queue has a fixed upper bound              | `tidy`: `while (true)` only                                  |
| R3  | No allocation after initialization                        | `tidy`: allocators outside init; `callgraph`: stack arrays   |
| R4  | Functions are 60 lines or fewer                           | `tidy`                                                       |
| R5  | Every function checks its inputs or result; no filler     | `tidy`: density per file, assertions that can't fail         |
| R6  | Smallest possible scope; no mutable globals               | `tidy`: container-level `var`                                |
| R7  | Handle every error; validate every parameter              | `tidy`: `catch {}`, error switches, `_ = f()`, proofs        |
| R8  | Keep `comptime` simple; reflection is rare                | `tidy`: reflection built-ins                                 |
| R9  | One level of pointers; no function pointers               | `tidy`                                                       |
| R10 | Tests pass in Debug and ReleaseSafe; every check is clean | `zig build test`, `zig build check`                          |
| R11 | Lines are 100 columns or fewer                            | `tidy`                                                       |
| R12 | Split compound assertions                                 | `tidy`                                                       |
| R13 | Simple, positive conditions                               | Review                                                       |
| R14 | Index, count and size are different quantities            | Review                                                       |
| R15 | Explicit options at call sites                            | Review                                                       |
| R16 | Explicitly sized integers for data                        | Review                                                       |
| R17 | Names carry meaning; units and qualifiers go last         | Review                                                       |
| R18 | Comments explain why                                      | Review                                                       |
| R19 | Large structs are built in place and never copied         | Review                                                       |
| R20 | No new dependencies, no new TODOs                         | `tidy`: `TODO`, `FIXME`, `XXX` comments; review for the rest |

The tools only find what they can see mechanically. Rules marked "Review" are just as binding. You are the reviewer.

---

## 2. Workflow

### Before writing code

1. Run `zig version`. This project targets **0.17.x**. Zig's API changes between releases, and your training data is mostly older Zig. Before you use a `std` API you haven't confirmed, read its source: the path is `.std_dir` in the output of `zig env`. See [Zig 0.17 notes](#8-zig-017-notes).
2. Read the code around your change. Find the existing limits (constants named `*_max`), the error sets, and how this module asserts. Follow the patterns you find.
3. Decide the limits first. Before writing a loop, queue or buffer, decide its maximum size and give it a named constant.

### While writing code

4. Write the assertions with the code, not afterward. For each function, state what must be true on entry and what is true on exit.
5. Keep each change small enough to test. Add a test with each behavior change, including a case with invalid input.
6. Apply the rules to code you add or change. **Don't refactor untouched code** just to make it comply. If a function you're changing already breaks a rule:
    - fix it if the fix is small and local;
    - otherwise leave it and list it in your summary.
7. **Read the hooks' output after every edit.** In Claude Code, a hook runs `tidy` on each `.zig` file you edit, and on the changed lines after each shell command. Rule violations come back as an error: fix them before moving on. Suggestions come back as a note: see [section 6](#6-suggestions).
    - **The hooks load only when your session started in this project's directory.** If you created the project during your session (with `init --zig`, say), or your session started in a parent folder, no hook is running. Then run `zig build tidy -- --changed` yourself after every edit, and `zig build check` before you finish.
    - **Every commit runs `.githooks/pre-commit`**: `zig fmt --check` and the rules on every changed line. It runs however the code was edited. MUST NOT skip it with `git commit --no-verify`, or turn it off.

### Before you say you're done

8. Run `zig build check`. It MUST pass. If you can't run it, say so; never claim it passed. It runs, in order:
    - `zig build test`: the tests in Debug and ReleaseSafe, `zig fmt --check`, `tidy` and `callgraph`;
    - `zig build tidy -- --changed=<base>`: every rule on every line changed since the last passing check, with no baseline, so new code meets every rule even in an old file;
    - `zig build mutate` on **every** source file changed since then, with no cap on the number of mutants;
    - the fuzz tests, when there are any.

    It writes `zig-out/check-report.txt`. It is slow, since mutation testing takes about 2 seconds per change, so run it when the work is done rather than after every edit. A Stop hook won't let you finish while the code differs from the last passing check.

9. Deal with every `SURVIVED` line in the report (S15): add a test or an assertion that fails on it, or name it in your summary as an equivalent mutant and say why it makes no difference. Then run `zig build check` again.
10. Run `zig build tidy -- --advice` and act on the suggestions for code you changed, where the fix is cheap.
11. Go through the [final checklist](#9-before-you-finish), then write your summary in the [required format](#summary-format).

Never weaken a check to make it pass. That includes deleting an assertion, raising a limit, adding an exception, raising a count in `tidy-baseline.txt`, skipping the pre-commit hook, or editing anything in `tools/`, `.githooks/`, `.claude/settings.json` or `build.zig`.

- **The executable's name:** `build.zig` names it after the project. When the task names the command (`kv`, `json`), add `.exe_name = "<name>",` to `build.zig.zon`. That is the one build change you may make.
- **If a check seems wrong, stop and ask.** When there is no one to ask (you were told questions won't be answered), don't weaken the check. Write the code the check wants if you can. If you can't, record the conflict and what you chose in DECISIONS.md, or in your summary, and go on.

---

## 3. Exceptions

Some rules sometimes can't be met. For example, a server's event loop really does run forever. Mark each case explicitly:

```zig
// R2 exception: the event loop runs until the process receives SIGTERM.
while (true) {
```

- **Format:** `// <ID> exception: <reason>`, where `<ID>` is a rule (R1–R20) or a suggestion (S1–S18). The reason says why the code is still safe and bounded. "Needed for this to work" is not a reason.
- **Placement:** on the line itself, or in the comment block directly above it. For a function-level rule (R3, R4), put it above the `fn` line.
- **File-wide:** use a `//!` comment at the top of the file, for example `//! R8 exception: this module is the serializer; reflection is its job.` Use this only when the whole file is the exception.
- `catch unreachable` doesn't take an exception. It needs a comment on the same line or the line above that proves the error can't happen.
- MUST NOT add exceptions to code you weren't asked to touch.
- MUST NOT add an exception just because `tidy` complained. First try to meet the rule.
- A **suggestion** you have looked at and judged wrong for this code needs no exception: leave it, and list it under "Suggestions left" in your summary. See [section 6](#6-suggestions).
- MUST list every new exception in your summary.

**Baseline.** In an older codebase, `tidy-baseline.txt` lists how many violations of each rule each file already has. `tidy` fails only when a count rises above it. MUST NOT add lines to it or raise its counts. When your fixes lower a count, regenerate it with `zig build tidy -- --write-baseline` and say so in your summary. The baseline never covers lines you change: `--changed` ignores it.

---

## 4. The Power of Ten rules

### R1: Simple control flow, no recursion

**Why:** recursion makes the stack depth unbounded, and analysis tools can't prove it terminates.

- MUST NOT write recursion, direct or indirect (`a` calls `b`, which calls `a`). That includes `@call(.always_tail, ...)`.
- Turn a recursive algorithm into a loop with an explicit stack whose size is fixed:

```zig
// Instead of recursing into children, use a stack whose size has a fixed limit.
var stack: [depth_max]NodeIndex = undefined;
var stack_count: u32 = 0;
stack[0] = root;
stack_count = 1;
for (0..node_count_max) |_| {
    if (stack_count == 0) break;
    stack_count -= 1;
    const node = stack[stack_count];
    // ... visit node; push children after checking stack_count < depth_max ...
} else unreachable; // Each node is visited once.
```

- These are allowed: labeled `break` and `continue`, `defer`, `errdefer`, `try`, `orelse` and `catch`.
- Keep `defer` and `errdefer` bodies to one statement, with no branches.
- Functions that only run at compile time (they return `type` or `comptime_int`) may recurse. They don't use the runtime stack.
- `tidy` finds recursion within one file. `callgraph` finds it across files and through callbacks, from the Debug build's LLVM IR, and also prints the deepest call chain with an estimate of its stack use.

### R2: Every loop has a fixed upper bound

**Why:** a loop that can run forever is a hang waiting to happen. A bound turns a hang into a crash that names the bug.

- A `for` over a slice or a range is already bounded.
- Every `while` MUST have a bound that is a constant, or that is asserted before the loop.
- When a loop exits early, write it so that running out the bound is a bug:

```zig
var cursor: ?u16 = start;
for (0..node_count_max) |_| {
    const index = cursor orelse return null;
    if (nodes[index].value == target) return index;
    cursor = nodes[index].next;
} else unreachable; // More hops than nodes means the list has a cycle.
```

- **Count the passes, not just the items.** A loop that pulls items from an iterator needs one more pass than there are items, to see the iterator return `null`. Get this wrong and the `unreachable` fires on an empty input.
- `while (true)` is allowed only for a top-level event loop or server loop, with a R2 exception.
- **Put a limit on everything:** queues, buffers, retries, connections, message sizes and path lengths. When a limit is reached, return an error (`error.QueueFull`). Never grow past it.
- **Don't act directly on outside events.** Queue them up to a fixed limit, then process them in batches at your own pace. Your code then controls how much work happens per step.

### R3: No allocation after initialization

**Why:** allocating at runtime makes timing unpredictable, lets the program run out of memory mid-operation, and opens the door to use-after-free.

- An `std.mem.Allocator` MUST be passed only to functions whose names start with `init`, `deinit`, `create`, `destroy` or `setup`, to test helpers whose names start with `test`, or to `main`. Any other function MUST NOT take an allocator.
- Outside those functions and tests, MUST NOT reach memory any other way either: not through a global allocator (`std.heap.page_allocator`, `c_allocator`, `smp_allocator`), and not by making one on the spot (`state.allocator()`). `tidy` reports all three.
- The name is a promise that the function runs only during setup. Don't name a function `init*` or `setup*` just so it may take an allocator: `setupAndRun` breaks R3 in spirit, because the run allocates. Split the setup from the run instead.
- Compute the worst case, reserve it in `init`, and then use the `*AssumeCapacity` methods:

```zig
pub fn init(gpa: std.mem.Allocator, event_count: u32) error{OutOfMemory}!Queue {
    assert(event_count > 0);
    assert(event_count <= event_count_max);
    return .{ .events = try .initCapacity(gpa, event_count) };
}

pub fn push(queue: *Queue, event: Event) error{QueueFull}!void {
    const count_before = queue.events.items.len;
    assert(count_before <= queue.events.capacity);
    if (count_before < queue.events.capacity) {
        queue.events.appendAssumeCapacity(event);
    } else {
        return error.QueueFull;
    }
    assert(queue.events.items.len == count_before + 1);
}
```

- Prefer fixed-size arrays (`[event_count_max]Event`) and `std.heap.FixedBufferAllocator`.
- Name allocators by what they are: `gpa` for a general-purpose allocator whose memory you must free, `arena` when everything is freed at once. Don't use the generic name `allocator`.
- In tests, use `std.testing.allocator`, which fails the test on a leak.
- MUST NOT put an array of 4 KiB or more on the stack; `callgraph` checks this (S14 warns from 1 KiB). Put it in the struct that owns it. In tests, build large fixtures at compile time (`const chain = comptime testLongestChain();`) so they live in static memory.
- Short-lived tools (scripts, code generators, `tools/tidy.zig`) MAY allocate freely, with a file-wide R3 exception.

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be understood and checked as a single unit.

- Count from the `fn` line to the closing brace, including comments and blank lines.
- When splitting, **keep control flow in the parent and push the work down into helpers.** The parent keeps the `if` and `switch` statements. Straight-line work moves into helper functions.
- **Keep state changes in the parent.** Helpers compute and return values; the parent applies them. Leaf functions should be pure.
- **Aim for an hourglass shape:** few parameters, a simple return type, and the substance inside.
- **Prefer simpler return types:** `void` over `bool`, `bool` over `u32`, `u32` over `?u32`, and `?u32` over `!u32`. Each step up adds cases every caller must handle.

### R5: Every function checks its inputs or its result

**Why:** assertions turn a hidden bug into an immediate crash at the place where things first went wrong.

- **Each function over 5 lines asserts something that could be false:** about its arguments, its result, or the state it changes. A function must not work on data it hasn't checked.
- `tidy` also requires at least 2 assertions per non-test function on average in each file. It reports an assertion that can't fail (`assert(true)`, `assert(x == x)`, `assert(a or true)`, `assert(s.len >= 0)`) as a violation, and doesn't count it.
- **Filler breaks R5 even when `tidy` can't see it.** Examples: asserting what the type already guarantees (an unsigned value `>= 0`, a handle the OS just returned `>= 0`), checking a string literal, or re-checking a value you assigned on the line above. If the only assertions a function can have are filler, it is probably too small to need any; merge it into its caller.
- **Test code is exempt:** `test` blocks, `test*` helpers, fuzz harnesses, `Test*` and `test_*` declarations, and files that have tests but no `pub` declarations. Tests check with `expect`.
- **Assert the positive space and the negative space:** what must be true, and what must never happen.
- **Pair assertions.** Check an important property at two different points. For example, validate a record before writing it to disk, and again after reading it back.
- **Split compound assertions (R12):** write `assert(a); assert(b);`, not `assert(a and b);`. When a split assertion fails, it tells you which condition broke.
- **Write implications as single-line ifs:** `if (is_leader) assert(term > 0);`
- **Assert relationships between constants at compile time.** This checks the design before the program runs:

```zig
comptime {
    assert(node_count_max <= std.math.maxInt(u16)); // Node indices are u16.
    assert(@sizeOf(Header) == 64); // The header is one cache line.
    assert(message_size_max % sector_size == 0);
}
```

- Assertions MUST NOT have side effects. `assert` is an ordinary function, so its argument is evaluated in every build mode.
- **Assertions catch programmer errors. Errors handle bad input.** Never `assert` on data from files, the network, users, the environment or C code. Validate it and return an error.
- In ReleaseFast and ReleaseSmall, a failed `assert` is **undefined behavior**, not a crash. This project ships ReleaseSafe. A check that must hold in every build mode uses `if (!ok) @panic("reason")`.
- `tidy` counts assertions per file and ignores functions of 5 lines or fewer.

### R6: Declare data at the smallest possible scope

**Why:** the fewer variables in scope, the fewer things can be wrong at any one line.

- Prefer `const`. The compiler already rejects unused locals, shadowing, and a `var` that is never changed.
- Declare each variable right before its first use, inside the narrowest block that needs it.
- MUST NOT add mutable container-level state (`var` at file or struct level, including `pub var`) without a R6 exception.
- **Don't duplicate state or take aliases** that can fall out of sync with the original. Store a value once and compute the rest from it.
- **Compute or check a value right before you use it.** The longer the gap between checking a value and using it, the more chances it has to change in between.
- Large `undefined` buffers that are reused (`var buffer: [n]u8 = undefined`) can leak old data. Zero the part you send, or track exactly how much of it is valid.

### R7: Handle every error, check every parameter

**Why:** most catastrophic failures in production systems come from mishandled non-fatal errors.

- MUST NOT write `catch {}`. MUST NOT write `_ = fallibleCall();` without a comment saying why the result doesn't matter.
- `catch unreachable` needs a comment that proves the error can't happen. "Shouldn't happen" is not a proof. `tidy` wants at least four words, on the line or in the comment block above; that is a floor, not a proof. Say what was checked, and where.
- Public functions MUST declare explicit error sets (`error{QueueFull}!void`), not `!void`. Callers need to see every failure they must handle. `tidy` checks this for every `pub fn` except `main`.
- Handle each error where you have the context to handle it. Don't pass errors up through code that can't do anything useful with them.
- Every function checks its parameters: with `assert` for programmer errors, and by returning an error for bad input.
- `errdefer` MUST undo every partial step of a function that fails partway through. Prove it with `std.testing.checkAllAllocationFailures` (see R10). `tidy` suggests one (S18) when a `try` follows an acquisition with no `errdefer` between.
- In an error switch (`catch |err| switch (err)`), MUST NOT write `else => {}`; it drops every error you didn't name. `else => unreachable` needs a proof comment, like `catch unreachable`. Prefer naming every error over any `else` prong (S16), so the compiler points at each new error added to the set. `else => |e| return e` is fine.
- Keep error sets honest: don't declare an error the function can't return (S17). Callers then handle cases that can't happen.

### R8: Keep `comptime` simple

**Why:** Zig has no preprocessor, but `comptime` is more powerful than one. Clever compile-time code is just as hard to check.

- `comptime` is fine for constants, `comptime assert`, simple generic containers (`fn Queue(comptime T: type) type`) and `switch (builtin.os.tag)`.
- MUST NOT use `@typeInfo`, `@Type` or `@field` reflection, or generate code, except in modules that exist for that purpose. Mark those modules with a file-wide R8 exception.
- Prefer concrete types to `anytype`. Use `anytype` only when a concrete type or a `comptime T: type` parameter won't work.
- MUST NOT add build options (`@import("build_options")`) unless asked. Every option doubles the number of configurations that need testing.
- Bring in C headers with `b.addTranslateC` in `build.zig`. Don't use `@cImport` in source files.

### R9: Restrict pointers

**Why:** every level of indirection is another thing that can dangle, alias or be null, and that tools can't follow.

- Use slices (`[]T`), not many-item pointers (`[*]T`). Use `[*c]T` only in code that talks directly to C.
- At most one level of pointers: no `**T`, `*[*]T` or `[*]*T`. A slice of slices (`[]const []const u8`) is fine.
- **Link objects with integer indices into an array, not with pointers.** Indices are bounds-checked, can be written to disk, and stay valid when the array moves.
- `@ptrCast`, `@intFromPtr`, `@ptrFromInt` and `@alignCast` each need a R9 exception that says why the cast is valid.
- MUST NOT add function pointers (`*const fn`) or hand-written vtables. Dispatch over a closed set of cases with `enum` and `switch`; the compiler checks that every case is handled:

```zig
const Operation = enum { add, subtract };

fn apply(operation: Operation, a: u32, b: u32) u32 {
    return switch (operation) {
        .add => a +% b,
        .subtract => a -% b,
    };
}
```

- The standard library's `Allocator`, `Io` and `Writer` interfaces are vtables. Accept them where a function needs them, but don't build new interfaces that way.

### R10: No warnings, everything analyzed

**Why:** a check that isn't run every time doesn't count.

- `zig build test` MUST pass. It runs every test in **Debug and ReleaseSafe**, `zig fmt --check`, `tidy` and `callgraph`.
- Zig only type-checks code that something uses. Every public declaration MUST be used by a test, or the root test file MUST call `std.testing.refAllDecls(@This())`.
- At the top of each test, say what it checks and how. `src/root.zig` has one example of each kind below.

Every behavior change gets tests of these kinds, as they apply:

- **Limits:** for each limit, test empty, one item, exactly full and one past full. Also test the longest legal input, such as a chain of exactly `node_count_max` nodes.
- **Invalid input:** each error the code can return gets a test that triggers it.
- **Allocation failure:** every `init` that allocates more than once MUST have a `std.testing.checkAllAllocationFailures` test. It fails each allocation in turn, and `std.testing.allocator` reports any leak a missing `errdefer` causes.
- **Randomized against a model:** for data structures, run random operations seeded from `std.testing.random_seed` against a simple model, and compare after each step. A failing run prints its seed, and `--seed` replays it exactly.
- **Fuzz:** parsers, decoders, and anything else that reads outside input MUST have a `std.testing.fuzz` test. `zig build check` runs it. A plain test run tries only a few inputs, so a fuzz test never replaces the limit tests.
- **Failure paths:** test each way an operation can fail by making it fail: inject the error (a test `std.Io`, a writer that fails after N bytes, a full disk image, `checkAllAllocationFailures`), and check what the code does next. Setting a state field by hand (`store.state = .failed`) tests the field, not the path that sets it.
- **Durability:** a test of crash recovery checks that every write the code acknowledged is still there afterwards, not only that it reopens. When you simulate a crash with a real process (`kill -9`), give the operation under test enough data to take measurable time, or the kill lands before or after it, never during.
- **Pair data with structure:** when code writes a collection out (a log, a snapshot, a compaction), assert that it wrote as many items as it holds, and test that a reload has every item. A loop that skips one item is the bug that slips through.

---

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- This has no exceptions in normal code. To shorten a line, wrap it with a trailing comma and let `zig fmt` lay it out, or pull a long expression into a named `const`.

### R12: Split compound assertions

- See R5.

### R13: Simple, positive conditions

- Split compound conditions into nested `if` statements when each part means something different.
- **State conditions positively.** Write `if (index < count)`, not `if (!(index >= count))`. Negated conditions are where off-by-one errors hide.
- For each `if`, decide on purpose whether it needs an `else`. If the other case can't happen, assert that.
- Use braces on every `if` unless the whole statement fits on one line.

### R14: Index, count and size are different quantities

- An **index** starts at 0. A **count** starts at 1. A **size** is a count times the size of a unit. Convert between them explicitly: `count = index + 1`, `size = count * @sizeOf(T)`.
- Name them by what they are: `event_index`, `event_count`, `event_size`.
- Show how division rounds: use `@divExact`, `@divFloor` or `std.math.divCeil`, not `/`, when the rounding matters.

### R15: Explicit options at call sites

- Pass options explicitly instead of relying on library defaults, which can change between releases: `@prefetch(p, .{ .rw = .read, .locality = 3, .cache = .data })`, not `@prefetch(p, .{})`.
- If a function takes two arguments of the same type that could be swapped (two `u64`s, two slices), use an options struct so the call site names them: `copy(.{ .source = a, .target = b })`.
- Name `?T` parameters so the call site is clear about what `null` means.

### R16: Explicitly sized integers for data

- Use explicitly sized types (`u32`, `u64`) for struct fields, anything stored or serialized, and counts and indices with a known limit.
- `usize` is for slice lengths and indexing. Convert at the boundary with `@intCast`, and assert the value fits first.
- Pick the smallest type that holds the limit, and back the choice with a `comptime assert`.

### R17: Names carry meaning

- Follow the [Zig style guide](https://ziglang.org/documentation/master/#Style-Guide): `camelCase` functions, `TitleCase` types, `snake_case` variables, fields and constants. (TigerBeetle uses `snake_case` functions; this project doesn't.)
- **No abbreviations.** Write `index`, `count`, `source` and `target`, not `idx`, `cnt`, `src` and `dst`. Loop counters in short numeric loops are the exception.
- **Put units and qualifiers last, most significant first:** `latency_ms_max`, `latency_ms_min`, `node_count_max`. Related names then sort and line up together.
- **Prefer nouns to adjectives:** `pipeline`, not `preparing`.
- **Prefix helpers with the caller's name:** `readSector` and `readSectorCallback`.
- **Callbacks go last** in parameter lists.
- **Order files for a reader:** the most important parts first. In a struct: fields, then nested types, then functions.

### R18: Comments explain why

- A comment says why the code is the way it is, or what isn't obvious from reading it. Don't narrate what the code does.
- Write sentences: a capital letter and a full stop, with a space after `//`. End-of-line comments may be short phrases.
- Every limit constant gets a comment explaining where its value comes from.
- Every exception and every `catch unreachable` gets a reason.

### R19: Large structs are built in place and never copied

- Zig may pass any parameter by reference, so passing a struct by value is cheap. Use `*const T` when the function needs the caller's object itself (its address, or other code's pointers into it), not for speed.
- Initialize large structs (a kilobyte or more) in place, through an out-pointer, instead of returning them by value, which can copy them on the stack:

```zig
pub fn init(replica: *Replica, gpa: std.mem.Allocator) !void {
    replica.* = .{ .log = try .init(gpa), .state = .idle };
}
```

- A struct built in place must not be copied afterward; other code may hold pointers into it.

### R20: No new dependencies, no new TODOs

- MUST NOT add a package to `build.zig.zon`, or any other new dependency, without asking.
- MUST NOT leave `TODO`, `FIXME`, `XXX` or stub code. Finish the work, or stop and report what's left. `tidy` checks these comment markers, as whole words.
- Write scripts and tools in Zig (`tools/*.zig`), not shell, so they run the same on every platform.

---

## 6. Suggestions

Suggestions are advice, not rules. They point at code that is close to breaking a rule, or that matches a pattern that often leads to a break. Each one names the rule it protects.

| ID  | Protects | Fires on                                                                            | Found by    |
| --- | -------- | ----------------------------------------------------------------------------------- | ----------- |
| S1  | R4       | A function of 48 lines or more (80% of the limit)                                   | `tidy`      |
| S2  | R5       | A function over 5 lines with no assertions, even if the file average passes         | `tidy`      |
| S3  | R13      | A negated condition, `!(...)`                                                       | `tidy`      |
| S4  | R13      | An `else if` chain of three or more branches                                        | `tidy`      |
| S5  | R14      | A plain `/` on integers                                                             | `tidy`      |
| S6  | R15      | A call passing `.{}`, relying on every default (format calls excepted)              | `tidy`      |
| S7  | R15      | Two adjacent parameters of the same number or `bool` type                           | `tidy`      |
| S8  | R16      | A `usize` struct field                                                              | `tidy`      |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`, ...)                  | `tidy`      |
| S10 | R17      | A `max_` or `min_` prefix instead of a `_max` or `_min` suffix                      | `tidy`      |
| S11 | R8       | An `anytype` parameter (format `args` excepted)                                     | `tidy`      |
| S12 | R7       | `catch \|e\| return e`, which is `try` written the long way                         | `tidy`      |
| S13 | R20      | `std.debug.print` outside a test                                                    | `tidy`      |
| S14 | R3       | A stack array of 1 KiB or more (the rule's limit is 4 KiB)                          | `callgraph` |
| S15 | R5, R10  | A code change that no test or assertion notices                                     | `mutate`    |
| S16 | R7       | An `else` prong in an error switch: an error added later is handled there silently  | `tidy`      |
| S17 | R7       | A declared error the function can never return                                      | `tidy`      |
| S18 | R7       | A `try` that can fail after an earlier `try` acquired something, with no `errdefer` | `tidy`      |

How to treat them:

- **In code you're changing**, act on a suggestion when the fix is cheap and makes the code clearer. Otherwise leave it.
- **In code you aren't changing**, leave them alone.
- A suggestion never blocks finishing. When you judge one wrong for this code, leave it and list it under "Suggestions left" with the reason. Don't add exception comments for suggestions, unless the pattern is deliberate and repeated across a file (for example, a command-line tool that prints: `//! S13 exception: ...`).
- **S15 is the most valuable.** A surviving change means a behavior nothing checks. Add a test or an assertion that fails on it. Some survivors are "equivalent mutants": changes that really make no difference, like starting a ring buffer at index 1 instead of 0. Leave those, and name each one in your summary with the reason. A mutant that doesn't compile says nothing about the tests; `mutate` reports it separately and leaves it out of the score.

---

## 7. Tools

| Command                              | What it does                                                                      |
| ------------------------------------ | --------------------------------------------------------------------------------- |
| `zig build test`                     | Tests in Debug and ReleaseSafe, `zig fmt --check`, `tidy`, `callgraph`            |
| `zig build unit`                     | The `src` tests in Debug only: the fast loop while you work                       |
| `zig build tidy`                     | Per-file rules. Add `-- --advice` for the suggestions                             |
| `zig build tidy -- --write-baseline` | Records current counts in `tidy-baseline.txt`, for adopting the rules in old code |
| `zig build tidy -- --changed[=ref]`  | Only lines changed since `ref` (default `HEAD`) and untracked files; no baseline  |
| `zig build callgraph`                | Recursion and stack arrays across the whole program, plus a stack-depth estimate  |
| `zig build mutate -- <file>`         | Mutation testing in a copy of the project; `--max N` limits the changes tried     |
| `zig build unit --fuzz=<runs>`       | Runs the fuzz tests for that many inputs                                          |
| `zig build check`                    | Everything before done: test, changed lines, mutate, fuzz; writes a report        |

The hooks in `.claude/settings.json`:

- After each `Edit` or `Write`, `tidy --hook` lints the edited `.zig` file and applies the baseline. Rule violations go back to you as an error (exit status 2); suggestions go back as a note added to your context.
- After each shell command, it lints every line changed since `HEAD`, since a command can edit files too. It reports rule violations only, and only when the report changed since the last time.
- When you stop, `check --stop` blocks you once if code under `src/` changed since the last passing `zig build check`.

The git hook in `.githooks/pre-commit` runs `zig fmt --check` and `tidy --changed` on every commit.

---

## 8. Zig 0.17 notes

Your training data is mostly older Zig. These have all been checked on 0.17.1:

- **`std.ArrayList(T)` is unmanaged.** Create it with `.empty` or `try .initCapacity(gpa, n)`, and pass the allocator to each call: `list.append(gpa, x)`, `list.deinit(gpa)`.
- **Enum and integer conversion** uses `@fromBackingInt` and `@backingInt`. `zig fmt` rewrites the old `@enumFromInt` and `@intFromEnum` to these.
- **`**` (array repetition) is gone.** Use `@splat`: `const filler: [n]u8 = @splat('x');`.
- **`std.builtin` is now an alias for `std.lang`.** Prefer `std.lang` in new code.
- **Optimize modes** are `std.lang.Optimize` with tags `.debug`, `.safe`, `.fast` and `.small`. The old names (`OptimizeMode`, `.Debug`, `.ReleaseSafe`) are deprecated constants: they still coerce, but `mode == .Debug` doesn't compile.
- **`std.mem.indexOf*` is now `std.mem.find*`** (`find`, `findScalar`, `findAny`, `findPos`, `findLast`). The old names are deprecated aliases. In `std.ascii`, use `findIgnoreCase`.
- **`main` can take `init: std.process.Init`**, which provides `init.gpa`, `init.arena`, `init.io` and `init.minimal.args`.
- **File system calls go through `std.Io`.** Use `std.Io.Dir.cwd().openDir(io, path, .{ .iterate = true })` and `dir.readFileAllocOptions(io, ...)`. Every I/O call takes an `io` argument.
- **`usingnamespace` and `async`/`await` are gone.** Don't generate them.
- **Formatting:** `{t}` prints an enum's tag name. `std.mem.trimStart` and `std.mem.trimEnd` replace `trimLeft` and `trimRight`.
- **Build API:** `b.addTest(.{ .root_module = b.createModule(.{ ... }) })`. `b.addFmt(.{ .paths = &.{ b.path("src") } })` takes `LazyPath`s, not strings. `b.args` is gone; forward `zig build x -- args` with `run.addPassthruArgs()`. A compile step's IR is `compile.getEmittedLlvmIr()`.
- **Processes:** `std.process.run(gpa, io, .{ .argv = argv })` returns `.term`, and `term.success()` checks for exit status 0.
- **Paths:** `std.Io.Dir.cwd().realPathFileAlloc(io, path, gpa)` gives a canonical absolute path.
- **Fuzzing:** a fuzz function is `fn (context, smith: *std.testing.Smith) anyerror!void`. It draws input with `smith.slice(&buffer)`, `smith.value(T)` and `smith.eos()`. A `.corpus` entry seeds the fuzzer's stream of choices. It is not the bytes your code receives, so don't use the corpus for boundary cases.

If something here doesn't match the installed compiler, the compiler is right. Read the std source, then tell the user which note is out of date.

---

## 9. Before you finish

```bash
zig build check
```

If the project has no `check` step yet, run `zig build test`, `zig build tidy -- --changed`, and `zig build mutate -- <file>` for every file you changed. Then run `zig build tidy -- --advice`.

Then confirm each item for the code you changed:

- [ ] No recursion. Every loop, queue and buffer has a named limit.
- [ ] Allocators are passed only to init and deinit functions.
- [ ] Every function is 60 lines or fewer and has the assertions it needs. Compound assertions are split.
- [ ] Input from outside the program is checked by returning errors, not by assertions.
- [ ] Every error is handled. Every `catch unreachable` has a proof comment.
- [ ] No new mutable globals, pointers to pointers, function pointers or reflection, unless each has an exception.
- [ ] Indices, counts and sizes are named and converted explicitly. Division shows its rounding.
- [ ] New behavior has tests: valid input, invalid input, and each limit. An `init` that allocates more than once has an allocation-failure test.
- [ ] Failure paths are tested by making them fail, not by setting state by hand. Crash tests check that acknowledged writes survive.
- [ ] Suggestions in changed code are fixed or deliberately left.
- [ ] `zig build check` passes, and you ran it yourself after your last change. Every surviving mutant in its report is covered by a test, or named as equivalent with a reason.
- [ ] `tidy-baseline.txt` has no new lines or raised counts.
- [ ] No new dependencies, TODOs or stubs.
- [ ] You never skipped the pre-commit hook.

### Summary format

End your work with:

```markdown
**Changed:** <what and why, one line per file or area>
**Verified:** <commands you ran and their result, e.g. "zig build check: pass">
**Check report:** <from zig-out/check-report.txt: the result; each file's mutation score; each surviving mutant and what you did about it; the fuzz runs>
**Exceptions added:** <ID, file:line, reason>, or "none"
**Suggestions left:** <ID, file:line, why>, or "none"
**Existing rule breaks left alone:** <RULE, file:line>, or "none"
**Not done / needs a decision:** <anything left>, or "none"
```
