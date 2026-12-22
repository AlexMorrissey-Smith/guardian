# AGENTS.md: Rust engineering rules (guardian)

This project follows guardian's rules: Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) for safety-critical code, plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to Rust. They apply to **every line of Rust you write or change**.

- **Rules** (R) are requirements. **Suggestions** (S) are advice: near-misses, and patterns that often lead to a broken rule.
- Never break a rule silently: meet it, or take an [exception](#3-exceptions).
- **Priorities: safety, then performance, then developer experience.** When unsure, choose the simpler code.
- MUST, MUST NOT, SHOULD and MAY are as in RFC 2119.

`guardian` checks what it can see mechanically, and each finding says what to do instead. A rule checked by "Review" binds as hard as the rest: you are the reviewer.

## 1. Quick reference

| ID  | Rule                                                             | Checked by                                                                                                                                                      |
| --- | ---------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| R1  | No recursion; simple control flow                                | `lint` within a file, and types that contain themselves                                                                                                         |
| R2  | Every loop, queue and buffer has a fixed upper bound             | `lint`: `loop`, `while true`, endless iterators, unbounded channels                                                                                             |
| R3  | No allocation after initialization; no large stack frames        | `lint`: allocating calls outside setup; Clippy: large stack arrays                                                                                              |
| R4  | Functions are 60 lines or fewer                                  | `lint`                                                                                                                                                          |
| R5  | Every function checks its inputs or result; no filler assertions | `lint`: density per file, assertions that can't fail                                                                                                            |
| R6  | Smallest possible scope; no mutable globals                      | `lint`: `static mut`, interior-mutable statics; Clippy: shadowing                                                                                               |
| R7  | Handle every error; validate every parameter                     | Clippy: `unwrap`, ignored results; `lint`: `Err(..) => {}`, proofs                                                                                              |
| R8  | No metaprogramming beyond the simple                             | `lint`: `macro_rules!`, proc macros, `Any`, `#[cfg(feature)]`                                                                                                   |
| R9  | One level of pointers; no function pointers; casts justified     | rustc: `unsafe_code`; `lint`: `dyn`, `fn` types, `&&T`, `Rc<RefCell>`                                                                                           |
| R10 | Tests pass in debug and safe builds; every check is clean        | `lint`: files no target reaches, tests that expect nothing, `#[ignore]` with no reason, `#[expect]` with no rule in its reason; `guardian check`: tests, Clippy |
| R11 | Lines are 100 columns or fewer                                   | rustfmt; `lint` for what rustfmt can't wrap                                                                                                                     |
| R12 | Split compound assertions                                        | `lint`                                                                                                                                                          |
| R13 | Simple, positive conditions                                      | Review                                                                                                                                                          |
| R14 | Index, count and size are different quantities                   | Review                                                                                                                                                          |
| R15 | Explicit options at call sites                                   | Review; Clippy: more than two `bool` parameters                                                                                                                 |
| R16 | Explicitly sized integers for data; checked conversions          | Clippy: `as` conversions                                                                                                                                        |
| R17 | Names carry meaning; units and qualifiers go last                | Review                                                                                                                                                          |
| R18 | Comments explain why                                             | Review                                                                                                                                                          |
| R19 | Large values are built in place and never copied                 | Clippy: large stack arrays, large values by value; review                                                                                                       |
| R20 | No new dependencies, no new TODOs                                | `lint`: `TODO`, `FIXME`, `XXX`; Clippy: `todo!`, `dbg!`                                                                                                         |
| R21 | No undefined behavior                                            | Clippy, in `unsafe` code an R9 exception allows; Miri; the compiler checks the rest                                                                             |
| R22 | Every buffer travels with its size                               | The language: slices carry their length                                                                                                                         |
| R24 | Ownership and lifetime are explicit                              | The borrow checker; review for `Rc` and `'static`                                                                                                               |
| R25 | Shared state is atomic or locked                                 | The compiler: `Send` and `Sync`; review                                                                                                                         |

## 2. Workflow

### Before writing code

- Run `rustc --version`: this project uses **edition 2024**. Before you use a `std` API you haven't confirmed, check it with `cargo doc --open` or the source under `rustc --print sysroot`.

- Read the code around your change: its limits (`*_max`), error types, assertions and owners. Follow them.
- **Decide limits and owners first.** Every loop, queue and buffer gets a named maximum, and every resource an owner, before you write it.

### While writing code

- Write the assertions with the code: what must be true on entry, and what is true on exit.
- Add a test with each behavior change, including one with invalid input.
- Apply the rules to code you add or change. **Don't refactor untouched code** to comply: fix a break in a function you're changing if the fix is small, otherwise list it in your summary.
- **Read guardian's output after every edit.** A rule finding comes back as an error: fix it before you move on. A suggestion comes back as a note. If nothing reports after your edits, no hook is running: run `guardian lint --changed` yourself.

### Before you say you're done

- Run `guardian check`. It MUST pass. If you can't run it, say so; never claim it passed.
- `guardian check` runs the tests, the doctests, `cargo fmt --check` and Clippy. Then the call graph, mutants of the functions you changed, and fuzzing.
- Act on the suggestions `guardian lint --advice` shows in code you changed, where the fix is cheap.
- Go through the [checklist](#10-before-you-finish) and write the [summary](#summary-format).

### Never weaken a check

MUST NOT delete an assertion, raise a limit, add an exception to get past a finding, raise a baseline count, skip a git hook (`--no-verify`), or change guardian's or the project's check configuration. **If a check seems wrong, stop and ask.** If no one will answer, write the code the check wants; if you can't, record the conflict and your choice in your summary.

- The project's check configuration is `Cargo.toml`'s profiles and `[lints]`, `clippy.toml`, `rustfmt.toml`, `.cargo/` and `.githooks/`. Don't edit them.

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

**Found by Clippy or rustc:** `#[expect]`, never `#[allow]`, with the rule in the reason.

```rust
#[expect(clippy::cast_possible_truncation, reason = "R16 exception: masked to 8 bits above")]
```

`#[expect]` fails the build when the lint stops firing, so stale exceptions get removed. `#[allow]` is itself reported.

- `.expect("...")` and `unreachable!` take a proof, not an exception: the `.expect` message, or for `unreachable!` its message or a comment above, of at least 4 words. `.expect("new() reserved a slot for every event")`, not `.expect("should not fail")`.

## 4. The Power of Ten rules

### R1: No recursion; simple control flow

**Why:** recursion makes stack depth unbounded, and tools can't prove it ends.

- No recursion, direct or indirect. Use a loop over an explicit stack of fixed size.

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

### R2: Every loop, queue and buffer has a fixed upper bound

**Why:** a bound turns a hang into a crash that names the bug.

- A loop over a collection or a closed range is bounded. Any other loop's bound is a constant, or asserted before the loop, and running out of it is a bug.
- **Count passes, not items:** pulling from an iterator takes one more pass than there are items, to see the end.
- An endless loop is allowed only for a top-level event or server loop, with an R2 exception.
- **Limit everything:** queues, buffers, retries, connections, message sizes, path lengths. At the limit return an error; never grow.
- Queue outside events up to a limit and process them in batches, at your own pace.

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

### R3: No allocation after initialization; no large stack frames

**Why:** run-time allocation makes timing unpredictable and can fail mid-operation.

- Compute the worst case, reserve it during setup, and never allocate again. Prefer fixed-size arrays.
- Only setup code allocates: functions whose names start with `new`, `init`, `with_capacity`, `create`, `setup`, `build` or `test`, plus `main` and tests. **The name is a promise:** `setupAndRun` allocates while running. Split setup from the run.
- No array of 4096 bytes or more on the stack: put it in the struct that owns it.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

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

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be checked as a unit.

- Count every line from the signature to the closing brace.
- To split, **keep control flow and state changes in the parent**; move straight-line work into helpers that compute and return. Leaf functions are pure.
- Prefer simpler return types: each step from "returns nothing" to "returns a value that can fail" adds cases every caller must handle.

- Simpler return types, in order: `()`, `bool`, `u32`, `Option<u32>`, `Result<u32, E>`. Leaf functions take `&self`, not `&mut self`.

### R5: Every function checks its inputs or result; no filler assertions

**Why:** an assertion turns a hidden bug into a crash where things first went wrong.

- **Each function over 5 lines asserts something that could be false** about its arguments, result or state. Each file averages 2 or more per non-test function.
- **No filler:** an assertion that can't fail (an unsigned value `>= 0`, a value assigned on the line above) breaks the rule. A function whose only possible assertions are filler should merge into its caller.
- Assert what must be true and what must never happen. Check important properties twice: before writing a record and after reading it back.
- Write implications as one-line ifs: `if (is_leader) assert(term > 0);`. Assert relationships between constants at compile time.
- No side effects in assertions.
- **Assertions catch programmer errors; errors handle bad input.** Never assert on data from files, the network, users, the environment or foreign code.
- Tests are exempt: they check with expectations.

- **Use `assert!`, not `debug_assert!`:** `assert!` runs in every profile. `debug_assert!` is only for a check too slow for release, with a comment saying so.
- A failing `assert!` in a `const` block is a compile error:

```rust
const _: () = {
    assert!(NODE_COUNT_MAX <= 1 << 16); // Node indices are u16.
    assert!(size_of::<Header>() == 64); // One cache line.
};
```

- **Prefer types that make the assertion unnecessary:** `NonZeroU32`, an enum instead of a `u8` code, a newtype whose constructor validates.

### R6: Smallest possible scope; no mutable globals

**Why:** the fewer variables in scope, the fewer things can be wrong at any line.

- Prefer constants. Declare each variable just before its first use, in the narrowest block.
- No mutable global state without an R6 exception. Pass state in.
- Store a value once; don't keep copies or aliases that can drift. Check a value right before you use it.
- Reused buffers leak old data: zero what you send, or track exactly what is valid.

- Mutable global state is `static mut`, a `static` holding a `Cell`, `RefCell`, `Mutex`, `RwLock`, `OnceLock`, `LazyLock` or atomic, or `thread_local!`.
- Don't shadow a name with an unrelated value (Clippy: `shadow_unrelated`). Rebinding to refine the same value (`let input = input.trim();`) is fine.
- Prefer `pub(crate)` to `pub`.

### R7: Handle every error; validate every parameter

**Why:** most catastrophic production failures come from mishandled non-fatal errors.

- Never discard an error silently. A discard needs a comment saying why it doesn't matter.
- Public functions declare their exact errors, and no errors they can't produce (S17).
- Handle each error where there's context to handle it. When matching on errors or enums, name every case (S16).
- **A failed operation leaves nothing behind:** undo each earlier step (S18), and test it.
- Check parameters: assertions for programmer errors, returned errors for bad input.

- No `.unwrap()` outside tests: use `?`, handle the case, or `.expect("<proof>")`.
- No discarded `Result` (`let _ = f();`, `.ok();`) without a comment saying why it doesn't matter.
- No `Err(_) => {}`. `Err(error) => return Err(error.into())` is fine; naming each variant is better (S16).
- **Public functions return a concrete error enum,** not `Box<dyn Error>` or `anyhow::Error`. `anyhow` MAY be used in `main` and tools.
- No `_ =>` arm over an enum (Clippy: `wildcard_enum_match_arm`). Mark results that must not be ignored `#[must_use]`.
- **Don't leave `self` half-updated:** `Drop` releases resources when `?` returns early, but can't undo a change to state that outlives the call. Do the fallible work first (S18).
- **Panics abort** (`panic = "abort"` in every profile). Don't `catch_unwind` to keep going. Prefer `get(i)` where an out-of-range index is input, not a bug.

### R8: No metaprogramming beyond the simple

**Why:** generated code is hard to read and check; this is Power of Ten's preprocessor rule.

- No reflection or code generation outside a module that exists for it, marked with a file-wide R8 exception.
- Prefer concrete types. A simple generic container is fine; computation in the type system is not.
- No build options or feature flags unless asked: each doubles the configurations to test.

- No `macro_rules!` or procedural macros outside a module that exists for them. `#[derive]` of standard traits is fine.
- No reflection (`Any`, `TypeId`, `type_name`) outside such a module.
- No Cargo features, `#[cfg(feature = ...)]` or `build.rs` unless asked. `#[cfg(test)]` and platform `cfg`s are fine.
- A generic parameter with one or two trait bounds is fine. Avoid trait-level computation.

### R9: One level of pointers; no function pointers; casts justified

**Why:** each level of indirection can dangle, alias or be null, and tools can't follow it.

- At most one level of pointers. A slice of slices is fine.
- **Link objects by index into an array, not by pointer:** indices are bounds-checked, serializable and stable when the array moves.
- No function pointers or hand-written vtables: dispatch with an enum and a `switch`.
- Each pointer cast needs an R9 exception saying why it is valid.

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

- `guardian check` runs the tests, doctests included, in `dev`, and in `release-safe` if the project defines it: optimized, with overflow checks and debug assertions on. That profile is what ships. Then `cargo fmt --check` and Clippy, on every package of the workspace. A package with its own `[lints]` keeps its own levels; any other gets guardian's, the same that `guardian init rust` writes. Any Clippy warning fails it, wherever it is.
- Dead code is a warning, so it fails: every public item is used by a test.
- **Cargo compiles only the files a target reaches.** A new file needs its `mod`: without it, neither the code nor its tests are built, and the compiler says nothing.
- Each test can fail for a wrong result: it asserts, unwraps or uses `?`, itself or in a helper. `#[ignore]` says why: `#[ignore = "runs for 20 minutes"]`.
- What reads a clock, a random source, the environment, files or the network takes it from its caller, so a test can choose it (S28).
- **Fuzz:** a `#[test] fn fuzz_<name>()` feeds the code seeded random input. Or, for coverage-guided fuzzing, a cargo-fuzz `fuzz/` directory (it needs a nightly toolchain).
- **No allocation:** each hot path runs in the counting-allocator test after setup, if the project has one (R3).
- Generic code over `impl Write` or `impl Read` makes failures easy to inject without `dyn`.

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- No exceptions. Let the formatter wrap a trailing-comma list, or name a long expression.

- rustfmt indents with tabs and wraps code at 100 columns, a tab counting as 4, but not strings or comments. Split a long string with `concat!` or a `\` continuation.

### R12: Split compound assertions

- When a split assertion fails, it says which condition broke.

### R13: Simple, positive conditions

- `if (index < count)`, not `if (!(index >= count))`: negations hide off-by-one errors.
- Nest a compound condition when its parts mean different things. Decide on purpose whether each `if` needs an `else`; if the other case can't happen, assert that.

### R14: Index, count and size are different quantities

- An **index** starts at 0, a **count** at 1, a **size** is count × unit size. Convert explicitly (`count = index + 1`) and name each for what it is: `event_index`, `event_count`, `event_size`.
- When a division's rounding matters, say which: exact, floor or ceiling.

- Where mixing them up would be costly, make them types: `struct EventIndex(u16);`.
- Show rounding with `div_ceil` or `div_euclid` instead of `/`.

### R15: Explicit options at call sites

- Pass options explicitly; library defaults change. When two arguments of one type could be swapped, take an options struct.

- `Options { retries: 3, timeout_ms: 500 }`, not `..Default::default()` (S6).
- **An enum, not a `bool` parameter:** `open(path, Mode::ReadOnly)`, not `open(path, true)`.

### R16: Explicitly sized integers for data; checked conversions

- Sized types for fields, stored or sent data, and bounded counts and indices; the platform size type only for lengths and indexing. Pick the smallest type that holds the limit, assert it at compile time, convert with a check.

- **No `as` between numbers** (Clippy: `as_conversions`). `From` where the conversion can't fail, `TryFrom` where it can.

### R17: Names carry meaning; units and qualifiers go last

- **No abbreviations:** `index`, `count`, `source`, `target`. Short numeric loop counters are fine.
- **Units and qualifiers last:** `latency_ms_max`, `node_count_max`.
- Nouns over adjectives. Helpers take their caller's name as prefix (`readSector`, `readSectorCallback`). Callbacks go last. Files open with what matters most.

- `snake_case` functions, variables and fields; `UpperCamelCase` types; `SCREAMING_SNAKE_CASE` constants. A file runs: types, their `impl`, free functions, tests.

### R18: Comments explain why

- Say why the code is this way, or what reading it won't show. Don't narrate.
- Sentences, with a capital and a full stop; end-of-line comments may be phrases.
- Every limit says where its value comes from.

### R19: Large values are built in place and never copied

- Initialize a large struct (a kilobyte or more) in its final home, through a pointer. Don't copy it afterward: others may point into it.

- Pass values over 16 bytes by reference unless the function consumes them (Clippy: `large_types_passed_by_value`).
- Rust doesn't guarantee building in place. Build large values on the heap (`vec![...].into_boxed_slice()`), and box large enum variants (Clippy: `large_enum_variant`). Leave large structs `!Clone` unless copies are needed.

### R20: No new dependencies, no new TODOs

- No new dependency without asking. No `TODO`, `FIXME`, `XXX` or stubs: finish, or stop and report what's left.
- Write project scripts in Rust, not shell.

- A dependency is any crate in any `Cargo.toml`, dev-dependencies included.
- No `todo!()`, `unimplemented!()` or `dbg!()` either.

## 6. Memory, ownership and threads

### R21: No undefined behavior

**Why:** the compiler assumes undefined behavior never happens, so a bug that triggers it can do anything, far from where it is.

- Know which operations the language leaves undefined, and never rely on how one behaves today.

- Safe Rust has none, so this is about `unsafe` code that an R9 exception allows. Each block does one unsafe operation, under a `// SAFETY:` comment that says why it is valid (Clippy: `undocumented_unsafe_blocks`, `multiple_unsafe_ops_per_block`). An `unsafe fn` uses `unsafe` blocks inside too.
- Run it under Miri. Most undefined behavior passes every other test.

### R22: Every buffer travels with its size

- A pointer to many elements travels with its count. Prefer a type that carries both.
- Check the space left before each write: `size - used`, after asserting `used <= size`. `used + length > size` can overflow.

- A slice carries its length. Raw pointers with lengths belong in an R9 exception at an FFI boundary.

### R24: Ownership and lifetime are explicit

- **Each resource has one owner** (memory, files, sockets, locks), which releases it once, in `deinit`.
- Pair every `init` with a `deinit`, and release right next to where you acquire.
- A borrowed reference doesn't outlive the call unless the function's documentation says how long it keeps it.
- Don't hand out pointers into a container that can move: return an index, or a copy.

- The borrow checker enforces single ownership. Release resources by `Drop`, and keep the owner's lifetime visible: avoid `'static` and `Rc` to dodge it.

### R25: Shared state is atomic or locked

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded queue.
- Shared data is atomic, or guarded by exactly one lock, and the code says which lock guards what.
- Atomics name their memory ordering.
- Code that runs on several threads has a test that runs it on several.

- The compiler enforces `Send` and `Sync`. Atomics name their `Ordering` on every operation; a `Mutex` guards the data it holds, so put the guarded fields inside it.

## 7. Suggestions

| ID  | Protects | Fires on                                                                             | Found by                                                                             |
| --- | -------- | ------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------ |
| S1  | R4       | A function at 80% of the length limit                                                | `lint`                                                                               |
| S2  | R5       | A function over 5 lines with no assertions                                           | `lint`                                                                               |
| S3  | R13      | A negated condition, `!(...)`                                                        | `lint`                                                                               |
| S4  | R13      | An `if` / `else if` chain of three or more branches                                  | `lint`                                                                               |
| S5  | R14      | A plain `/` on integers                                                              | Clippy                                                                               |
| S6  | R15      | Options left unnamed at the call site                                                | `lint`: `..Default::default()`                                                       |
| S7  | R15      | Parameters a call can mix up: two adjacent of one number or `bool` type, or too many | `lint`: two adjacent of one type; Clippy: more than seven                            |
| S8  | R16      | A platform-sized integer in a struct field                                           | `lint`: `usize`                                                                      |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`)                        | `lint`                                                                               |
| S10 | R17      | A `max_` or `min_` prefix                                                            | `lint`                                                                               |
| S12 | R7       | Error propagation written the long way                                               | Clippy: `question_mark`                                                              |
| S13 | R20      | Printing outside a test                                                              | Clippy: `println!`, `eprintln!`                                                      |
| S15 | R5, R10  | A code change that no test or assertion notices                                      | `mutate`                                                                             |
| S16 | R7       | A catch-all over errors or enum values                                               | `lint`: `Err(_) =>`                                                                  |
| S17 | R7       | A declared error nothing produces                                                    | `lint`: `*Error` variant                                                             |
| S18 | R7, R24  | A failure path that leaves state half-changed                                        | `lint`: a `?` after a change to `self`                                               |
| S23 | R7       | Indexing or slicing that can panic                                                   | Clippy                                                                               |
| S26 | R2       | A `while` whose bound isn't clear                                                    | `lint`: a `while` that doesn't count or go through an iterator, with no comment      |
| S28 | R10      | A clock, random source or I/O that a test can't replace                              | `lint`: `Instant::now`, `rand`, `std::env`, `std::fs` and `std::net`, outside `main` |
| S29 | R10      | A round trip that no test makes                                                      | `lint`: `encode`/`decode` and the like, in a file with tests                         |

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".

## 8. Tools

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

## 9. Rust notes

- **guardian's per-file checks read syntax only.** They can't see types; Clippy can.
- **Test code** is code under `tests/`, in a `#[cfg(test)]` module, in a `#[test]` function, or in a file named `tests.rs` or `*_tests.rs`. Test code may allocate, may `expect` and `unreachable!` without a proof, and doesn't count toward assertion density. A file named `*_tests.rs` MUST be a `#[cfg(test)]` module.
- **Edition 2024:** `let` chains (`if let Some(x) = a && x > 0`) are stable; use them instead of nesting.
- **`cargo test --profile release-safe` ignores `panic = "abort"`:** the test harness needs to unwind. `#[should_panic]` tests still work.

## 10. Before you finish

For the code you changed:

- [ ] No recursion. Every loop, queue and buffer has a named limit. Only setup allocates.
- [ ] Every function is 60 lines or fewer, with real, split assertions.
- [ ] Outside input is checked with errors; every error is handled; every proof says what was checked.
- [ ] Every resource has one owner; a failure partway leaves nothing behind.
- [ ] Tests cover valid input, invalid input, each limit and each failure path.
- [ ] `guardian check` passes, run by you after your last change.
- [ ] No new baseline counts, dependencies, TODOs or stubs; no skipped hooks.

### Summary format

```markdown
**Changed:** <what and why, one line per file or area>
**Verified:** <commands you ran and their result>
**Check report:** <the result of `guardian check`, and each step that failed and what you did>
**Exceptions added:** <ID, file:line, reason>, or "none"
**Suggestions left:** <ID, file:line, why>, or "none"
**Existing rule breaks left alone:** <ID, file:line>, or "none"
**Not done / needs a decision:** <anything left>, or "none"
```
