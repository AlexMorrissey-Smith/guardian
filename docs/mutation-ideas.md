# Ideas for `guardian mutate` from zentinel and cargo-mutants

2026-12-19. Sources: [zentinel](https://github.com/oly-wan-kenobi/zentinel) (docs/MUTATOR_SPEC.md,
TEST_SELECTION.md, DOCTEST_SPEC.md) and the [cargo-mutants book](https://github.com/sourcefrog/cargo-mutants/tree/main/book/src).

**Status, 2026-12-19:** items 1 to 6 are done; see "What was done" at the end. "Maybe" and
"Not taking" are unchanged.

Neither tool should replace guardian. On the hard parts guardian is already ahead: the
combined build, test selection from the call graph, saved results, `--changed`, and
`accepted-mutants.txt`. zentinel builds every mutant from a cold cache and runs the whole
test command. What's worth taking is a cheap pre-filter, a few new kinds of mutant, and some
smaller touches.

Suggested order:

1. AstGen pre-filter (zentinel)
2. Default-return mutants (cargo-mutants)
3. Zig-specific mutants: `orelse`, `catch`, `errdefer`, literal and range boundaries (zentinel)
4. A skip list for calls that only affect speed (cargo-mutants)
5. Deleting `switch` prongs (cargo-mutants)
6. A hint on each survivor (zentinel)

Item 1 comes first because 2, 3 and 5 all add mutants that may not compile, and each of
those currently costs a rebuild round of the combined build.

---

## 1. Drop mutants that can't compile before building

**Problem.** Taking out a statement often leaves a local unused or never mutated:

```zig
var x = a.len * b;
x += 1;           // taken out: `x` is now never mutated
self.count = x;   // taken out too: `x` is now unused
```

Zig rejects both in AstGen, before semantic analysis. In the combined build
(`src/mutate/combined.rs`), a copy that doesn't compile is counted as not compiling and the
rest are built again, up to `ROUNDS_MAX` (50) rounds. Each such mutant costs a whole build.
Outside the combined build it still costs one compile.

**What zentinel does.** For the operators that can orphan a name, it applies the mutant in
memory and lowers the file with the pinned Zig's `std.zig.AstGen` (what `zig ast-check`
does). A mutant whose file no longer lowers is dropped before anything runs. To keep this
cheap it lowers only the enclosing top-level declaration, with a `const name = 0;` stand-in
for each other top-level name it uses. A file that doesn't lower even unmutated keeps all its
mutants, since the failure then says nothing about the mutation.

**For guardian.**

- After `languages::zig::mutants::mutants(text)`, for each mutant that removes a
  statement, or replaces an expression or block (items 2, 3 and 5), write the mutated text
  and run `zig ast-check -` on it through stdin. Exit 1 means drop the mutant and count it
  as filtered. One-token swaps (`<`→`<=` and so on) can't orphan a name, so skip them.
- Measured: `zig ast-check` takes about 27 ms per call (hyperfine, 3 warm-ups), almost all
  of it process startup. Run the checks on the workers' pool. A few thousand candidates
  then take a few seconds, against a full build per round today.
- Cheaper variant: cut the text down to the enclosing function plus stubs, as zentinel
  does. It's probably not needed at 27 ms a call. Try the whole file first.
- Run `zig ast-check` on the unmutated file once. If it fails, keep every mutant of that
  file, as zentinel does.
- Save the verdict in `.guardian/mutants.txt` with the result, so it isn't recomputed
  (the file hash already covers this).
- Report the count on the summary line, e.g. `12 left out: wouldn't compile`, so the score
  stays honest.
- This only catches AstGen errors (unused names, never-mutated `var`, some syntax). Type
  errors still reach the build. That's fine: those stay `NoCompile`.

**Tests.** A file with `var x = a; x += 1; return x;`: taking out `x += 1;` is dropped, while
`+=`→`-=` is kept. A file that already fails `ast-check` keeps all its mutants.

**Open question.** How many of gui's mutants this saves isn't known: the last run's counts
aren't kept. Log `NoCompile` per kind for one run before and after.

---

## 2. Default-return mutants (whole function body)

**Idea (cargo-mutants' `FnValue`).** Replace a function's body with a plain value of its
return type. This catches a function whose result no test checks, or whose side effects no
test sees. It's cargo-mutants' most useful kind, and guardian has nothing like it: taking
out a statement removes one line, not the whole effect.

**Values by return type** (from `Function::return_text` and `returns_error` in
`src/languages/zig/syntax.rs`):

| Return type                                             | Body becomes                                                                          |
| ------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| `void`                                                  | `{}` (with each parameter discarded, see below)                                       |
| `bool`                                                  | `return true;` and `return false;`                                                    |
| integers (`u*`, `i*`, `usize`, `isize`, `comptime_int`) | `return 0;` and `return 1;`                                                           |
| floats                                                  | `return 0.0;`                                                                         |
| `?T`                                                    | `return null;`                                                                        |
| `[]const u8`, `[]T`                                     | `return &.{};`                                                                        |
| `E!T` / `!T`                                            | the value for `T` (`!void` → `{}`), plus `return error.GuardianMutant;` for `!T` only |
| anything else                                           | no mutant                                                                             |

- `!T` with an inferred error set accepts any new error name. `E!T` with a named set
  doesn't, so give `E!T` only the `T` value. This mirrors cargo-mutants' `error_values`
  setting.
- Don't use `undefined` for unknown types. It compiles, but any read is undefined
  behaviour, which is an unsafe "survived" in ReleaseFast and a confusing one in Debug. Skip
  the type instead.
- The parameters become unused, which AstGen rejects. Make the new body start with
  `_ = a; _ = b;` for each named parameter, including `self`. Without that, item 1 would drop
  every one of these mutants.

**Fits the combined build directly.** `combine.rs` already makes `name__<n>` copies of each
function. A default-return mutant is just a copy whose body is the replacement, so nothing
changes in how mutants are chosen or run.

**Changes needed.**

- `Mutant::replacement` is `&'static str`. Default-return bodies are built per function,
  so make it `String` or `Cow<'static, str>`. Check the call sites in `saved.rs` and
  `accepted.rs` (the accepted key prints `original` and `replacement`).
- `Mutant::start..end` is the body range, `{`..`}` inclusive. `original` should be shown
  shortened, e.g. `body of add` → `return 0;`, not the whole body, in both S15 messages and
  accepted keys. Otherwise any edit to the body invalidates the key.
- Skip: functions that return `type`, `noreturn`, `comptime` functions, functions whose
  body is already a single `return <literal>;`, and `test*` helpers (already skipped).
- Expect many of these to be caught quickly. That's the point: the survivors are
  the interesting ones.

**Tests.** One per return-type row, plus: an `E!T` gets no `error.GuardianMutant`; a
function with parameters gets `_ =` lines; the body that is already `return 0;` gets no
`return 0;` mutant.

---

## 3. Zig-specific mutants (from zentinel)

Each one tests a path that one-token swaps don't reach. Use the tree-sitter grammar, as
`walk` in `src/languages/zig/mutants.rs` already does for `binary_expression`.

| Kind                       | Before → after                                    | What it tests                                                    | Notes                                                                                                                                                                                                          |
| -------------------------- | ------------------------------------------------- | ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `orelse` → `unreachable`   | `x orelse y` → `x orelse unreachable`             | that some test reaches the null path                             | Skip when `y` is already `unreachable` (no-op). Can orphan names in `y`: needs item 1.                                                                                                                         |
| `catch` → `unreachable`    | `x catch h` → `x catch unreachable`               | that some test reaches the error path                            | Same, and a capture `\|err\|` becomes unused: drop the capture too, or let item 1 filter.                                                                                                                      |
| `errdefer` removed         | `errdefer x.deinit();` → `errdefer {}`            | cleanup on the error path; `std.testing.allocator` sees the leak | Only `errdefer` for now. zentinel keeps `defer` removal in preview. Most `defer`s free memory, so removing one mostly just trips the leak check. Worth trying later.                                           |
| null check                 | `x == null` ↔ `x != null`                         |                                                                  | guardian already does this through `==`/`!=`, so check before adding. Nothing new needed if so.                                                                                                                |
| literal in a comparison ±1 | `n < 10` → `n < 11` and `n < 9`                   | missing boundary input                                           | Decimal literals only, only as a comparison operand (not slice bounds or array lengths, which mostly fail in sema). Never below 0. For integers, one of the two equals the `<`→`<=` swap: emit only the other. |
| range end ±1               | `for (0..n)` → `for (0..n + 1)`, `for (0..n - 1)` | off-by-one in loops                                              | `n - 1` can underflow on `usize`, making a panic that "catches" the mutant for the wrong reason. Prefer only `+1`, or accept the noise.                                                                        |

**Caution.** `0`↔`1` already exists. Make sure the literal ±1 rule doesn't also emit `0`→`1`
for the same token (dedupe on `(start, end, replacement)`, as zentinel does).

---

## 4. Skip calls that only affect speed (from cargo-mutants)

**Problem.** guardian takes out whole call statements, so these always survive, since no
test can see them:

```zig
try list.ensureTotalCapacity(gpa, n);
try map.ensureUnusedCapacity(gpa, 8);
std.log.debug("…", .{});
```

Right now each one needs its own line in `accepted-mutants.txt`. cargo-mutants skips
`with_capacity` by default for this reason.

**For guardian.**

- In `is_removable` (`src/languages/zig/mutants.rs`), don't remove a call whose last name
  component is on a skip list.
- Defaults: `ensureTotalCapacity`, `ensureTotalCapacityPrecise`, `ensureUnusedCapacity`,
  `std.log.*` (`debug`, `info`, `warn`, `err`), `std.debug.print`.
- Configurable in `guardian.toml`, read where `[mutate] recheck` is read:

    ```toml
    [mutate]
    skip_calls = ["prefetch"]        # added to the defaults
    skip_calls_defaults = true       # false turns the defaults off
    ```

- Skip only removing the call. Mutants inside its arguments (`n * 2` → `n / 2`) should
  stay, unless that turns out noisy. cargo-mutants skips the arguments too, so it's worth
  trying both on gui.
- When this lands, `accepted-mutants.txt` entries for these calls will be reported as stale
  ("now caught"), which they aren't. They're just no longer generated. Make `accepted.rs`
  say so differently ("no longer generated: take it out"), or treat a missing mutant as
  gone silently.

---

## 5. Delete `switch` prongs (from cargo-mutants)

cargo-mutants deletes a whole match arm, but only when the match has a wildcard arm. Without
one, the deletion doesn't compile. The Zig equivalent: in a `switch` that has an `else =>`
prong, delete each other prong in turn. The deleted values then fall to `else`. This tests
that some test reaches each prong with a value that `else` would handle differently.

- Delete only one-line prongs, as with statements, so the result stays formatted.
- Skip when `else` is `unreachable`: the mutant then panics, which is "caught" but says
  little. Keep it if you want those counted.
- Skip `inline else` and prongs with captures that `else` lacks. Item 1 catches some
  of these but not all (some fail only in sema).

---

## 6. A hint on each survivor (from zentinel)

zentinel attaches the operator's "equivalent risks" to each mutant, e.g. a `<`→`<=`
survivor says "missing exact-boundary inputs". guardian's S15 message currently says
`… survived: no test or assertion noticed`. A short hint per kind would help whoever writes
the missing test, which is often Claude via the hook:

| Kind                             | Hint                                                                      |
| -------------------------------- | ------------------------------------------------------------------------- |
| `<`/`<=`/`>`/`>=`                | no test uses the exact boundary value                                     |
| `==`/`!=`                        | no test separates the two cases                                           |
| `and`/`or`                       | no test has one condition true and the other false                        |
| `+`/`-`, `*`/`/`                 | no test uses values where the result differs (try non-zero, non-one)      |
| `0`/`1`                          | no test checks this starting value                                        |
| statement removed                | no test sees this line's effect                                           |
| default return                   | no test checks this function's result or effect                           |
| `orelse`/`catch` → `unreachable` | no test reaches the null or error path                                    |
| `errdefer` removed               | no test fails after allocating here, or the allocator doesn't check leaks |

Add it in the S15 message in `src/mutate.rs` (around the `Finding::at("S15", …)` call),
from a `kind` field on `Mutant`. That field is useful anyway for the per-kind counts in
item 1.

---

## Maybe

- **Doctest (zentinel).** Compile and run tagged ` ```zig test ` blocks in README and
  AGENTS.md, as a step in `guardian check`. zentinel also forces analysis of every
  declaration in a plain ` ```zig ` block by adding a test that takes each one's address,
  since Zig won't analyse unused code otherwise. That's a good trick to copy. It's useful,
  but a feature of its own, not a mutation improvement.
- **More operators (cargo-mutants).** `&`↔`|`, `^`→`&`, `<<`↔`>>`, removing a unary `-`.
  Worth it if gui has much bit-flag code. Skip `|=`→`^=`: when starting from zero they give
  the same result.
- **`<` → `>` as well as `<=` (cargo-mutants).** It's mostly caught instantly, so it adds
  run time and little information.

## Not taking

- **Sharding, `--iterate`, `--in-diff` (cargo-mutants):** guardian already has saved results
  and `--changed`, and doesn't run across CI machines.
- **zentinel's cold-cache builds and same-file test selection:** weaker than the combined
  build and the call graph.
- **zentinel's re-check of every survivor in the full suite:** guardian's `probes` and
  `recheck = "all"` already cover this.
- **zentinel's safety-mode matrix:** `check` already runs tests in Debug and ReleaseSafe.
- **AI explanations (zentinel):** the hook already hands survivors to Claude.
- **Deleting struct-literal fields (cargo-mutants):** whether a field has a default is known
  only in sema, so most of these mutants wouldn't compile and item 1 can't filter them.
- **Function-level skip attributes (`#[mutants::skip]`):** `accepted-mutants.txt` with
  reasons already keeps exceptions visible.

## Power of Ten notes

None of these needs a rule exception in guardian's own Rust code. The new mutants run in the
project under test and are never shipped. Item 2's `_ = param;` lines exist only in mutant
copies.

## How to check each change

- Unit tests in `src/languages/zig/mutants.rs`, in the style of
  `mutants_take_out_statements_and_swap_more_operators`.
- Before and after on gui, `guardian mutate` with a cold `.guardian/` both times, timed
  with hyperfine: the total, the mutants per kind, `NoCompile` per kind, and survivors per
  kind.
- After changing guardian, `cargo install --path .` so the hooks use the new binary.

## What was done

Measured on gui with `guardian mutate --changed=<first commit>` (every file but those only tests
use), warm Zig cache, saved results dropped, one hyperfine run at load 5 to 11.

|                             | Before | After |
| --------------------------- | -----: | ----: |
| Time                        |  2m33s | 2m43s |
| Mutants built and run       |  4,295 | 4,783 |
| Left out by `zig ast-check` |      - |   263 |
| Did not compile when built  |    243 |    30 |
| Survivors                   |    505 |   558 |

| Kind (after)     | Mutants | Caught | Survived |
| ---------------- | ------: | -----: | -------: |
| Default return   |     521 |    493 |       27 |
| `orelse`/`catch` |     117 |     97 |       16 |
| `errdefer`       |      14 |     12 |        2 |
| Boundary ±1      |      14 |      6 |        8 |
| Range end        |      36 |     31 |        5 |
| `switch` prong   |       9 |      6 |        3 |

- **The old kinds give the same results**, but for 5 survivors that are gone. Two were
  `std.debug.print` calls, now skipped (item 4). Three, in `tools/layout_check.zig`, were false
  survivors: taking the line out leaves a name unused, so they can't compile, but the test step
  doesn't build that tool. `zig ast-check` now leaves them out.
- **Range end differs from the plan:** a loop that can `break` or `return` gets none. gui bounds
  its search loops, as in `for (0..limit) |_| { ... orelse break; }`, so one more turn never
  runs: with them, 40 of 84 survived; without, 5 of 36.
- **The first pass** checks only kinds that can leave a name unused, and a file that fails it
  unchanged keeps every mutant. It is cached by Zig version and mutated text.
- **Item 4's note on `accepted-mutants.txt`:** an entry only gets "now caught" when its mutant
  is caught, so an entry for a call that is no longer taken out is ignored silently.
- **Default-return survivors** are mostly predicates that only assertions call, such as
  `isUnit` returning `true`: no test shows that they reject a bad value.
