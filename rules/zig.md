## Workflow

### Before writing code

<!-- first -->

- Run `zig version`: this project targets **0.17.x**. Your training data is mostly older Zig, so read the std source (`.std_dir` in `zig env`) before using an API you haven't confirmed. See the [Zig notes](#9-zig-notes).

### Never weaken a check

- The one build change you may make: when the task names the command (`kv`), add `.exe_name = "kv",` to `build.zig.zon`.

### R1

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

### R2

- A `while` that doesn't count (`while (i < n) : (i += 1)`) or go through an iterator says what ends it, in a comment or an assertion on the line above (S26).

```zig
var cursor: ?u16 = start;
for (0..node_count_max) |_| {
    const index = cursor orelse return null;
    if (nodes[index].value == target) return index;
    cursor = nodes[index].next;
} else unreachable; // More hops than nodes means the list has a cycle.
```

### R3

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

- In tests, build large fixtures at compile time (`const chain = comptime testLongestChain();`), not on the stack. <!-- detail -->

### R4

- A function that returns a type counts without the functions inside that type, which each count on their own. <!-- detail -->
- Simpler return types, in order: `void`, `bool`, `u32`, `?u32`, `!u32`. <!-- detail -->

### R5

- `std.debug.assert(x)` is `if (!x) unreachable`: a panic in Debug and ReleaseSafe, but **undefined behavior in ReleaseFast and ReleaseSmall**. Ship ReleaseSafe. A check that must hold in every mode is `if (!ok) @panic("why")`.
- Its argument is evaluated in every mode. <!-- detail -->
- Test code: `test` blocks, `test*` helpers, fuzz harnesses, `Test*` and `test_*` declarations, and files with tests but no `pub` declarations.

```zig
comptime {
    assert(node_count_max <= std.math.maxInt(u16)); // Node indices are u16.
    assert(@sizeOf(Header) == 64); // One cache line.
}
```

### R6

- The compiler rejects unused locals, shadowing and a never-mutated `var`. Mutable global state is a container-level `var`.

### R7

- No `catch {}`, no `else => {}` in an error switch, and no `error.X => {}` or `_ = fallible();` without a comment.
- `catch unreachable`, `orelse unreachable` and `else => unreachable` need a proof comment. So do `.?` and any other `unreachable` (S27); for `.?`, a null check on that line or the one above is enough.
- Every `pub fn` except `main` returns an explicit error set: `error{QueueFull}!void`, not `!void`.
- `catch 0`, or any other plain value, needs a comment saying why the value is right.
- `else => |e| return e` is fine; naming every error is better.
- Prove `errdefer` cleanup with `std.testing.checkAllAllocationFailures`.

### R8

- Reflection is `@typeInfo`, `@Type`, `@field`, `@hasField`, `@hasDecl` and, outside tests, `@typeName`. Prefer a concrete type or `comptime T: type` to `anytype` (S11).
- No `@import("build_options")` unless asked. Translate C with `b.addTranslateC`, not `@cImport`.

### R9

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

### R10

- `{{check}}` runs `zig build test`, and again with `-Doptimize=ReleaseSafe` when the build offers that option. A build that picks its own modes must test ReleaseSafe in its own test step.
- Zig compiles only what is used: the root test calls `std.testing.refAllDecls(@This())`. A file that nothing imports never runs its tests.
- A named test has something that can fail: a `try`, or a call whose name has `expect`, `check`, `assert`, `verify` or `fuzz` in it.
- `SkipZigTest` and `@setRuntimeSafety(false)` need an R10 exception.
- Allocation failure: `std.testing.checkAllAllocationFailures` with `std.testing.allocator`. Model tests seed from `std.testing.random_seed` (`--seed` replays). Fuzz tests use `std.testing.fuzz`. Inject failures with a test `std.Io` or a writer that fails after N bytes.

### R11

- Wrap with a trailing comma and let `zig fmt` lay it out.

### R14

- `@divExact`, `@divFloor` or `std.math.divCeil` instead of `/` when rounding matters (S5).

### R15

- `@prefetch(p, .{ .rw = .read, .locality = 3, .cache = .data })`, not `@prefetch(p, .{})`. Name a `?T` parameter so the call site shows what `null` means.

### R16

- Convert `usize` at the boundary with `@intCast`, after asserting the value fits.

### R17

- `camelCase` functions, `TitleCase` types, `snake_case` everything else. In a struct: fields, then types, then functions.

### R19

- Passing by value is cheap: Zig may pass by reference. Take `*const T` when you need the object's address, not for speed. <!-- detail -->

```zig
pub fn init(replica: *Replica, gpa: std.mem.Allocator) !void {
    replica.* = .{ .log = try .init(gpa), .state = .idle };
}
```

### R22

- A slice carries its length. `[*:0]const u8` is for C; convert with `std.mem.span` at the boundary.

### R24

- Put `defer x.deinit(gpa);` or `errdefer` on the line after the acquisition. `deinit` takes the allocator `init` took.

### R25

- `std.atomic.Value(T)` takes the ordering on each operation. Guard everything else with a `std.Io.Mutex`.

## Tools

| Command                                 | What it does                                                                                  |
| --------------------------------------- | --------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules. `--advice` adds suggestions; `--changed[=ref]` only changed lines                  |
| `guardian check`                        | Tests in Debug and ReleaseSafe, changed lines, call graph, mutants, fuzzing                   |
| `guardian callgraph`                    | Recursion across files, stack arrays, and the most stack each entry point can use             |
| `guardian mutate [--changed] [file...]` | Mutation testing, in parallel copies of the project; `--changed` keeps only changed functions |
| `guardian fuzz [--runs n]`              | The fuzz tests, for `n` inputs each (default 100,000)                                         |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                               |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                             |
| `zig build test`                        | The project's own tests: the fast loop while you work                                         |

- `guardian check` takes seconds to a few minutes, so run it when the work is done. It prints its progress, also in `.guardian/progress.txt`, and writes `.guardian/check-report.txt`.
- A check that was stopped reports `INCOMPLETE`, which is no pass; run it again and it picks up where it was.
- guardian's hooks lint each file you edit, lint changed lines after shell commands and at each commit, and stop you once when you finish without a passing check.

The call graph comes from the compiler's LLVM IR for `zig test src/root.zig` (or `src/main.zig`). It needs no build changes, but it can't see modules that only `build.zig` provides; then `guardian check` says it skipped the call graph. <!-- detail -->

## Zig notes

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
