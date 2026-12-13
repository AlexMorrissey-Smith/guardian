# AGENTS.md: Rust engineering rules (Power of Ten + TigerStyle)

This project follows Gerard Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) rules for safety-critical code, adapted to Rust. It also follows parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md).

These rules apply to **every line of Rust you write or change**. The **rules** (R1–R20) are requirements. If you can't meet one, use the [exception process](#3-exceptions). Never break a rule silently. The **suggestions** (S1–S18) are advice: near-misses and patterns that often lead to a broken rule. See [section 6](#6-suggestions).

MUST, MUST NOT, SHOULD and MAY mean what they mean in RFC 2119.

**Priorities, in order: safety, then performance, then developer experience.** When two rules conflict, the higher priority wins. When you aren't sure, choose the simpler code.

The compiler already enforces much of what Power of Ten asks of C: no null, no uninitialized reads, no dangling references, no data races, exhaustive `match`. These rules cover what it doesn't: recursion, unbounded loops, hidden allocation, panics, and indirection that tools can't follow.

---

## 1. Quick reference

| ID  | Rule                                                       | Checked by                                                                           |
| --- | ---------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| R1  | No recursion, in functions or in types                     | `tidy`: within a file, and types that contain themselves                             |
| R2  | Every loop, iterator, queue and channel has a fixed bound  | `tidy`: `loop`, `while true`, endless ranges and iterators, unbounded channels       |
| R3  | No allocation after initialization                         | `tidy`: allocating calls outside setup; `tests/no_alloc.rs` at runtime; Clippy       |
| R4  | Functions are 60 lines or fewer                            | `tidy`                                                                               |
| R5  | Every function checks its inputs or result; no filler      | `tidy`: density per file, assertions that can't fail                                 |
| R6  | Smallest possible scope; no mutable globals                | `tidy`: `static mut`, interior-mutable statics, `thread_local!`; Clippy: shadowing   |
| R7  | Handle every error; validate every parameter               | Clippy: `unwrap`, ignored results, `_ =>` over enums; `tidy`: `Err(..) => {}`, opaque public errors, proofs for `expect` and `unreachable!` |
| R8  | Keep macros and generics simple; no reflection or features | `tidy`: `macro_rules!`, proc macros, `Any`/`TypeId`, `#[cfg(feature)]`               |
| R9  | No `unsafe`; no trait objects, function pointers or graphs | rustc: `unsafe_code`; `tidy`: `dyn`, `fn` types, raw pointers, `&&T`, `Rc<RefCell>` |
| R10 | Tests pass in `dev` and `release-safe`; every check clean  | `cargo xtask test`, `cargo xtask check`                                              |
| R11 | Lines are 100 columns or fewer                             | rustfmt; `tidy` for what rustfmt can't wrap                                          |
| R12 | Split compound assertions                                  | `tidy`                                                                               |
| R13 | Simple, positive conditions                                | Review                                                                               |
| R14 | Index, count and size are different quantities            | Review                                                                               |
| R15 | Explicit options at call sites                             | Review; Clippy: more than two `bool` parameters                                      |
| R16 | Explicitly sized integers; checked conversions             | Clippy: `as` conversions                                                             |
| R17 | Names carry meaning; units and qualifiers go last          | Review                                                                               |
| R18 | Comments explain why                                       | Review                                                                               |
| R19 | Large values are boxed or borrowed, never copied around    | Clippy: large stack arrays, large values passed by value; review                     |
| R20 | No new dependencies, no new TODOs                          | `tidy`: `TODO`, `FIXME`, `XXX`; Clippy: `todo!`, `unimplemented!`, `dbg!`            |

The tools only find what they can see mechanically. Rules marked "Review" are just as binding. You are the reviewer.

---

## 2. Workflow

### Before writing code

1. Run `rustc --version`. This project uses **edition 2024**. Before you use a `std` API you haven't confirmed, check it with `cargo doc --open` or the source under `rustc --print sysroot`.
2. Read the code around your change. Find the existing limits (constants named `*_MAX`), the error enums, and how this module asserts. Follow the patterns you find.
3. Decide the limits first. Before writing a loop, queue, channel or buffer, decide its maximum size and give it a named constant.

### While writing code

4. Write the assertions with the code, not afterward. For each function, state what must be true on entry and what is true on exit.
5. Keep each change small enough to test. Add a test with each behavior change, including a case with invalid input.
6. Apply the rules to code you add or change. **Don't refactor untouched code** just to make it comply. If a function you're changing already breaks a rule:
    - fix it if the fix is small and local;
    - otherwise leave it and list it in your summary.
7. **Read the hooks' output after every edit.** In Claude Code, a hook runs `tidy` on each `.rs` file you edit, and on the changed lines after each shell command. Rule violations come back as an error: fix them before moving on. Suggestions come back as a note: see [section 6](#6-suggestions). The hooks don't run Clippy, which is too slow per edit; run `cargo clippy --all-targets` yourself as you go.
    - **The hooks load only when your session started in this project's directory.** If you created the project during your session (with `init --rust`, say), or your session started in a parent folder, no hook is running. Then run `cargo xtask tidy --changed` yourself after every edit, and `cargo xtask check` before you finish.
    - **Every commit runs `.githooks/pre-commit`**: `cargo fmt --check` and `tidy`'s rules on every changed line. It runs however the code was edited. MUST NOT skip it with `git commit --no-verify`, or turn it off.

### Before you say you're done

8. Run `cargo xtask check`. It MUST pass. If you can't run it, say so; never claim it passed. It runs, in order:
    - `cargo xtask test`: `cargo fmt --check`, Clippy with `-D warnings`, the tests in `dev` and `release-safe`, and `tidy`;
    - `cargo xtask tidy --changed=<base>`: every rule on every line changed since the last passing check, with no baseline, so new code meets every rule even in an old file;
    - cargo-mutants on **every** `src/` file changed since then, with no cap on the number of mutants;
    - the fuzz tests (`#[test] fn fuzz_*`, see R10), when there are any.

    It writes `target/check-report.txt`. It is slow, since cargo-mutants rebuilds and reruns the tests for each change, so run it when the work is done rather than after every edit. A Stop hook won't let you finish while the code differs from the last passing check. Mutation testing needs cargo-mutants (`cargo install --locked cargo-mutants`); if it isn't installed, the check fails and says so.
9. Deal with every `MISSED` line in the report (S15): add a test or an assertion that fails on it, or name it in your summary as an equivalent mutant and say why it makes no difference. Then run `cargo xtask check` again.
10. Run `cargo xtask tidy --advice` and act on the suggestions for code you changed, where the fix is cheap.
11. Go through the [final checklist](#9-before-you-finish), then write your summary in the [required format](#summary-format).

Never weaken a check to make it pass. That includes deleting an assertion, raising a limit, adding an exception, raising a count in `tidy-baseline.txt`, skipping the pre-commit hook, or editing `Cargo.toml`'s profiles or `[workspace.lints]`, `clippy.toml`, `rustfmt.toml`, `.cargo/`, `.githooks/`, `.claude/settings.json` or anything in `tools/`.

- **The executable's name:** Cargo names it after the package. When the task names the command (`kv`, `json`), add a `[[bin]]` entry with that `name` and `path = "src/main.rs"` to `Cargo.toml`. That is the one build change you may make.
- **If a check seems wrong, stop and ask.** When there is no one to ask (you were told questions won't be answered), don't weaken the check. Write the code the check wants if you can. If you can't, record the conflict and what you chose in DECISIONS.md, or in your summary, and go on.

---

## 3. Exceptions

Some rules sometimes can't be met. For example, a server's event loop really does run forever. Mark each case explicitly. There are two forms, depending on which tool found it.

**Found by `tidy`:** a comment.

```rust
// R2 exception: the event loop runs until the process receives SIGTERM.
loop {
```

- **Format:** `// <ID> exception: <reason>`, where `<ID>` is a rule (R1–R20) or a suggestion (S1–S18). The reason says why the code is still safe and bounded. "Needed for this to work" is not a reason.
- **Placement:** on the line itself, or in the comments and attributes directly above it. For a function-level rule (R3, R4), put it above the `fn` line.
- **File-wide:** a `//!` comment at the top of the file, for example `//! R8 exception: this module is the serializer; reflection is its job.` Use this only when the whole file is the exception.

**Found by Clippy or rustc:** `#[expect]`, never `#[allow]`, with the rule in the reason.

```rust
#[expect(clippy::cast_possible_truncation, reason = "R16 exception: masked to 8 bits above")]
```

`#[expect]` fails the build when the lint stops firing, so stale exceptions get removed. `#[allow]` is itself a lint error here.

For both forms:

- `.expect("...")` and `unreachable!` don't take an exception. Each needs a reason that proves the case can't happen: the `.expect` message, or for `unreachable!` its message or a comment on the line or directly above. For example `.expect("new() reserved a slot for every event")`. "should not fail" is not a proof. `tidy` wants at least four words outside tests; that is a floor, not a proof. Say what was checked, and where.
- MUST NOT add exceptions to code you weren't asked to touch.
- MUST NOT add an exception just because a tool complained. First try to meet the rule.
- A **suggestion** you have looked at and judged wrong for this code needs no exception: leave it, and list it under "Suggestions left" in your summary. See [section 6](#6-suggestions).
- MUST list every new exception in your summary.

**Baseline.** In an older codebase, `tidy-baseline.txt` lists how many violations of each rule each file already has. `tidy` fails only when a count rises above it. MUST NOT add lines to it or raise its counts. When your fixes lower a count, regenerate it with `cargo xtask tidy --write-baseline` and say so in your summary. The baseline never covers lines you change: `--changed` ignores it. Clippy has no baseline: adopt it on an old codebase with `#[expect]` per item, or by turning on one lint group at a time.

---

## 4. The Power of Ten rules

### R1: Simple control flow, no recursion

**Why:** recursion makes the stack depth unbounded, and analysis tools can't prove it terminates. Rust doesn't guarantee tail calls, so even tail recursion grows the stack.

- MUST NOT write recursion, direct or indirect (`a` calls `b`, which calls `a`). That includes recursion through trait methods and closures, which `tidy` can't see.
- Turn a recursive algorithm into a loop with an explicit stack whose size is fixed:

```rust
// Instead of recursing into children, use a stack whose size has a fixed limit.
let mut stack = [NodeIndex::default(); DEPTH_MAX];
stack[0] = root;
let mut stack_count = 1;
for _ in 0..NODE_COUNT_MAX {
    if stack_count == 0 {
        break;
    }
    stack_count -= 1;
    let node = stack[stack_count];
    // ... visit node; push children after asserting stack_count < DEPTH_MAX ...
}
```

- **No recursive types.** A type that contains itself (`struct Node { next: Option<Box<Node>> }`, `enum Tree { Branch(Box<Tree>) }`) recurses even when your code doesn't: the compiler-generated `Drop`, and derived `Clone`, `Debug`, `PartialEq` and `Hash`, all walk it recursively. A long enough list overflows the stack when it is dropped. Store the values in one array and link them by index (see R9).
- `?`, `let ... else`, labeled `break` and `continue`, and early `return` are allowed.
- `tidy` finds recursion within one file, through calls to plain functions, `Self::` and `self.` methods, and recursive types. It can't see recursion across files or through traits; review covers those.

### R2: Every loop has a fixed upper bound

**Why:** a loop that can run forever is a hang waiting to happen. A bound turns a hang into a crash that names the bug.

- A `for` over a slice, a collection or a closed range is already bounded.
- `loop` and `while true` are allowed only for a top-level event loop or server loop, with a R2 exception. Write the rest as `for _ in 0..LIMIT`, and treat running out the bound as a bug:

```rust
let mut cursor = Some(start);
// A list of n nodes takes at most n hops, plus one pass to see the end.
for _ in 0..=nodes.len() {
    let index = cursor?;
    if nodes[usize::from(index)].value == target {
        return Some(index);
    }
    cursor = nodes[usize::from(index)].next;
}
panic!("more hops than nodes: the list has a cycle");
```

- Every `while` and `while let` MUST have a bound that is a constant, or that is asserted before the loop. `while let Some(x) = stack.pop()` is bounded only if pushes are.
- **Iterators can be endless.** `0..`, `.cycle()`, `iter::repeat`, `repeat_with`, `from_fn` and `successors` never end on their own. Bound each with `.take(LIMIT)`.
- **Channels and queues have a capacity.** `std::sync::mpsc::channel()` and `unbounded_channel()` grow without limit. Use `sync_channel(LIMIT)` or a bounded channel, and handle the full case. The same goes for spawned tasks: bound them with a semaphore or a fixed worker pool.
- **Count the passes, not just the items.** A loop that pulls from an iterator needs one more pass than there are items, to see it return `None`.
- **Put a limit on everything:** queues, buffers, retries, connections, message sizes and path lengths. When a limit is reached, return an error (`Err(QueueFull)`). Never grow past it.

### R3: No allocation after initialization

**Why:** allocating at runtime makes timing unpredictable and lets the program run out of memory mid-operation. Rust aborts the process when an allocation fails.

Rust hides allocation: `Vec::push`, `format!`, `to_string()`, `collect()`, `Box::new` and closures stored in a `Box` all allocate. So this rule is checked three ways:

- **`tidy`** flags allocating constructors (`Vec::with_capacity`, `String::from`, `Box::new`, ...), allocating methods (`to_string`, `to_owned`, `to_vec`, `collect`) and `vec!`/`format!` in any function whose name doesn't start with `new`, `init`, `with_capacity`, `create`, `setup`, `build` or `main`, outside test code.
- **The name is a promise** that the function runs only during setup. Don't name a function `new*` or `setup*` just so it may allocate: `setup_and_run` breaks R3 in spirit, because the run allocates. Split the setup from the run instead. `tidy` reports a setup name with `_and_` in it.
- **At runtime**, `tests/no_alloc.rs` installs a counting global allocator and fails if the hot path allocates after setup. Add each new hot path to it. This is what catches `push` past capacity, which `tidy` can't see.
- **Clippy** fails on a stack array of 4 KiB or more (`large_stack_arrays`).

How to write it:

- Compute the worst case, reserve it in `new`, and assert the capacity before each `push`:

```rust
pub fn new(event_count_limit: u32) -> Self {
    let queue = Self { events: VecDeque::with_capacity(to_usize(event_count_limit)), event_count_limit };
    assert!(queue.events.capacity() >= queue.limit());
    queue
}

pub fn push(&mut self, event: Event) -> Result<(), QueueFull> {
    if self.events.len() == self.limit() {
        return Err(QueueFull);
    }
    assert!(self.events.capacity() >= self.limit()); // So push_back doesn't allocate.
    self.events.push_back(event);
    Ok(())
}
```

- Prefer fixed-size arrays (`[Event; EVENT_COUNT_MAX]`) and fixed-capacity collections.
- **`Box::new([0; N])` builds the array on the stack first,** then moves it, so a large one overflows the stack. Use `vec![0; N].into_boxed_slice()`.
- Use `try_reserve` where allocation failure must be handled rather than abort.
- Short-lived tools (scripts, code generators, `tools/`) MAY allocate freely, with a file-wide R3 exception.

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be understood and checked as a single unit.

- Count from the `fn` line to the closing brace, including comments and blank lines. (`tidy` counts this way; Clippy's `too_many_lines`, which skips blanks and comments, is turned off.)
- When splitting, **keep control flow in the parent and push the work down into helpers.** The parent keeps the `if` and `match`. Straight-line work moves into helper functions.
- **Keep state changes in the parent.** Helpers compute and return values; the parent applies them. Leaf functions should be pure: `&self`, not `&mut self`.
- **Prefer simpler return types:** `()` over `bool`, `bool` over `u32`, `u32` over `Option<u32>`, and `Option<u32>` over `Result<u32, E>`. Each step up adds cases every caller must handle.

### R5: Every function checks its inputs or its result

**Why:** assertions turn a hidden bug into an immediate crash at the place where things first went wrong.

- **Each function over 5 lines asserts something that could be false:** about its arguments, its result, or the state it changes. A function must not work on data it hasn't checked.
- `tidy` also requires at least 2 assertions per non-test function on average in each file. It reports an assertion that can't fail (`assert!(true)`, `assert!(x == x)`, `assert_eq!(a, a)`, `assert!(ok || true)`, `assert!(v.len() >= 0)`) as a violation, and doesn't count it. Clippy catches most of these too, but the hooks don't run Clippy.
- **Filler breaks R5 even when `tidy` can't see it.** Examples: asserting what the type already guarantees (a `u32` `>= 0`, a `NonZeroU32` `!= 0`), checking a string literal, or re-checking a value you assigned on the line above. If the only assertions a function can have are filler, it is probably too small to need any; merge it into its caller.
- **Test code is exempt** (see [Rust notes](#8-rust-notes)): tests check with `assert!` as they need, and don't count toward the density.
- **Assert the positive space and the negative space:** what must be true, and what must never happen.
- **Pair assertions.** Check an important property at two different points. For example, validate a record before writing it, and again after reading it back.
- **Split compound assertions (R12):** write `assert!(a); assert!(b);`, not `assert!(a && b);`.
- **Write implications as single-line ifs:** `if is_leader { assert!(term > 0); }`
- **Use `assert!`, not `debug_assert!`.** `assert!` runs in every profile. Use `debug_assert!` only for a check too slow for release (O(n) in a hot path), and say so in a comment.
- **Assert relationships between constants at compile time.** A failing `assert!` in a `const` block is a compile error:

```rust
const _: () = {
    assert!(NODE_COUNT_MAX <= 1 << 16); // Node indices are u16.
    assert!(size_of::<Header>() == 64); // The header is one cache line.
    assert!(MESSAGE_SIZE_MAX % SECTOR_SIZE == 0);
};
```

- **Prefer types that make the assertion unnecessary.** `NonZeroU32`, an enum instead of a `u8` code, or a newtype whose constructor validates. Then assert at the boundary where the type is built.
- Assertions MUST NOT have side effects.
- **Assertions catch programmer errors. Errors handle bad input.** Never `assert!` on data from files, the network, users, the environment or FFI. Validate it and return an `Err`.
- `tidy` counts assertion macros per file and ignores tests and functions of 5 lines or fewer.

### R6: Declare data at the smallest possible scope

**Why:** the fewer variables in scope, the fewer things can be wrong at any one line.

- Bindings are immutable by default; keep them that way. Add `mut` only where the value changes.
- Declare each variable right before its first use, inside the narrowest block that needs it.
- MUST NOT add mutable global state without a R6 exception: `static mut`, a `static` holding a `Cell`, `RefCell`, `Mutex`, `RwLock`, `OnceLock`, `LazyLock` or atomic, or `thread_local!`. Pass state in explicitly.
- **Don't shadow a name with an unrelated value** (Clippy: `shadow_unrelated`). Rebinding to refine the same value (`let input = input.trim();`) is fine.
- Prefer `pub(crate)` to `pub`. Export only what another crate uses.
- **Don't duplicate state or take aliases** that can fall out of sync with the original. Store a value once and compute the rest from it.

### R7: Handle every error, check every parameter

**Why:** most catastrophic failures in production systems come from mishandled non-fatal errors.

- MUST NOT use `.unwrap()` outside tests. Use `?`, handle the case, or use `.expect("<proof it can't fail>")`.
- MUST NOT discard a `Result` (`let _ = f();`, `.ok();`) without a comment saying why the result doesn't matter. Clippy checks both (`let_underscore_must_use`, `unused_result_ok`).
- MUST NOT write an `Err(..)` arm with an empty body (`Err(_) => {}`); it drops the error. `tidy` checks this. Prefer naming each error variant over `Err(_) =>` (S16), so the compiler points at each new variant added later. `Err(error) => return Err(error.into())` is fine.
- Keep error enums honest: don't declare a variant nothing returns (S17; Clippy's `unnecessary_wraps` catches a function that never returns `Err` at all). Callers then handle cases that can't happen.
- **Don't leave `self` half-updated.** `Drop` cleans up resources when `?` returns early, as Zig's `errdefer` does, but it can't undo a change to state that outlives the call. Do the fallible work first, then apply the change; `tidy` suggests this (S18) when a `?` follows a change to `self`.
- **Public functions return a concrete error enum**, not `Box<dyn Error>`, `anyhow::Error` or `eyre::Report`. Callers need to see every failure they must handle. `anyhow` MAY be used in `main` and in tools.
- **Match every enum variant by name.** No `_ =>` arm over an enum (Clippy: `wildcard_enum_match_arm`), so adding a variant fails to compile everywhere it must be handled.
- Mark functions whose result must not be ignored with `#[must_use]`.
- Every function checks its parameters: with `assert!` for programmer errors, and by returning `Err` for bad input.
- **Panics abort.** `panic = "abort"` is set in every profile, so a failed assertion stops the process. Don't use `catch_unwind` to keep running after one: the state that failed the check is still there.
- Indexing (`a[i]`) and arithmetic overflow also panic. Overflow checks stay on in release. Prefer `get(i)` where an out-of-range index is input, not a bug.

### R8: Keep macros and generics simple

**Why:** Power of Ten limits the preprocessor because generated code is hard to read and check. In Rust that is macros, conditional compilation, and clever generic code.

- MUST NOT add `macro_rules!` or procedural macros, except in modules that exist for that purpose. Mark those with a file-wide R8 exception. `#[derive]` of standard traits is fine.
- MUST NOT use reflection (`Any`, `TypeId`, `type_name`) except in modules that exist for that purpose.
- **MUST NOT add Cargo features or `#[cfg(feature = ...)]` unless asked.** Every feature doubles the configurations that need testing. `#[cfg(test)]` and platform `cfg`s are fine.
- MUST NOT add a `build.rs` unless asked.
- Generics: concrete types first. A generic parameter with one or two trait bounds is fine. Avoid trait-level computation: associated-type chains, blanket impls over other traits, `typenum`-style arithmetic.

### R9: Restrict pointers

**Why:** every level of indirection is another thing that can dangle, alias or be null, and that tools can't follow. The borrow checker handles dangling and aliasing; this rule handles what it can't follow.

- **No `unsafe`** (rustc: `unsafe_code = "deny"`). That rules out raw pointers, `transmute`, unions and FFI. Code that needs it gets an R9 exception and a `// SAFETY:` comment on every `unsafe` block.
- At most one level of references: no `&&T` or `&mut &T`. A slice of slices is fine.
- **No trait objects or function pointers** (`dyn Trait`, `Box<dyn Fn>`, `fn(u8) -> u8`). Dispatch over a closed set of cases with an `enum` and `match`, which the compiler checks is exhaustive:

```rust
enum Operation { Add, Subtract }

fn apply(operation: Operation, a: u32, b: u32) -> u32 {
    match operation {
        Operation::Add => a.wrapping_add(b),
        Operation::Subtract => a.wrapping_sub(b),
    }
}
```

- Closures passed to generic functions (`impl Fn`, `iter().map(...)`) are fine: they are resolved at compile time, so the call graph stays visible.
- **Link objects with integer indices into an array**, not with `Rc<RefCell<T>>` or `Weak`. Indices are bounds-checked, can be written to disk, and don't form reference cycles that leak.
- `std`'s own trait objects (`&mut dyn Write` in a library you call, `Box<dyn Error>` from it) MAY be accepted where you must, but don't create new ones.

### R10: No warnings, everything analyzed

**Why:** a check that isn't run every time doesn't count.

- `cargo xtask test` MUST pass. It runs `cargo fmt --check`, Clippy (`all` and `pedantic`, plus the restriction lints in `Cargo.toml`) with `-D warnings`, every test in **`dev` and `release-safe`**, and `tidy`.
- `release-safe` is what ships: optimized, with overflow checks and `debug_assert!` on, and `panic = "abort"`.
- Dead code is a warning, so it fails. Every public item MUST be used by a test.
- At the top of each test, in its doc comment, say what it checks and how. `src/tests.rs` has one example of each kind.

Every behavior change gets tests of these kinds, as they apply:

- **Limits:** for each limit, test empty, one item, exactly full and one past full. Also test the longest legal input.
- **Invalid input:** each error variant the code can return gets a test that triggers it.
- **No allocation:** each hot path runs in `tests/no_alloc.rs` after setup (R3).
- **Randomized against a model:** for data structures, run random operations from a seeded generator against a simple model (a `Vec` or `VecDeque`), and compare after each step. Print the seed on failure, and read it from `TEST_SEED` to replay.
- **Fuzz:** parsers, decoders, and anything else that reads outside input MUST have a fuzz test: a `#[test] fn fuzz_<name>()` that feeds the code random input from a seeded generator, as many times as the `FUZZ_RUNS` environment variable says (a few by default, so plain test runs stay fast). `cargo xtask check` runs every `fuzz_*` test with `FUZZ_RUNS=100000` in release-safe. `fuzz_decode_event` in `src/tests.rs` is an example. Mix random bytes with mutations of valid input, so the fuzzer gets past the first check. A fuzz test never replaces the limit tests. (`cargo-fuzz` would be a new dependency: ask first, R20.)
- **Failure paths:** test each way an operation can fail by making it fail: inject the error (a writer that fails after N bytes, a read-only or missing directory, a file truncated under the code, a full disk image), and check what the code does next. Generic code over `impl Write` or `impl Read` makes the fault easy to inject without `dyn`. Setting a state field by hand (`store.state = State::Failed`) tests the field, not the path that sets it.
- **Durability:** a test of crash recovery checks that every write the code acknowledged is still there afterwards, not only that it reopens. When you simulate a crash with a real process (`kill -9`), give the operation under test enough data to take measurable time, or the kill lands before or after it, never during.
- **Pair data with structure:** when code writes a collection out (a log, a snapshot, a compaction), assert that it wrote as many items as it holds, and test that a reload has every item. A loop that skips one item is the bug that slips through.
- **Code with an R9 exception** for `unsafe` MUST run under Miri: `cargo +nightly miri test`.

---

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- `rustfmt.toml` sets `max_width = 100`. rustfmt can't wrap long strings or comments; `tidy` checks those. Split the string with `concat!` or a `\` line continuation.

### R12: Split compound assertions

- See R5.

### R13: Simple, positive conditions

- Split compound conditions into nested `if` statements when each part means something different.
- **State conditions positively.** Write `if index < count`, not `if !(index >= count)`.
- For each `if`, decide on purpose whether it needs an `else`. If the other case can't happen, assert that.
- Prefer `match` to an `if` / `else if` chain of three or more branches.

### R14: Index, count and size are different quantities

- An **index** starts at 0. A **count** starts at 1. A **size** is a count times the size of a unit. Convert between them explicitly: `count = index + 1`, `size = count * size_of::<T>()`.
- Name them by what they are: `event_index`, `event_count`, `event_size`.
- **Where mixing them up would be costly, make them different types:** `struct EventIndex(u16);`. The compiler then catches the mix-up for you.
- Show how division rounds: `div_ceil`, `div_euclid`, or a comment, not a bare `/`, when the rounding matters.

### R15: Explicit options at call sites

- Pass options explicitly instead of relying on `Default`, whose values can change: `Options { retries: 3, timeout_ms: 500 }`, not `Options { retries: 3, ..Default::default() }`.
- If a function takes two arguments of the same type that could be swapped (two `u64`s, two slices), use a struct so the call site names them: `copy(Copy { source: a, target: b })`.
- **Use an enum, not a `bool` parameter:** `open(path, Mode::ReadOnly)`, not `open(path, true)`.

### R16: Explicitly sized integers for data

- Use explicitly sized types (`u32`, `u64`) for struct fields, anything stored or serialized, and counts and indices with a known limit.
- `usize` is for slice lengths and indexing. Convert at the boundary.
- **No `as` between numbers** (Clippy: `as_conversions`). Use `From` where the conversion can't fail (`usize::from(index_u16)`) and `TryFrom` where it can, and handle or `.expect` the failure.
- Pick the smallest type that holds the limit, and back the choice with a `const` assertion.

### R17: Names carry meaning

- Follow the Rust conventions: `snake_case` functions, variables and fields, `UpperCamelCase` types, `SCREAMING_SNAKE_CASE` constants.
- **No abbreviations.** Write `index`, `count`, `source` and `target`, not `idx`, `cnt`, `src` and `dst`. Loop counters in short numeric loops are the exception.
- **Put units and qualifiers last, most significant first:** `latency_ms_max`, `NODE_COUNT_MAX`. Related names then sort and line up together.
- **Prefer nouns to adjectives:** `pipeline`, not `preparing`.
- **Order files for a reader:** the most important parts first. Types, then their `impl`, then free functions, then tests.

### R18: Comments explain why

- A comment says why the code is the way it is, or what isn't obvious from reading it. Don't narrate what the code does.
- Write sentences: a capital letter and a full stop. End-of-line comments may be short phrases.
- Every limit constant gets a doc comment explaining where its value comes from.
- Every exception, every `.expect`, and every `unsafe` block (`// SAFETY:`) gets a reason.

### R19: Large values are boxed or borrowed

- Pass values larger than 16 bytes by reference (`&T`) unless the function consumes them (Clippy: `large_types_passed_by_value`).
- Rust doesn't guarantee that a value is built in place. Build large values directly on the heap (`vec![...].into_boxed_slice()`), and keep large enum variants boxed (Clippy: `large_enum_variant`).
- Make large structs `!Clone` unless copies are needed, so they can't be copied by accident.

### R20: No new dependencies, no new TODOs

- MUST NOT add a crate to any `Cargo.toml` without asking. That includes dev-dependencies.
- MUST NOT leave `TODO`, `FIXME`, `XXX`, `todo!()`, `unimplemented!()`, `dbg!()` or stub code. Finish the work, or stop and report what's left. `tidy` checks the comment markers, as whole words.
- Write scripts and tools in Rust, as `cargo xtask` commands, not shell, so they run the same on every platform.

---

## 6. Suggestions

Suggestions are advice, not rules. They point at code that is close to breaking a rule, or that matches a pattern that often leads to a break. Each one names the rule it protects.

| ID  | Protects | Fires on                                                                     | Found by                 |
| --- | -------- | ---------------------------------------------------------------------------- | ------------------------ |
| S1  | R4       | A function of 48 lines or more (80% of the limit)                            | `tidy`                   |
| S2  | R5       | A function over 5 lines with no assertions, even if the file average passes  | `tidy`                   |
| S3  | R13      | A negated condition, `!(...)`                                                | `tidy`                   |
| S4  | R13      | An `if` / `else if` chain of three or more branches                          | `tidy`                   |
| S5  | R14      | A plain `/` on integers                                                      | Clippy, with `--advice`  |
| S6  | R15      | `..Default::default()` in a struct literal                                   | `tidy`                   |
| S7  | R15      | Two adjacent parameters of the same number or `bool` type                    | `tidy`                   |
| S8  | R16      | A `usize` struct field                                                       | `tidy`                   |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`, ...)           | `tidy`                   |
| S10 | R17      | A `max_` or `min_` prefix instead of a `_max` or `_min` suffix               | `tidy`                   |
| S11 | R8       | (Unused in Rust: Zig's `anytype`)                                            |                          |
| S12 | R7       | (A Clippy rule here: `question_mark`)                                        |                          |
| S13 | R20      | `println!` or `eprintln!` outside tests                                      | Clippy, with `--advice`  |
| S14 | R7       | Indexing or slicing that can panic, `a[i]`                                   | Clippy, with `--advice`  |
| S15 | R5, R10  | A code change that no test or assertion notices                              | `cargo xtask check`      |
| S16 | R7       | An `Err(_) =>` arm: an error variant added later is handled there silently   | `tidy`                   |
| S17 | R7       | A variant of an `*Error` enum that nothing in its file constructs            | `tidy`                   |
| S18 | R7       | A `?` that can return after the function changed `self`                      | `tidy`                   |

How to treat them:

- **In code you're changing**, act on a suggestion when the fix is cheap and makes the code clearer. Otherwise leave it.
- **In code you aren't changing**, leave them alone.
- A suggestion never blocks finishing. When you judge one wrong for this code, leave it and list it under "Suggestions left" with the reason. Don't add exception comments for suggestions, unless the pattern is deliberate and repeated across a file (for example, a command-line tool that prints: `//! S13 exception: ...`).
- **S15 is the most valuable.** A missed mutant means a behavior nothing checks. Add a test or an assertion that fails on it. Some are "equivalent mutants": changes that really make no difference, like starting a ring buffer at index 1 instead of 0. Leave those, and name each one in your summary with the reason. A mutant that doesn't compile ("unviable") says nothing about the tests; the report shows those separately and leaves them out of the score.

---

## 7. Tools

| Command                              | What it does                                                                         |
| ------------------------------------ | ------------------------------------------------------------------------------------ |
| `cargo xtask test`                   | fmt, Clippy, tests in `dev` and `release-safe`, and `tidy`                           |
| `cargo test`                         | The tests in `dev` only: the fast loop while you work                                |
| `cargo clippy --all-targets`         | The Clippy rules. The hook doesn't run these; run them as you go                     |
| `cargo xtask tidy`                   | Per-file rules. Add `--advice` for the suggestions, including Clippy's               |
| `cargo xtask tidy --write-baseline`  | Records current counts in `tidy-baseline.txt`, for adopting the rules in old code    |
| `cargo xtask tidy --changed[=ref]`   | Only lines changed since `ref` (default `HEAD`) and untracked files; no baseline     |
| `cargo xtask mutate <file>`          | Mutation testing with cargo-mutants, in a copy of the project                         |
| `just fuzz <runs>`                   | Runs the `fuzz_*` tests for that many inputs each, in release-safe                   |
| `cargo xtask check`                  | Everything before done: test, changed lines, mutate, fuzz; writes a report           |
| `cargo +nightly miri test`           | Checks `unsafe` code for undefined behavior. Required for R9 exceptions              |

The hooks in `.claude/settings.json`:

- After each `Edit` or `Write`, `tidy --hook` lints the edited `.rs` file and applies the baseline. Rule violations go back to you as an error (exit status 2); suggestions go back as a note added to your context.
- After each shell command, it lints every line changed since `HEAD`, since a command can edit files too. It reports rule violations only, and only when the report changed since the last time.
- When you stop, `check --stop` blocks you once if code under `src/` changed since the last passing `cargo xtask check`.

The git hook in `.githooks/pre-commit` runs `cargo fmt --check` and `tidy --changed` on every commit.

---

## 8. Rust notes

- **`tidy` reads one file at a time**, from syntax alone. It can't see types, calls across files, or calls through traits. Clippy sees types. Review covers the rest.
- **Test code is code under `tests/`, in a `#[cfg(test)]` module, in a `#[test]` function, or in a file named `tests.rs` or `*_tests.rs`.** Test code may allocate, may `expect` and `unreachable!` without a proof, and doesn't count toward assertion density. Fuzz tests are `#[test]` functions, so the same holds for them. A file named `*_tests.rs` MUST be a `#[cfg(test)]` module: `tidy` trusts the name.
- **Edition 2024:** `let` chains (`if let Some(x) = a && x > 0`) are stable; use them instead of nesting.
- **`cargo test --profile release-safe` ignores `panic = "abort"`:** the test harness needs to unwind. `#[should_panic]` tests still work.

---

## 9. Before you finish

```bash
cargo xtask check
```

Then run `cargo xtask tidy --advice`.

Then confirm each item for the code you changed:

- [ ] No recursion, in functions or types. Every loop, iterator, queue, channel and buffer has a named limit.
- [ ] Allocation happens only in setup. New hot paths run in `tests/no_alloc.rs`.
- [ ] Every function is 60 lines or fewer and has the assertions it needs. Compound assertions are split.
- [ ] Input from outside the program is checked by returning errors, not by assertions.
- [ ] Every error is handled. No `.unwrap()` outside tests; every `.expect` states its proof.
- [ ] No new `unsafe`, mutable globals, trait objects, function pointers, macros, features or reflection, unless each has an exception.
- [ ] Indices, counts and sizes are named and converted explicitly, with `From`/`TryFrom`. Division shows its rounding.
- [ ] New behavior has tests: valid input, invalid input, and each limit. Code that reads outside input has a `fuzz_*` test.
- [ ] Failure paths are tested by making them fail, not by setting state by hand. Crash tests check that acknowledged writes survive.
- [ ] Suggestions in changed code are fixed or deliberately left.
- [ ] `cargo xtask check` passes, and you ran it yourself after your last change. Every missed mutant in its report is covered by a test, or named as equivalent with a reason.
- [ ] `tidy-baseline.txt` has no new lines or raised counts.
- [ ] No new dependencies, TODOs or stubs.
- [ ] You never skipped the pre-commit hook.

### Summary format

End your work with:

```markdown
**Changed:** <what and why, one line per file or area>
**Verified:** <commands you ran and their result, e.g. "cargo xtask check: pass">
**Check report:** <from target/check-report.txt: the result; each file's mutation score; each missed mutant and what you did about it; the fuzz runs>
**Exceptions added:** <ID, file:line, reason>, or "none"
**Suggestions left:** <ID, file:line, why>, or "none"
**Existing rule breaks left alone:** <RULE, file:line>, or "none"
**Not done / needs a decision:** <anything left>, or "none"
```
