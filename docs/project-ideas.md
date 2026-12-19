# Ideas for guardian from other testing and analysis projects

2026-12-19. Read from each project's README and docs on this date, not tried on gui.

**guardian takes ideas, not dependencies.** Everything below is something to reimplement in
guardian's own Rust, in the shape that fits it: per-file checks on tree-sitter-zig, the LLVM
IR call graph, the combined mutation build, `zig build test --fuzz`, and the speed budgets in
PLAN.md. No project here becomes a crate guardian links or a binary it runs. Where a project
is only useful as a tool to run, it's under "Not taking".

**Status, 2026-12-20.** Sections 1 to 6 are done, except as below. Sections 7 and 8 aren't started.

- **Fuzz inputs run first (1):** Zig can't be told to try an input, so guardian keeps each one and says to put it in the test's `corpus`.
- **Determinism (1):** Zig 0.17 has no `std.time.timestamp` or `std.crypto.random`. S28 also covers calls that go around `std.Io`.
- **`zig fmt` and joined files (2):** these two metamorphic relations aren't tested. Formatting moves lines, and R5 and test-only files depend on the whole file.
- **Round trips (2):** S29 sees the tests in the same file only.
- **Timeouts (3):** not taken. In gui 27 of 4,900 mutants hang, and Stryker's limit is at least 5 s where guardian's is 3 s.
- **The type's maximum (3):** not taken. It needs the type, which tree-sitter doesn't have.
- **`if` conditions (3):** kept. They found 4 new survivors in three gui files that had none left. With them gui has 18% more mutants and takes 164 s, not 153 s.
- **`require_exhaustive_enum_switch` (4):** only for enums in the same file. Over any enum it was mostly noise, such as `switch (builtin.os.tag)`.

- **Cached summaries (5):** not taken. Following ownership adds 2 to 4 ms to one file of gui, so there is nothing to save.
- **What needs types (5):** the active union field, dividing by zero and a flow-aware `.?` aren't checked. The symbol table doesn't improve R6 or R17 yet.
- **Leaks (5):** S32 reports only what one path releases and another doesn't. Memory no path releases may belong to the caller's arena.
- **Frame sizes (6):** read from the assembly's stack adjustments in the debug build, so no second build is needed.

There are two kinds of gain:

- **Better checks on Zig projects:** what guardian finds, and how fast.
- **Better tests of guardian itself:** its own Rust.

The first list was eight projects the user named. A search for closer fits turned up eleven
more. Several of those fit better, because they're small enough to reimplement, or they
solve a problem guardian has today.

## Summary

Ranked by fit. "Given" marks the first eight.

| Project                                                                                  | What it is                                    | What guardian would reimplement                                                     | Fit        |
| ---------------------------------------------------------------------------------------- | --------------------------------------------- | ----------------------------------------------------------------------------------- | ---------- |
| [arbtest](https://github.com/matklad/arbtest)                                            | Tiny Rust property-test runner                | Seed = (size, state); search by size; minimise by size. Replaces `src/testing.rs`   | **Best**   |
| [matklad's FRNG posts](https://matklad.github.io/2026/04/20/test-case-minimization.html) | Finite PRNG; exhaustive small inputs          | The same for guardian's tests, and exhaustive enumeration instead of model checking | **Best**   |
| [Stryker](https://stryker-mutator.io/docs/mutation-testing-elements/static-mutants/)     | Mutation testing, JS/C#/Scala                 | "No coverage" without running; static (comptime) mutants; timeout formula           | **Take**   |
| [Infer Pulse](https://fbinfer.com/docs/checker-pulse)                                    | Compositional memory-safety analysis          | Per-function summaries, cached by hash, so ownership checks cross files fast        | **Take**   |
| zwanzig (given)                                                                          | Zig linter with a path-sensitive CFG          | Its check list and its CFG walk, built on tree-sitter                               | **Take**   |
| [zlinter](https://github.com/KurtWagner/zlinter)                                         | Zig linter run from `build.zig`               | Rules guardian lacks: hidden allocations, `orelse unreachable`, errdefer dealloc    | **Take**   |
| [zlint](https://github.com/DonIsaac/zlint)                                               | Zig linter with its own semantic analyser     | A scope and symbol table on tree-sitter, so name checks see every file              | **Take**   |
| VOPR (given)                                                                             | TigerBeetle's deterministic simulator         | Recorded seeds so every result replays; a determinism suggestion                    | **Take**   |
| [cargo-call-stack](https://github.com/japaric/cargo-call-stack)                          | Whole-program stack bound from LLVM IR        | Max stack per entry point; indirect calls by signature; cycles that use no stack    | **Take**   |
| [treereduce](https://langston-barrett.github.io/treereduce/overview.html)                | Parallel tree-sitter test-case reducer        | Shrink a Zig file that breaks guardian to the smallest that still does              | **Take**   |
| marble (given)                                                                           | Metamorphic testing in Zig                    | Metamorphic tests of guardian's own lint                                            | **Take**   |
| [Cobra](https://github.com/nimble-code/Cobra)                                            | Holzmann's token-stream analyser              | Token-level checks as a fallback where tree-sitter fails to parse                   | Maybe      |
| [bough](https://bough.codeenplace.dev/mutations/zig/)                                    | tree-sitter mutation tester with Zig support  | Two mutant kinds guardian lacks: `if` condition → `true`/`false`, max literals      | Maybe      |
| [Mull](https://mull.readthedocs.io/en/latest/HowMullWorks.html)                          | LLVM IR mutation testing                      | Confirms guardian's design; nothing new                                             | Confirms   |
| Hegel, proptest, Hypothesis (given)                                                      | Property testing with shrinking               | Ideas only; arbtest is the smaller model to copy                                    | Superseded |
| [minish](https://github.com/CogitatorTech/minish)                                        | Zig property testing                          | Nothing in guardian; a name to point projects at                                    | Report     |
| Kani (given), [bolero](https://github.com/camshaft/bolero)                               | Model checker; one harness for fuzz and proof | Little: exhaustive small inputs (matklad) give most of it                           | Small      |
| clr (given)                                                                              | AIR-level lifetime checker on a Zig fork      | Its list of what to track; the method needs types guardian doesn't have             | Watch      |
| [turmoil](https://github.com/tokio-rs/turmoil)                                           | Deterministic simulation in Rust              | Same lesson as VOPR                                                                 | Covered    |

Suggested order, cheapest and most useful first:

1. **Seeds and replay** (arbtest, VOPR): small, and it fixes a gap guardian has today.
2. **Shrinking and exhaustive tests for guardian's own code** (arbtest, matklad, marble):
   small, all in `src/testing.rs`.
3. **Mutation testing: no coverage, comptime and timeouts** (Stryker): a speed gain.
4. **New per-file rules** (zlinter, zwanzig's simpler checks): each one small.
5. **A symbol table** (zlint), then **per-function summaries** (Pulse) carrying
   **ownership checks** (zwanzig, clr): the big job, in that order.
6. **Stack bound per entry point** (cargo-call-stack).
7. **treereduce-style shrinking**, when a parser bug next needs it.

Items 1 to 4 fit inside current budgets. Item 5 is the only one that could threaten the hook's
50 ms, so it lands in `check` first.

---

## 1. Seeds and replay (arbtest, VOPR)

**The gap.** `src/mutate.rs` picks two seeds from the clock (around line 1051), and a mutant
only the second seed catches counts as caught. `.guardian/mutants.txt` doesn't record the
seed, and `src/fuzz.rs` doesn't keep a seed or a failing input. A result that came from a
random test can't be repeated, which is the README's "random tests" caveat.

**From VOPR.** TigerBeetle replays any failure from the seed and the commit, because
everything random comes from that one seed.

- Store the seeds with each result in `.guardian/mutants.txt`, and print them with each
  survivor and on the `check` report line. Add `guardian mutate --seed n`.
- Give a mutant that one seed catches and the other misses its own result, "caught by
  chance". It points at a test whose random inputs rarely reach the line. That's a better
  hint than most survivors give.
- Keep each failing fuzz input in `.guardian/fuzz/`, and run those first in the next `check`.
  A known-bad input is then checked in one run, not found again among 100,000.

**From arbtest.** One `u64` carries everything: the low 32 bits are the input's length, and
the high 32 seed a small PRNG that fills it. One number printed in a failure message
reproduces the run exactly, input size included. guardian's `GUARDIAN_SEED` carries only the
PRNG state today.

**A suggestion for projects.** VOPR and turmoil work only because nothing reads the real clock
or does I/O except through an interface that a test can swap. Calls to `std.time.*` and
`std.crypto.random`, and direct file or socket calls, outside a named I/O module, make a
component impossible to simulate. That's a new suggestion beside S24.

---

## 2. Better tests of guardian's own code (arbtest, matklad, marble)

**Where guardian is now.** `src/testing.rs` has a hand-rolled `Random`, `fuzz_seed` and
`fuzz_runs`. Tests such as `src/triage.rs:1235` print `GUARDIAN_SEED=` when they fail.
`fuzz/` has cargo-fuzz targets for the baseline, git diff, LLVM IR and lint parsers. Two
things are missing: **shrinking** (a failure is reported at full size) and **coverage of
small cases** (random runs can miss the one input that matters).

**Shrinking, the arbtest way.** This is the part to copy, because it's tiny. Inputs come from a
byte buffer, and the test draws what it needs from the buffer. A test that runs out of
bytes stops early, and that isn't a failure. To find a failure, it starts at 32 bytes, tries
three seeds at each size, and grows the size by 5/4 until a time budget (100 ms by default)
runs out. To minimise a failure, it tries new seeds at `size/2`, `size*9/10` and `size-1`,
and keeps any that still fail. It never shrinks a value's structure, only the number of
bytes, so it needs no per-type shrinker. That's about 200 lines, and it replaces proptest's
and Hegel's machinery for guardian's purposes.

**Exhaustive small inputs, from matklad's posts.**
"[Generate All the Things](https://matklad.github.io/2021/11/07/generate-all-the-things.html)"
enumerates every input up to a bound. Each choice records its value and bound, and the next
case moves like an odometer. Since cases come in order of size, the first failure is the
smallest. "[Test case minimization](https://matklad.github.io/2026/04/20/test-case-minimization.html)"
adds the finite PRNG: random choices drawn from a fixed byte slice, with an
`error.OutOfEntropy` when it runs dry, and a search over (size, seed) for the smallest
failure.

For guardian, the same `Random` interface gets two back ends: random for wide runs, and the
odometer for "every input with up to n tokens". Triage's ranking, baseline matching and the
`--changed` line filter have small input spaces, where exhaustive search proves a property
for all inputs up to the bound. That's what Kani would have given, without the dependency.

**Metamorphic tests, from marble.** guardian's lint has no exact oracle for arbitrary Zig, but
some relations must always hold. Each becomes a property test over the fixtures and std's
files:

- **Line shift:** a blank line or `//` line above a function moves the findings below it down
  one line and changes nothing else.
- **Rename:** renaming a local consistently changes no finding, except name findings (R17, S9,
  S10).
- **Formatting:** `zig fmt` changes no finding but R11 layout ones.
- **Concatenation:** findings for two files with no shared names, joined, are the union of
  each file's findings.
- **Mutants:** every mutant that passes `zig ast-check` parses with tree-sitter with no new
  error nodes, and so does `combine.rs`' output.

**For projects.** A report suggestion: a function with round-trip structure
(`encode`/`decode`, `serialize`/`parse`) that no test uses both halves of gets "a round-trip
test would check this without an expected value".

---

## 3. Mutation testing: what Stryker does that guardian doesn't

Stryker's "mutation switching" is guardian's combined build: one build, with a runtime value
choosing the mutant. Mull does the same on LLVM IR. Both confirm guardian's design. Stryker
adds four things on top:

- **"No coverage" as its own state, without running anything.** Stryker first records which
  tests reach which mutant. A mutant that no test reaches is reported as "no coverage"
  straight away. guardian already knows from the call graph which test binaries call each
  function. A mutant in a function that no test calls needs no run: report it at once as
  "no test calls `name`". That's one hint for the whole function, not one survivor per
  mutant. It's a speed gain wherever coverage is thin. Check whether guardian already skips
  these before building it.
- **Static mutants.** A mutant in code that runs once at load can't be switched at run time.
  Stryker either runs every test for it or ignores it (`ignoreStatic`). Zig's equivalent is
  code that only runs at comptime. guardian already runs those alone, as "outside a function"
  or "returns a type". Stryker's lesson is to **report the count** and offer a switch to
  skip them, since each costs a full build.
- **Timeout formula.** Stryker allows `time × 1.5 + 5 s`. guardian allows 10 times the
  unmutated time, at least 3 s. Stryker's limit ends hung mutants several times sooner on
  slow tests. It's worth measuring on gui: the timed-out count against the total time.
- **One score.** Stryker defines states (killed, survived, no coverage, timeout, compile
  error, ignored) and a score: detected divided by valid. guardian's report would gain from
  the same definitions, so a score means the same thing from run to run.

**From bough** (a tree-sitter mutation tester with Zig support), two kinds of mutant guardian
lacks: an `if` condition replaced with `true` and with `false`, and a number replaced with
the type's maximum. The first catches a branch whose condition no test tells apart, which
`<`→`<=` doesn't always reach. Try both on gui and keep a kind only if its survivors say
something new.

---

## 4. New per-file rules (zlinter, zwanzig)

These are syntactic, so they fit the 50 ms hook budget on tree-sitter as it is.

| Check                            | From    | guardian rule | Notes                                                                |
| -------------------------------- | ------- | ------------- | -------------------------------------------------------------------- |
| `no_hidden_allocations`          | zlinter | R3            | An allocating call in a function that has no allocator parameter     |
| `no_orelse_unreachable`          | zlinter | R7            | `x orelse unreachable` with no assertion or reason                   |
| `require_errdefer_dealloc`       | zlinter | R24, S18      | An allocation in an error-returning function with no `errdefer` free |
| `require_exhaustive_enum_switch` | zlinter | S16           | Check overlap with S16 first                                         |
| `max_positional_args`            | zlinter | S7, R15       | Check overlap with S7 first                                          |
| `swallowed-error`, `empty-catch` | zwanzig | R7            | `catch {}` and `catch \|_\| {}`                                      |
| `return-local-ptr`               | zwanzig | R24, R9       | `return &local` and slices of a local array                          |
| `sentinel-alloc`                 | zwanzig | R24           | A sentinel slice freed without its sentinel                          |

zlinter's suppression comments carry a reason (`zlinter-disable-next-line rule - reason`),
just as guardian's `R<n> exception:` comments do. guardian is already ahead on making
exceptions visible, through `docs/exceptions.md`.

---

## 5. The big job: ownership and lifetime checks (zlint, Pulse, zwanzig, clr)

R24 (ownership), S18 (half-changed state) and S20 (freed pointer left set) are guardian's
weakest checks, because they need more than syntax. Four projects together show how to build
them, in this order.

**a. A symbol table on tree-sitter (zlint).** zlint has its own semantic analyser, modelled
on Oxc, separate from the compiler. It has scopes, symbols and references, and it sees code
that Zig's lazy compilation never analyses. guardian has that advantage too, since
tree-sitter reads every line. A per-file table of what each name refers to is the base for
unused declarations, shadowing, and the flow checks below. zlint reports a few hundred
milliseconds on large projects, so one file fits the hook. This step alone improves R6 and
R17, and gives R20 an "unused" check without the compiler.

**b. A control-flow graph per function, walked by path (zwanzig).** zwanzig builds a CFG with
edges for branches, loops, `defer`/`errdefer`, `try` and `catch`. It walks the graph path by
path with a few abstract values (null, non-null, integer ranges), and caps the steps. Its
checks are the list to aim for: double free, use after free or close, leaks on normal return,
a `defer`-freed value escaping into a container, a stack slice escaping, a flow-aware
optional unwrap, and divide-by-zero. zwanzig inlines calls three deep within a file, and
treats calls to other files as unknown, which is its main weakness.

**c. Per-function summaries, cached (Infer Pulse).** Pulse fixes zwanzig's weakness. Each
function is analysed once into a summary: what it does to memory reachable from its
arguments, plus "latent" issues that only happen for some arguments. A caller applies the
callee's summary instead of re-walking it, and a latent issue is reported at the call site
that makes it happen. An unknown callee scrambles whatever its arguments can reach, so the
analysis stays sound without reporting everything. For guardian:

- Key each summary by a hash of the function's text and its callees' summaries, and keep
  them in `.guardian/`, as mutation results are kept. An edit then reanalyses only the
  changed function and the callers whose input changed, which is what can make
  cross-file checks fast enough for `check`, and maybe for the hook.
- The call graph already gives the order to analyse in, callees first, and the recursion
  check (R1) already guarantees no cycles in conforming code.

**d. What to track (clr).** clr tracks each allocation through every alias on Zig's AIR. Its
list of states is the spec to aim for: allocated, freed, the allocator that made it, arena
lifetimes, file descriptors, and which union field is active. Its method needs the
compiler's types, which tree-sitter doesn't have, so guardian would get less precision. The
list is still the right one.

**Precision.** With no types, some findings will be wrong. Start each check as a suggestion (an
S ID), and promote it to a rule once it's quiet on gui.

---

## 6. Stack bound per entry point (cargo-call-stack)

guardian's call graph gives the deepest chain, with an upper estimate made by summing
`alloca`s in debug IR. cargo-call-stack computes the same thing as a bound: for each function,
its own frame plus the maximum over its callees. Three ideas to take:

- **A bound for each entry point**, not just the deepest chain: `main`, each thread's entry,
  and each exported function. That's the figure that Power of Ten rule 3 actually needs.
- **Indirect calls by signature.** For a call through a function pointer, add an edge to every
  function with the same LLVM signature. Opaque `ptr` makes this coarse, but it's sound, and
  it turns R9's function-pointer exceptions from blind spots into bounded edges.
- **Cycles that use no stack.** A cycle whose frames are all zero bytes (tail calls, inlined)
  doesn't stop the bound. That's rare in conforming code, since R1 bans recursion, but it
  keeps the bound exact where an exception allows it.

It reads real frame sizes from LLVM's `.stack_sizes` section, which needs a release build and
ELF. guardian would have to build the tests a second time for that, so keep the debug
estimate, labelled as one.

---

## 7. Shrinking a file that breaks guardian (treereduce)

When a Zig file makes a check panic, give a wrong finding, or fail to parse, the useful bug
report is the smallest file that still does. treereduce does that with tree-sitter, which
guardian already links:

- Keep a heap of subtrees, largest first, and try deleting each one. Larger deletions make
  every later test faster.
- Several threads share the tree and a set of accepted deletions. Each tries its deletion
  against a copy and keeps it only if the set hasn't changed meanwhile.
- "Still interesting" is a closure, such as "this check still gives this finding".

As `guardian reduce <file> <ID>` it would turn std's 73 unparsed files into fixtures of a few
lines each. That's the first step to fixing the grammar gap in PLAN.md.

---

## 8. Token-level fallback (Cobra)

Cobra is Gerard Holzmann's own analyser, from the author of Power of Ten. It doesn't parse.
It works on a stream of tokens with brace and parenthesis matching, which is fast and never
fails on syntax it doesn't know. guardian drops findings in regions tree-sitter can't parse
(73 of std's files under Zig 0.17). Several checks need only tokens: line length, nesting
depth, banned names, and assertion counts per brace block. Those could
run on the token stream inside an error region instead of being dropped. It's a partial fix
until the grammar is mended, and cheap if guardian's checks already work from token ranges.

---

## Not taking

- **Any project as a dependency or an external step.** guardian reimplements; see the top.
- **Kani, bolero, proptest, Hegel and Hypothesis as libraries.** Their value for guardian is
  shrinking and coverage of small cases, which sections 1 and 2 reimplement in a few hundred
  lines. Hypothesis's "shrink the recorded choices" idea is what arbtest does in its
  simplest form.
- **Mull's IR-level mutants.** Mutating LLVM IR avoids reparsing, but mapping back to source is
  Mull's own named weakness. guardian's source-level combined build already compiles once.
- **turmoil and full deterministic simulation.** That's a property of the project under test.
  guardian's part is the suggestion in section 1.
- **clr's AIR pipeline.** It needs a forked compiler. Only its list of states is taken.
- **minish.** It's a Zig library for projects. guardian may name it in a report suggestion,
  nothing more.
- **Running anything new in the edit hook before measuring it** against the 50 ms budget.

## Power of Ten notes

Two exceptions, listed in PLAN.md: lowering a function to steps and reading LLVM types recurse
(R1), each to a fixed depth. The flow analysis in section 5 must
bound its own work: zwanzig caps its worklist steps, and guardian should too (R2), reporting
"not analysed: too many paths" rather than running on.

## How to check each change

- Seeds: a test whose random input catches a mutant only for some seeds. The recorded seed
  must reproduce the result.
- Shrinking: a planted bug in a test helper must shrink to the smallest input that shows it.
- No coverage: on gui, the count of mutants skipped this way, and the time saved, with
  hyperfine.
- New rules and flow checks: their findings on gui, read by hand for false positives, and
  hyperfine on gui's largest file against the 50 ms hook budget.
- Metamorphic tests: run over `tests/fixtures/zig/` and std.
- After changing guardian, `cargo install --path .` so the hooks use the new binary.

## Sources not reached

TigerBeetle's `src/tidy.zig` and the fng97/tidy.zig port both returned 404 on this date, so
TigerBeetle's own style checks aren't covered here. Cobra's query language, zlint's analyser
internals and bough's test selection aren't documented on the pages read.
