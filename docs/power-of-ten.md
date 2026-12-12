# The Power of Ten, for Zig 0.17

Gerard Holzmann's [_Power of Ten_](https://spinroot.com/gerard/pdf/P10.pdf) (NASA/JPL, 2006) is ten rules for code that has to be checkable by tools and by people. They were written for C. Zig already enforces a few of them, makes a few easier, and needs discipline for the rest.

For a full Zig style built on these rules, see TigerBeetle's [TIGER_STYLE.md](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md).

| #   | Rule                                             | In Zig                                                                 |
| --- | ------------------------------------------------ | ---------------------------------------------------------------------- |
| 1   | Simple control flow, no recursion                | No `goto` or `setjmp` in the language. You must ban recursion yourself |
| 2   | Fixed upper bound on every loop                  | `for (0..max) \|_\| {...} else unreachable`                            |
| 3   | No heap allocation after init                    | Allocators are explicit, so this is easy to see in review              |
| 4   | Functions fit on one page (about 60 lines)       | Review or lint; no compiler help                                       |
| 5   | Two or more assertions per function              | `std.debug.assert` and `comptime assert`; build with ReleaseSafe       |
| 6   | Smallest possible scope                          | Compiler rejects unused locals, shadowing and never-mutated `var`      |
| 7   | Check every return value and parameter           | Error unions can't be ignored; ban `catch {}`                          |
| 8   | Limit the preprocessor                           | No preprocessor, but `comptime` is the new risk. Keep it boring        |
| 9   | One level of pointers, no function pointers      | Prefer slices; dispatch with `switch`                                  |
| 10  | Every warning on, zero warnings, static analysis | Zig has errors only. Test in several modes, `zig fmt --check`, fuzz    |

---

## 1. Simple control flow

Zig has no `goto`, `setjmp` or `longjmp`. Labeled `break` and `continue` are fine because they only jump outward to a named point.

- **No recursion, direct or indirect.** The compiler doesn't detect it. Write recursive algorithms with an explicit stack of fixed size.
- `@call(.always_tail, ...)` is still recursion. Avoid it.
- Error handling with `try`, `errdefer` and `defer` counts as simple control flow. Keep `defer` blocks short and free of branches.

## 2. Every loop has a fixed upper bound

Bound every loop with a constant, and treat reaching the bound as a bug:

```zig
const max_nodes = 1024;

fn find(nodes: []const Node, start: u16, target: u32) ?u16 {
    assert(nodes.len <= max_nodes);
    assert(start < nodes.len);
    var cursor: ?u16 = start;
    for (0..max_nodes) |_| {
        const i = cursor orelse return null;
        if (nodes[i].value == target) return i;
        cursor = nodes[i].next;
    } else unreachable; // more hops than nodes: the list has a cycle
}
```

- A `for` over a slice is already bounded by its length.
- A bare `while (true)` is only allowed for a top-level event loop or server loop that must never end. Mark it with a comment.
- If you use `unreachable` as the bound, build with ReleaseSafe so it panics instead of becoming undefined behavior (see rule 5).

## 3. No dynamic allocation after initialization

Pass an `std.mem.Allocator` only to `init` functions. Reserve the worst case up front, then never allocate again:

```zig
const Queue = struct {
    items: std.ArrayList(Event),

    fn init(gpa: std.mem.Allocator, capacity: usize) !Queue {
        return .{ .items = try .initCapacity(gpa, capacity) };
    }

    fn deinit(q: *Queue, gpa: std.mem.Allocator) void {
        q.items.deinit(gpa);
    }

    // No allocator parameter, so this can't allocate.
    fn push(q: *Queue, e: Event) error{QueueFull}!void {
        if (q.items.items.len == q.items.capacity) return error.QueueFull;
        q.items.appendAssumeCapacity(e);
    }
};
```

- **The rule to check in review:** a function that runs after init must not take an `Allocator`.
- Prefer fixed arrays and `std.heap.FixedBufferAllocator` over a backing buffer whose size is known at comptime.
- Use `std.heap.DebugAllocator` in tests to catch leaks and double frees during init and shutdown.
- Stack memory is limited too. Don't put large arrays on the stack.

## 4. Short functions

Keep functions under about 60 lines (TigerBeetle uses 70). Zig has no lint for this, so add a CI script or check it in review. When a function gets long, keep the control flow (the `if` and `switch` statements) in the parent and move the straight-line work into helpers.

## 5. Assertion density: at least two per function

Assert preconditions, postconditions and invariants. Assertions must not have side effects.

```zig
const assert = std.debug.assert;

comptime {
    assert(@sizeOf(Node) <= 8);                    // checked at compile time, costs nothing
    assert(max_nodes <= std.math.maxInt(u16));
}
```

**What `assert` does in each build mode:** `std.debug.assert(x)` is `if (!x) unreachable`.

- In **Debug** and **ReleaseSafe** it panics.
- In **ReleaseFast** and **ReleaseSmall** a failed assertion is undefined behavior. The optimizer will assume it holds.

For flight-style code:

- Ship **ReleaseSafe** builds, or turn safety on per scope with `@setRuntimeSafety(true)`.
- For checks that must survive every build mode, use `if (!ok) @panic("why")`, or return an error the caller has to handle. The paper's "explicit recovery action" maps to returning an error.
- Assert at the boundary between "my code" and "the world". Validate input from outside with errors, not asserts.

## 6. Declare data at the smallest scope

Zig enforces much of this already:

- Unused locals and parameters are compile errors.
- Shadowing is not allowed.
- A `var` that is never mutated is an error.

What's left is up to you:

- Prefer `const`.
- Avoid mutable globals and `pub var`.
- Declare a variable right before its first use, inside the narrowest block that needs it.

## 7. Check return values and validate parameters

- An error union can't be ignored without a visible `try`, `catch` or `_ =`. Any other value that is ignored is a compile error.
- **Ban `catch {}`, and `_ = fallible()` with no comment.**
- `catch unreachable` is allowed only with a comment proving the error can't happen.
- Use explicit error sets on public functions (`error{QueueFull}!void`, not `!void`), so callers can see every failure they must handle.
- Each function checks its parameters with asserts for programmer errors, and with errors for bad input.

## 8. Limit the preprocessor (in Zig, `comptime`)

There's no preprocessor, but `comptime` is more powerful than one, so the spirit of this rule matters more.

- Keep `comptime` for constants, `comptime assert`, generic containers, and simple `switch (builtin.os.tag)`.
- Limit `@typeInfo`, `@field`, `@Type` reflection and other code generation to a few small modules that are well tested.
- Prefer concrete types over `anytype`, because `anytype` hides the interface.
- Keep build-option branches (`@import("build_options")`) few and near the top of the call tree. Every option doubles the number of configurations to test.
- Keep C translation in `build.zig` (`b.addTranslateC`) instead of scattering `@cImport` through the code.

## 9. Restrict pointers

- **Prefer slices** (`[]T`) to `[*]T`. Avoid `[*c]T` outside of the code that talks to C.
- Allow at most one level of indirection in signatures. Avoid `**T` and `*[]*T`.
- Use indices instead of pointers for links between objects. Rule 2's `find` uses `?u16`, not `?*Node`. Indices are bounds-checked, serializable and stable when memory moves.
- Isolate `@ptrCast`, `@intFromPtr` and `@alignCast`, and justify each one.
- **Avoid function pointers.** Dispatch over a closed set with `enum` plus `switch`. The compiler checks that the switch covers every case, and a static analyzer can follow it:

```zig
const Op = enum { add, sub };

fn apply(op: Op, a: u32, b: u32) u32 {
    return switch (op) {
        .add => a +% b,
        .sub => a -% b,
    };
}
```

The standard library's `Allocator`, `Io` and `Writer` interfaces use vtables. Accept them at the edges and at init, but don't build your own interfaces that way.

## 10. Zero warnings, analyze every build

Zig has no warnings, only errors. That already meets half of this rule. The rest belongs in your build:

```zig
pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const test_step = b.step("test", "Run tests in every safety mode");

    for ([_]std.builtin.OptimizeMode{ .Debug, .ReleaseSafe }) |mode| {
        const t = b.addTest(.{ .root_module = b.createModule(.{
            .root_source_file = b.path("src/root.zig"),
            .target = target,
            .optimize = mode,
        }) });
        test_step.dependOn(&b.addRunArtifact(t).step);
    }

    const fmt = b.addFmt(.{ .paths = &.{ b.path("src"), b.path("build.zig") }, .check = true });
    test_step.dependOn(&fmt.step);
}
```

Also:

- Run `zig build test` in CI on every commit, for every target you ship.
- Zig compiles code lazily, so code that is never referenced is never checked. Add `std.testing.refAllDecls(@This())` in a root test so every declaration gets compiled.
- Fuzz the parsers and anything else that reads outside input: `zig build test --fuzz`.
- Run `zig ast-check` and ZLS diagnostics in your editor.
- Use a project lint script for what the compiler can't catch: recursion, function length, `catch {}`, allocators after init, and `while (true)`.

---

## Checklist for a Zig project

- [ ] No recursion. Recursive algorithms use an explicit fixed-size stack.
- [ ] Every `while` has a constant bound, or a comment saying why it runs forever.
- [ ] `Allocator` appears only in `init` and `deinit` signatures.
- [ ] Functions are 60 lines or fewer. There are 2 or more asserts per function, plus `comptime assert` for layout and limits.
- [ ] Shipped builds are ReleaseSafe, or the code has been shown to work without safety checks.
- [ ] No `catch {}`. Every `catch unreachable` has a comment proving it can't fail.
- [ ] Public functions have explicit error sets.
- [ ] `comptime` reflection lives in a few small, well-tested modules.
- [ ] Code uses slices and indices, with no `**T` and no hand-written vtables.
- [ ] CI runs tests in Debug and ReleaseSafe, `zig fmt --check`, `refAllDecls` and fuzzing.
