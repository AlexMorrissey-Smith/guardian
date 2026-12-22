## Workflow

### Before writing code

<!-- first -->

- Run `rustc --version`: this project uses **edition 2024**. Before you use a `std` API you haven't confirmed, check it with `cargo doc --open` or the source under `rustc --print sysroot`.

### Before you say you're done

<!-- replace -->

- Run `{{check}}`. It MUST pass. If you can't run it, say so; never claim it passed.
- `{{check}}` runs the tests, the doctests, `cargo fmt --check` and Clippy. Then the call graph, mutants of the functions you changed, and fuzzing.
- Act on the suggestions `{{advice}}` shows in code you changed, where the fix is cheap.
- Go through the [checklist](#10-before-you-finish) and write the [summary](#summary-format).

### Never weaken a check

- The project's check configuration is `Cargo.toml`'s profiles and `[lints]`, `clippy.toml`, `rustfmt.toml`, `.cargo/` and `.githooks/`. Don't edit them.

## Exceptions

**Found by Clippy or rustc:** `#[expect]`, never `#[allow]`, with the rule in the reason.

```rust
#[expect(clippy::cast_possible_truncation, reason = "R16 exception: masked to 8 bits above")]
```

`#[expect]` fails the build when the lint stops firing, so stale exceptions get removed. `#[allow]` is itself reported.

- `.expect("...")` and `unreachable!` take a proof, not an exception: the `.expect` message, or for `unreachable!` its message or a comment above, of at least {{proof_words_min}} words. `.expect("new() reserved a slot for every event")`, not `.expect("should not fail")`.

### R1

- That includes recursion through trait methods and closures.
- **No recursive types.** A type that contains itself (`struct Node { next: Option<Box<Node>> }`) recurses even when your code doesn't: the generated `Drop`, and derived `Clone`, `Debug`, `PartialEq` and `Hash`, all walk it recursively, and a long enough list overflows the stack when dropped. Store the values in one array and link them by index (R9).
- `?`, `let ... else`, labeled `break` and `continue`, and early `return` are fine.

```rust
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

### R2

- The endless forms are `loop` and `while true`. Every `while` and `while let` needs a bound; `while let Some(x) = stack.pop()` is bounded only if the pushes are.
- A `while` that doesn't count (`while i < n { …; i += 1; }`), go through an iterator or empty a collection that its body never names says what ends it, in a comment or an assertion on the line above (S26).
- **Iterators can be endless:** `0..`, `.cycle()`, `iter::repeat`, `repeat_with`, `from_fn` and `successors`. Bound each with `.take(LIMIT)`.
- **Channels have a capacity:** `sync_channel(LIMIT)`, not `channel()` or `unbounded_channel()`. Bound spawned tasks with a fixed worker pool.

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

### R3

- Rust hides allocation: `Vec::push`, `format!`, `to_string()`, `collect()` and `Box::new` all allocate. guardian flags allocating constructors, allocating methods and `vec!`/`format!` outside setup, and a setup name with `_and_` in it.
- **At run time,** a test with a counting global allocator, such as `tests/no_alloc.rs`, fails if a hot path allocates after setup. If the project has one, add each new hot path to it: it catches a `push` past capacity, which no lint can see.
- Reserve in `new`, and assert the capacity before each `push`:

```rust
pub fn push(&mut self, event: Event) -> Result<(), QueueFull> {
    if self.events.len() == self.limit() {
        return Err(QueueFull);
    }
    assert!(self.events.capacity() >= self.limit()); // So push_back doesn't allocate.
    self.events.push_back(event);
    Ok(())
}
```

- `Box::new([0; N])` builds the array on the stack first. Use `vec![0; N].into_boxed_slice()`.
- Use `try_reserve` where allocation failure must be handled rather than abort.

### R4

- Simpler return types, in order: `()`, `bool`, `u32`, `Option<u32>`, `Result<u32, E>`. Leaf functions take `&self`, not `&mut self`.

### R5

- **Use `assert!`, not `debug_assert!`:** `assert!` runs in every profile. `debug_assert!` is only for a check too slow for release, with a comment saying so.
- A failing `assert!` in a `const` block is a compile error:

```rust
const _: () = {
    assert!(NODE_COUNT_MAX <= 1 << 16); // Node indices are u16.
    assert!(size_of::<Header>() == 64); // One cache line.
};
```

- **Prefer types that make the assertion unnecessary:** `NonZeroU32`, an enum instead of a `u8` code, a newtype whose constructor validates.

### R6

- Mutable global state is `static mut`, a `static` holding a `Cell`, `RefCell`, `Mutex`, `RwLock`, `OnceLock`, `LazyLock` or atomic, or `thread_local!`.
- Don't shadow a name with an unrelated value (Clippy: `shadow_unrelated`). Rebinding to refine the same value (`let input = input.trim();`) is fine.
- Prefer `pub(crate)` to `pub`.

### R7

- No `.unwrap()` outside tests: use `?`, handle the case, or `.expect("<proof>")`.
- No discarded `Result` (`let _ = f();`, `.ok();`) without a comment saying why it doesn't matter.
- No `Err(_) => {}`. `Err(error) => return Err(error.into())` is fine; naming each variant is better (S16).
- **Public functions return a concrete error enum,** not `Box<dyn Error>` or `anyhow::Error`. `anyhow` MAY be used in `main` and tools.
- No `_ =>` arm over an enum (Clippy: `wildcard_enum_match_arm`). Mark results that must not be ignored `#[must_use]`.
- **Don't leave `self` half-updated:** `Drop` releases resources when `?` returns early, but can't undo a change to state that outlives the call. Do the fallible work first (S18).
- **Panics abort** (`panic = "abort"` in every profile). Don't `catch_unwind` to keep going. Prefer `get(i)` where an out-of-range index is input, not a bug.

### R8

- No `macro_rules!` or procedural macros outside a module that exists for them. `#[derive]` of standard traits is fine.
- No reflection (`Any`, `TypeId`, `type_name`) outside such a module.
- No Cargo features, `#[cfg(feature = ...)]` or `build.rs` unless asked. `#[cfg(test)]` and platform `cfg`s are fine.
- A generic parameter with one or two trait bounds is fine. Avoid trait-level computation.

### R9

- **No `unsafe`** (rustc: `unsafe_code`). Code that needs it takes an R9 exception, a `// SAFETY:` comment on every `unsafe` block, and runs under Miri: `cargo +nightly miri test`.
- No `&&T` or `&mut &T`. A slice of slices is fine.
- No `dyn Trait`, `Box<dyn Fn>` or `fn(u8) -> u8`. Closures passed to generic functions (`impl Fn`, `iter().map(...)`) are fine: the call graph stays visible.
- No `Rc<RefCell<T>>` or `Weak` links: use indices. Accept `std`'s own trait objects (`&mut dyn Write`) where you must; don't create new ones.

```rust
enum Operation { Add, Subtract }

fn apply(operation: Operation, a: u32, b: u32) -> u32 {
    match operation {
        Operation::Add => a.wrapping_add(b),
        Operation::Subtract => a.wrapping_sub(b),
    }
}
```

### R10

- `{{check}}` runs the tests, doctests included, in `dev`, and in `release-safe` if the project defines it: optimized, with overflow checks and debug assertions on. That profile is what ships. Then `cargo fmt --check` and Clippy, on every package of the workspace. A package with its own `[lints]` keeps its own levels; any other gets guardian's, the same that `guardian init rust` writes. Any Clippy warning fails it, wherever it is.
- Dead code is a warning, so it fails: every public item is used by a test.
- **Cargo compiles only the files a target reaches.** A new file needs its `mod`: without it, neither the code nor its tests are built, and the compiler says nothing.
- Each test can fail for a wrong result: it asserts, unwraps or uses `?`, itself or in a helper. `#[ignore]` says why: `#[ignore = "runs for 20 minutes"]`.
- What reads a clock, a random source, the environment, files or the network takes it from its caller, so a test can choose it (S28).
- **Fuzz:** a `#[test] fn fuzz_<name>()` feeds the code seeded random input. Or, for coverage-guided fuzzing, a cargo-fuzz `fuzz/` directory (it needs a nightly toolchain).
- **No allocation:** each hot path runs in the counting-allocator test after setup, if the project has one (R3).
- Generic code over `impl Write` or `impl Read` makes failures easy to inject without `dyn`.

### R11

- rustfmt indents with tabs and wraps code at 100 columns, a tab counting as 4, but not strings or comments. Split a long string with `concat!` or a `\` continuation.

### R14

- Where mixing them up would be costly, make them types: `struct EventIndex(u16);`.
- Show rounding with `div_ceil` or `div_euclid` instead of `/`.

### R15

- `Options { retries: 3, timeout_ms: 500 }`, not `..Default::default()` (S6).
- **An enum, not a `bool` parameter:** `open(path, Mode::ReadOnly)`, not `open(path, true)`.

### R16

- **No `as` between numbers** (Clippy: `as_conversions`). `From` where the conversion can't fail, `TryFrom` where it can.

### R17

- `snake_case` functions, variables and fields; `UpperCamelCase` types; `SCREAMING_SNAKE_CASE` constants. A file runs: types, their `impl`, free functions, tests.

### R19

- Pass values over 16 bytes by reference unless the function consumes them (Clippy: `large_types_passed_by_value`).
- Rust doesn't guarantee building in place. Build large values on the heap (`vec![...].into_boxed_slice()`), and box large enum variants (Clippy: `large_enum_variant`). Leave large structs `!Clone` unless copies are needed.

### R20

- A dependency is any crate in any `Cargo.toml`, dev-dependencies included.
- No `todo!()`, `unimplemented!()` or `dbg!()` either.

### R21

- Safe Rust has none, so this is about `unsafe` code that an R9 exception allows. Each block does one unsafe operation, under a `// SAFETY:` comment that says why it is valid (Clippy: `undocumented_unsafe_blocks`, `multiple_unsafe_ops_per_block`). An `unsafe fn` uses `unsafe` blocks inside too.
- Run it under Miri. Most undefined behavior passes every other test.

### R22

- A slice carries its length. Raw pointers with lengths belong in an R9 exception at an FFI boundary.

### R24

- The borrow checker enforces single ownership. Release resources by `Drop`, and keep the owner's lifetime visible: avoid `'static` and `Rc` to dodge it.

### R25

- The compiler enforces `Send` and `Sync`. Atomics name their `Ordering` on every operation; a `Mutex` guards the data it holds, so put the guarded fields inside it.

## Suggestions

<!-- replace -->

{{suggestions_table}}

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".

## Tools

| Command                    | What it does                                                                                       |
| -------------------------- | -------------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`  | The rules guardian checks from syntax. `--advice` adds suggestions; `--changed` only changed lines |
| `guardian check`           | Tests and doctests in `dev` and `release-safe`, `cargo fmt --check`, Clippy, changed lines, call graph, mutants, fuzzing |
| `guardian mutate [--changed] [file...]` | Mutation testing, in copies of the workspace; `--changed` keeps only changed functions |
| `guardian fuzz [--runs n]` | The `fuzz_*` tests and cargo-fuzz targets |
| `guardian report`          | The findings ranked as a plan of work, in `.guardian/report.md`                                    |
| `guardian baseline`        | Records today's counts in `guardian-baseline.txt`                                                  |
| `cargo test`               | The project's tests: the fast loop while you work                                                  |
| `cargo clippy`             | The checks that need types. Run `cargo clippy --all-targets` as you go                             |
| `cargo +nightly miri test` | Checks `unsafe` code for undefined behaviour. Required with an R9 exception                        |

`guardian callgraph`, which `check` runs too, finds recursion across the files of a crate (R1) and large stack arrays (R3, S14), in every library, binary and test target. It can't see recursion through another crate. It builds in `.guardian/rust/ir-target`. It also builds each binary, or each library's tests where there is no binary, whole with fat LTO in `.guardian/rust/stack-target`, and says how much stack `main`, each thread and each exported function can use. `check` does that only with `stack = true` under `[callgraph.rust]` in `guardian.toml`. Mutation testing builds most mutants into one program and runs each in the tests that reach it; `check` tries only the functions you changed. A test MUST pass in a copy of the workspace with no `.git`. Seeded fuzz tests read their number of inputs from the environment variable `FUZZ_RUNS`. Clippy with guardian's levels builds in `.guardian/rust/target`, and with no `Cargo.lock`, runs everything in a copy in `.guardian/rust/copy`, so nothing of the project's changes. The edit hook checks each file as you save it; a file that can't be parsed yet gets a note, not a block.

## Rust notes

- **guardian's per-file checks read syntax only.** They can't see types; Clippy can.
- **Test code** is code under `tests/`, in a `#[cfg(test)]` module, in a `#[test]` function, or in a file named `tests.rs` or `*_tests.rs`. Test code may allocate, may `expect` and `unreachable!` without a proof, and doesn't count toward assertion density. A file named `*_tests.rs` MUST be a `#[cfg(test)]` module.
- **Edition 2024:** `let` chains (`if let Some(x) = a && x > 0`) are stable; use them instead of nesting.
- **`cargo test --profile release-safe` ignores `panic = "abort"`:** the test harness needs to unwind. `#[should_panic]` tests still work.

## Before you finish

<!-- replace -->

For the code you changed:

- [ ] No recursion. Every loop, queue and buffer has a named limit. Only setup allocates.
- [ ] Every function is {{function_lines_max}} lines or fewer, with real, split assertions.
- [ ] Outside input is checked with errors; every error is handled; every proof says what was checked.
- [ ] Every resource has one owner; a failure partway leaves nothing behind.
- [ ] Tests cover valid input, invalid input, each limit and each failure path.
- [ ] `{{check}}` passes, run by you after your last change.
- [ ] No new baseline counts, dependencies, TODOs or stubs; no skipped hooks.

### Summary format

<!-- replace -->

```markdown
**Changed:** <what and why, one line per file or area>
**Verified:** <commands you ran and their result>
**Check report:** <the result of `{{check}}`, and each step that failed and what you did>
**Exceptions added:** <ID, file:line, reason>, or "none"
**Suggestions left:** <ID, file:line, why>, or "none"
**Existing rule breaks left alone:** <ID, file:line>, or "none"
**Not done / needs a decision:** <anything left>, or "none"
```
