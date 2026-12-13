# The Power of Ten, for Rust

Gerard Holzmann's [_Power of Ten_](https://spinroot.com/gerard/pdf/P10.pdf) (NASA/JPL, 2006) is ten rules for code that has to be checkable by tools and by people. They were written for C. Rust's compiler already enforces some of them outright, makes others easier, and hides a few problems the rules were written to expose: allocation, recursion in generated code, and panics.

For a full style built on these rules, see TigerBeetle's [TIGER_STYLE.md](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md). `AGENTS.md` turns this page into rules R1–R20.

| #   | Rule                                             | In Rust                                                                      |
| --- | ------------------------------------------------ | ---------------------------------------------------------------------------- |
| 1   | Simple control flow, no recursion                | No `goto`. Ban recursion yourself, including types that contain themselves   |
| 2   | Fixed upper bound on every loop                  | `for _ in 0..LIMIT`; watch for endless iterators and unbounded channels      |
| 3   | No heap allocation after init                    | Allocation is hidden. Reserve in `new`; count allocations in a test          |
| 4   | Functions fit on one page (about 60 lines)       | A lint script; Clippy's `too_many_lines` skips comments and blank lines      |
| 5   | Two or more assertions per function              | `assert!` stays on in release; `const { assert!(...) }` costs nothing        |
| 6   | Smallest possible scope                          | Immutable by default; ban `static mut` and interior-mutable statics          |
| 7   | Check every return value and parameter           | `Result` is `#[must_use]`; ban `unwrap`, `let _ =` and `Err(_) => {}`        |
| 8   | Limit the preprocessor                           | Macros, Cargo features and clever generics are the new preprocessor          |
| 9   | One level of pointers, no function pointers      | The borrow checker prevents dangling; ban `unsafe`, `dyn` and `Rc<RefCell>`  |
| 10  | Every warning on, zero warnings, static analysis | Clippy pedantic with `-D warnings`, tests in two profiles, Miri for `unsafe` |

---

## 1. Simple control flow

Rust has no `goto`. Labeled `break` and `continue`, `?` and early `return` only jump outward, so they're fine.

- **No recursion, direct or indirect.** Neither rustc nor Clippy detects it, and Rust doesn't guarantee tail calls, so even tail recursion grows the stack. Write recursive algorithms with an explicit stack of fixed size.
- **No recursive types.** `struct Node { next: Option<Box<Node>> }` recurses even if your code never does: the compiler-generated `Drop`, and derived `Clone`, `Debug`, `PartialEq` and `Hash`, all walk it. A long list overflows the stack when it's dropped. Store nodes in a `Vec` and link them by index.
- `async` recursion needs `Box::pin`, which makes it visible. Don't.

## 2. Every loop has a fixed upper bound

Bound every loop with a constant, and treat reaching the bound as a bug:

```rust
const NODE_COUNT_MAX: usize = 1024;

fn find(nodes: &[Node], start: u16, target: u32) -> Option<u16> {
    assert!(nodes.len() <= NODE_COUNT_MAX);
    let mut cursor = Some(start);
    for _ in 0..=nodes.len() {
        let index = cursor?;
        if nodes[usize::from(index)].value == target {
            return Some(index);
        }
        cursor = nodes[usize::from(index)].next;
    }
    panic!("more hops than nodes: the list has a cycle");
}
```

- A `for` over a slice, a collection or a closed range is already bounded.
- `loop` and `while true` are only for a top-level event loop or server loop that must never end. Mark it with a comment.
- **Iterators can be endless:** `0..`, `.cycle()`, `iter::repeat`, `repeat_with`, `from_fn` and `successors`. Bound them with `.take(LIMIT)`.
- **Channels are queues.** `std::sync::mpsc::channel()` and Tokio's `unbounded_channel()` grow without limit; use `sync_channel(LIMIT)` or a bounded channel. The same goes for spawned tasks: bound them with a semaphore or a fixed pool.

## 3. No dynamic allocation after initialization

Zig makes allocation visible: no allocator parameter, no allocation. Rust hides it behind a global allocator. `Vec::push`, `String`, `format!`, `to_string()`, `collect()`, `Box::new` and boxed closures all allocate, so review alone can't prove a path doesn't.

Reserve the worst case up front, and assert the capacity before you use it:

```rust
struct Queue {
    events: VecDeque<Event>,
    event_count_limit: usize,
}

impl Queue {
    fn new(event_count_limit: usize) -> Self {
        Self { events: VecDeque::with_capacity(event_count_limit), event_count_limit }
    }

    // Within the capacity reserved in `new`, so this can't allocate.
    fn push(&mut self, event: Event) -> Result<(), QueueFull> {
        if self.events.len() == self.event_count_limit {
            return Err(QueueFull);
        }
        assert!(self.events.capacity() >= self.event_count_limit);
        self.events.push_back(event);
        Ok(())
    }
}
```

- **Prove it at runtime:** install a counting `#[global_allocator]` in a test, run setup, then run the hot path and assert the count didn't move. See `tests/no_alloc.rs`.
- Prefer fixed-size arrays and fixed-capacity collections.
- `Box::new([0; N])` builds the array on the stack and then moves it. A large one overflows the stack. Use `vec![0; N].into_boxed_slice()`.
- Rust aborts when an allocation fails. Where that must be handled, use `try_reserve`.
- Stack memory is limited too. Clippy's `large_stack_arrays` catches large arrays on the stack.

## 4. Short functions

Keep functions under about 60 lines. Clippy's `too_many_lines` counts only code lines, so a lint script that counts from `fn` to `}` is closer to the paper. When a function gets long, keep the control flow (the `if` and `match`) in the parent and move straight-line work into helpers.

## 5. Assertion density: at least two per function

Assert preconditions, postconditions and invariants. Assertions must not have side effects.

```rust
const _: () = {
    assert!(size_of::<Node>() <= 8); // Checked at compile time, costs nothing.
    assert!(NODE_COUNT_MAX <= 1 << 16);
};
```

**What each assertion does in each profile:**

- `assert!` panics in every profile, release included. That is what this rule wants. Unlike Zig's `assert` in ReleaseFast, it is never undefined behavior.
- `debug_assert!` is compiled out unless `debug-assertions` is on. Turn it on in the profile you ship, or use it only for checks too slow for release.
- Set `panic = "abort"`, so a failed assertion stops the process rather than unwinding through state that just failed a check.

Also:

- Assert at the boundary between "my code" and "the world". Validate outside input with `Result`, not assertions.
- Types can carry assertions: `NonZeroU32`, an enum instead of a `u8` code, a newtype whose constructor validates.

## 6. Declare data at the smallest scope

Rust enforces much of this already:

- Bindings are immutable unless marked `mut`, and an unneeded `mut` is a warning.
- Unused variables and dead code are warnings.
- A reference can't outlive what it points to.

What's left is up to you:

- No `static mut`, and no `static` holding a `Mutex`, `RefCell`, `OnceLock` or atomic. Pass state in.
- Shadowing is legal. Ban shadowing with an unrelated value (Clippy's `shadow_unrelated`).
- Prefer `pub(crate)` to `pub`.

## 7. Check return values and validate parameters

- `Result` is `#[must_use]`, so ignoring one is a warning. But `let _ = f();`, `f().ok();` and `Err(_) => {}` silence it. Ban those without a comment.
- Ban `.unwrap()`. `.expect("why this can't fail")` is Rust's `catch unreachable` with a proof attached.
- Public functions return a concrete error enum, not `Box<dyn Error>` or `anyhow::Error`, so callers can see every failure they must handle.
- No `_ =>` over an enum (Clippy's `wildcard_enum_match_arm`), and no `Err(_) =>` over an error. Then a new variant is a compile error everywhere it must be handled.
- If a function changes `self` and then hits a `?`, the change stays when the error returns. Do the fallible work first, then apply it. `Drop` cleans up resources, but not half-updated state.
- Each function checks its parameters with `assert!` for programmer errors, and with `Err` for bad input.

## 8. Limit the preprocessor

Rust has no C preprocessor, but it has three things that do its job:

- **Macros.** `macro_rules!` and procedural macros generate code that readers and tools see only after expansion. Keep them in a few small modules that exist for that purpose. `#[derive]` of standard traits is fine.
- **Conditional compilation.** Every Cargo feature and `#[cfg(feature = ...)]` doubles the number of configurations to test, which is exactly what the paper warns about. Keep features few, and test each combination you ship.
- **Clever generics.** Trait-level computation (associated-type chains, blanket impls, `typenum`) is compile-time code that is hard to read. Prefer concrete types.

Reflection (`Any`, `TypeId`) belongs in the same few modules.

## 9. Restrict pointers

The borrow checker removes the dangling and aliasing bugs this rule was written for. The rest still applies:

- **No `unsafe`** (`#![forbid(unsafe_code)]` or the `unsafe_code` lint). Raw pointers, `transmute` and FFI go in a small module, each block with a `// SAFETY:` comment, and are tested under Miri.
- At most one level of references in signatures: no `&&T`.
- **Use indices instead of `Rc<RefCell<T>>` or `Weak` for links between objects.** Indices are bounds-checked, serializable, and don't form reference cycles that leak.
- **Avoid function pointers and trait objects** (`fn(u8) -> u8`, `dyn Trait`). Dispatch over a closed set with `enum` and `match`. The compiler checks that every case is covered, and a static analyzer can follow it:

```rust
enum Operation { Add, Subtract }

fn apply(operation: Operation, a: u32, b: u32) -> u32 {
    match operation {
        Operation::Add => a.wrapping_add(b),
        Operation::Subtract => a.wrapping_sub(b),
    }
}
```

Closures passed to generic functions (`impl Fn`, `iter().map(...)`) are fine: they are resolved at compile time, so the call graph stays visible.

## 10. Zero warnings, analyze every build

rustc and Clippy have hundreds of warnings. Turn on the strict ones and fail on all of them:

```toml
[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "warn"
allow_attributes = "warn"   # Exceptions use #[expect], which fails once it's stale.

[profile.release]
overflow-checks = true
debug-assertions = true
panic = "abort"
```

Also:

- Run `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, and the tests in both `dev` and the profile you ship, in CI on every commit.
- Run `unsafe` code under Miri (`cargo +nightly miri test`).
- Fuzz the parsers and anything else that reads outside input: with `cargo-fuzz`, or with no dependency, as seeded random `fuzz_*` tests that `cargo xtask check` runs 100,000 times each.
- Use mutation testing (`cargo-mutants`) to find behavior no test checks.
- Use a project lint script for what Clippy can't catch: recursion, function length, unbounded loops, and allocation after init. This repository's is `cargo xtask tidy`.

---

## Checklist for a Rust project

- [ ] No recursion, and no types that contain themselves. Recursive algorithms use an explicit fixed-size stack.
- [ ] Every loop, iterator and channel has a constant bound, or a comment saying why it runs forever.
- [ ] Allocation happens in `new` and setup only, and a counting-allocator test proves it for each hot path.
- [ ] Functions are 60 lines or fewer, with 2 or more `assert!`s per function, plus `const` assertions for layout and limits.
- [ ] The shipped profile keeps overflow checks and assertions on, and aborts on panic.
- [ ] No `unwrap`, `let _ =` on a `Result`, or `Err(_) => {}`. Every `.expect` states why it can't fail.
- [ ] Public functions return concrete error enums.
- [ ] Macros, features and reflection live in a few small, well-tested modules.
- [ ] No `unsafe`, `dyn`, function pointers or `Rc<RefCell>` graphs, except in small modules tested under Miri.
- [ ] CI runs Clippy pedantic with `-D warnings`, `cargo fmt --check`, and the tests in two profiles.
