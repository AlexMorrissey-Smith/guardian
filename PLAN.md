# Plan

## Decisions

- **Zig and Rust.** guardian checks Zig and Rust, and no other language. Zig came first and sets the shape: a feature is built for Zig, and Rust gets it when it finds something rustc and Clippy don't. Each language's parser and engines stay behind `src/languages/` and `src/mutate/<language>/`, and shared code asks by language. A project is checked only in the languages it opted in to. The Python, TypeScript and Swift support was removed so the tool stays small enough to maintain; it is in the git history. An ID keeps one meaning for good. S23 is in use again for Rust, with the meaning it had. R21, R23, R26, S19, S21, S22, S24 and S25 stay retired and are never reused for anything else.
- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents zig` or `guardian init zig`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit. The generated AGENTS.md, the analyser and `guardian init` all read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **Every run ends with results.** A hung test is stopped after a silence (`GUARDIAN_IDLE_MINUTES`, 15 by default), one failing test hides no other's results, and each step's whole output is kept in `.guardian/steps/`. A step stopped for silence leaves what it was at and its processes there too, and a step that runs again leaves its first output.
- **guardian never changes the project's own build.** A step that compiles for its own ends does it in `.guardian/` or in a copy. The call graph builds in Zig's own cache, which is content-addressed, so it only adds to it. Mutation testing's copies start as copy-on-write clones of `.guardian/cache`, which holds one build of the tests; a clone of the project's whole cache was 6 GB per worker in gui. Rust's builds of guardian's own, Clippy with guardian's flags, go in `.guardian/rust/target`, and the call graph's in `.guardian/rust/ir-target`; the tests, and Clippy at the project's own levels, are the project's own commands and use its `target`, and a workspace with no `Cargo.lock` is built in a copy in `.guardian/rust/copy/`, so cargo writes no lock file into the project.
- **Shared code asks by language.** Zig's parser and engines stay behind `src/languages/zig/` and `src/mutate/zig/`. Other code calls a function that takes a `Language` and matches on it with no `_` arm, so the compiler lists what a second language would need. A project is checked in the languages it opted in to; a file named on the command line is checked anyway.
- **New dependencies are agreed first.**
- **Exceptions to guardian's own rules.** `src/process.rs` has the only `unsafe` code: the system calls `signal` and `kill`, which Rust's standard library has no safe form of. `src/process.rs` and `src/progress.rs` each hold global state, the last signal and the progress so far, since a signal can come at any point. Two functions recurse, against R1: lowering a Zig function to steps (`src/languages/zig/flow.rs`) and reading LLVM types (`src/callgraph/ir.rs`) follow the nesting of their input, and each stops at a fixed depth. Rust's checks recurse too (R1): `syn`'s parser and its `Visit` walk, in `src/languages/rust/visitor.rs` and `errors.rs`, follow the nesting of the source. `lexer::nesting` refuses a file nested more than 512 deep before it is parsed, and the parse runs on a thread with a 64 MiB stack. `visitor.rs` has many small visitor functions with no assertions of their own (R5); the fixtures pin each check.

### Approved exceptions

guardian checks its own source, and `guardian.toml` names this list, so each `<ID> exception:` in guardian's code must have a row here. A folder approves every file in it.

| ID  | Where                                                                                                                                                           | Why                                                                                                                                                     |
| --- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| R1  | `src/languages/zig/flow.rs`, `src/callgraph/ir.rs`                                                                                                              | Lowering a Zig function and reading LLVM types follow the nesting of their input, and each stops at a fixed depth                                       |
| R1  | `src/languages/rust/visitor.rs`, `src/languages/rust/errors.rs`, `src/languages/rust/mutants.rs`                                                                | `syn`'s `Visit` walk recurses; `lexer::nesting` refuses a file nested more than 512 deep, and the parse has a 64 MiB stack                              |
| R2  | `src/process.rs`, `src/progress.rs`, `src/mutate/zig/direct.rs`, `src/mutate/zig/session.rs`                                                                    | Loops that wait on a child, a deadline or the end of the command; each says what ends it                                                                |
| R2  | `examples/dump.rs`                                                                                                                                              | A walk of a finite syntax tree                                                                                                                          |
| R3  | `src/`, `examples/`, `fuzz/fuzz_targets/`, `tests/`                                                                                                             | guardian is a short-lived tool: it allocates what each file and command needs, and the system takes it back at exit. One file-wide comment in each file |
| R5  | `src/languages/rust/visitor.rs`, `src/languages/rust/errors.rs`, `src/languages/rust/mutants.rs`, `src/languages/rust/loops.rs`, `src/languages/rust/tested.rs` | Small visitor hooks with no assertions of their own; the fixtures and tests pin what each finds                                                         |
| R6  | `src/process.rs`, `src/progress.rs`                                                                                                                             | The last signal, the groups to stop and the progress so far: a signal can come at any point                                                             |
| R6  | `src/testing.rs`, `tests/common/mod.rs`                                                                                                                         | A counter, so each parallel test gets a directory of its own                                                                                            |
| R6  | `fuzz/fuzz_targets/`                                                                                                                                            | libFuzzer calls the target with no state, so the registry is read once into a global                                                                    |
| R6  | `templates/rust/tests/no_alloc.rs`                                                                                                                              | What `init rust` writes: a counting global allocator                                                                                                    |
| R9  | `src/process.rs`                                                                                                                                                | `unsafe` for `signal` and `kill`, and a handler's address for `signal`                                                                                  |
| R9  | `templates/rust/tests/no_alloc.rs`                                                                                                                              | `GlobalAlloc` works in raw pointers; it only forwards to `System`                                                                                       |
| R10 | `src/languages/zig/checks.rs`                                                                                                                                   | Clippy's `similar_names`: caller and callee are the two ends of a call                                                                                  |
| R15 | `src/languages/zig/syntax.rs`                                                                                                                                   | Clippy's `struct_excessive_bools`: each flag is a separate fact about a signature                                                                       |
| R16 | `src/process.rs`                                                                                                                                                | An `as` cast is the only way to a handler's address                                                                                                     |

R4 (functions over 60 lines) and R5 (assertion density) are in `guardian-baseline.txt` instead: splitting 29 functions and adding assertions to 64 is work of its own, and the baseline only lets their count fall.

## Speed budgets

Feedback has to be fast enough that nobody waits for it. Each check runs at the point where it's cheap enough.

| When                             | What                                         | Budget    |
| -------------------------------- | -------------------------------------------- | --------- |
| Each edit (hook, editor on save) | One file: parse, every per-file rule         | < 50 ms   |
| Each shell command or commit     | Changed files, in parallel                   | < 500 ms  |
| On demand: `guardian callgraph`  | Recursion across files and stack arrays      | seconds   |
| `guardian check`, one function   | Tests, call graph, mutation testing, fuzzing | 30 s      |
| `guardian check`, all of gui     | The same, for about 5,000 mutants            | 5 minutes |

- Each finding gives `file:line:col`, ID, title and the registry's hint. The hook puts rule findings first and caps the count.
- Rust has no such budget for `check`: most mutants share one build, and all of `check` on guardian takes about 3 minutes (phase 7 of `docs/rust-plan.md`).
- Anything slower than a parse (a compiler, a test run) stays out of the edit hook and goes in `check`.

## Done

The details are in the git history.

- **Per-file checks** on tree-sitter-zig, matching the legacy zig-guardrails on all 28 fixtures and all 32,824 findings in Zig 0.17's std when they were ported. Since then, checks from gui's linter: more of R1, R3 and R7–R10, S26 and S27, and R4 counting a generic type without its functions.
- **Checks across files:** source the build doesn't reach (R10), and exceptions missing from the project's approved list.
- **The LLVM IR call graph:** R1 across files, R3 and S14 stack arrays, for every program the project's tests build.
- **Mutation testing** from one build for most mutants, with the rest in parallel copies with warm caches, only the tests that call each, results kept between runs, and a list of accepted mutants. The kinds from zentinel and cargo-mutants (once listed in `docs/mutation-ideas.md`, now in the git history at `9e488ac`), a first pass through `zig ast-check`, and a hint on each survivor. Also **fuzzing** through `zig build test --fuzz`.
- **`guardian init zig`** and the Claude Code hooks.
- **`guardian scope`:** what would be checked, what is left out and why, and what looks wrong, before the first check. The base of a first check is where the branch left the main one, or the commit that opted in, never the whole history.
- **For a huge codebase:** on Rust, `check` tests and fuzzes only packages whose contents, or their dependencies', changed since they passed (`--all` runs them all), mutation results are kept per package, a hung mutant is found by counting how often its switch is reached, and nextest runs wherever it is installed. `mutate` takes folders, `--shard` and `--merge`. `[builds] gigabytes_max` limits the build folders.
- **`guardian report`:** findings grouped by cause and ranked by tier and effort, hotspots, survivors by function, the exception audit, baseline progress, snapshots in `.guardian/history/` and `--json`.

- **From the ideas list (`docs/project-ideas.md`, now in the git history at `9e488ac`), sections 1 to 4:** seeds recorded and replayable (`mutate --seed`), "caught by chance", "no coverage" and a score, the count of mutants outside the combined build with `[mutate] static = "skip"`, `if` conditions as `true` and `false`, failing fuzz inputs kept and no longer passing, property tests that shrink and exhaustive small-input tests of guardian itself, metamorphic tests of the lint, and checks from zlinter and zwanzig with S28 and S29.

- **Section 5, ownership:** a symbol table (S30), and a bounded walk over each function's paths with a summary per function, across files (S20, S31, S32). Summaries aren't cached: they add 2 to 4 ms to a file in gui.
- **Section 6, stack bounds:** for `main`, each thread and each exported function, with real frame sizes and calls through pointers. For Rust, from a second build with fat LTO, which `check` makes only with `stack = true` under `[callgraph.rust]` in `guardian.toml`.

- **From the review of 22 December 2026 (`docs/review-2026-12-22.md`):** survivors carried from one check to the next, and a minimum share of mutants caught; exceptions that need a real reason; the ways round R2, R3, R5 and R7 that can be seen without types; a shorter AGENTS.md, with `guardian explain` for the rest; and quick command-line tests apart from those that build.
- **The end of the ideas list:** `guardian reduce`, and a few checks by tokens alone where the grammar can't read Zig.
- **`zig fmt --check` in `check`,** on changed files, and one `auto` item in the report for a formatter that failed.
- **From guardian's first run on a project it hadn't seen (game-of-life, 22 December 2026):** no pass without a test that ran, Clippy and rustfmt held to what changed, rustfmt's defaults over a user's own settings, `guardian format`, and fewer false findings from macros, benchmarks, comments and enum values.
- **Suggestions in the report:** parsers with no fuzz test, setup with no allocation test, and code written twice. They are guesses from the text, so nothing counts them.

## Next

- **A profile for ordinary programs,** with R3 and R5 as advice, for short-lived commands such as guardian. Not decided: it would weaken two rules.
- **`tree-sitter-zig`:** fix the grammar, upstream or vendored. `guardian reduce <file> unparsed` gives the cases.

## Known gaps

- **tree-sitter-zig 1.1.2** can't parse Zig 0.17's new `asm` clobber syntax, `async` as a name, or `error{…}` as a field type (73 of std's 600 files). In those regions guardian checks only what a few tokens show (`src/languages/zig/fallback.rs`).
- **The call graph** covers only functions that the tests' programs compile. It says how many that is, and which programs failed to build. For Rust, a cycle that crosses crates isn't seen, and an array inside a struct isn't counted. Rust's stack bounds count a turn of recursion in another crate once and then say "at least", leave out C code, and match a call through a pointer by its type, so one that recurses anywhere can make most entry points unbounded, as in guardian itself.
- **Mutation testing on Rust** runs only the tests of the mutant's own package, and has fewer kinds than Zig's.
- **Kept passes and results on Rust** go by a package's own files, its member dependencies' and the shared ones. A test that reads another package's files without depending on it, or a folder that git ignores, isn't seen: `guardian check --all` runs every test, but `mutate` has no such option.
- **Without types,** lint can't see an allocation behind `.into()` or `.clone()`, an error dropped with `drop(variable)`, or that the comment over a `catch unreachable` is beside the point. In Rust it sees `self.field.clone()` only where the struct is in the same file. It can't tell an `enum as u8`, which can't fail, from a cast that can (R16), nor an index that the code before it keeps in range (S23): both are reported.
- **What only running shows,** on Rust: `a * b + c` that can overflow a `u32`, a size of zero that panics later (`chunks(0)`), or a benchmark that panics outside its target. Overflow checks in `release-safe` find the first, and fuzz or property tests of the setters the second; `check` builds benchmarks through Clippy but doesn't run them.
- **Clippy on changed lines:** a warning that a change causes elsewhere, such as code nothing calls any more, is counted but fails nothing at guardian's levels.
- **Ownership** has no types, so it can't follow which union field is active, division by zero or `.?`, and it skips functions with a labelled `switch`.
