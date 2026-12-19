# Plan

## Decisions

- **Zig and Rust.** guardian checks Zig and Rust, and no other language. Zig came first and sets the shape: a feature is built for Zig, and Rust gets it when it finds something rustc and Clippy don't. Each language's parser and engines stay behind `src/languages/` and `src/mutate/<language>/`, and shared code asks by language. A project is checked only in the languages it opted in to. The Python, TypeScript and Swift support was removed so the tool stays small enough to maintain; it is in the git history. An ID keeps one meaning for good. S23 is in use again for Rust, with the meaning it had. R21, R23, R26, S19, S21, S22, S24 and S25 stay retired and are never reused for anything else.
- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents zig` or `guardian init zig`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit. The generated AGENTS.md, the analyser and `guardian init` all read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **Every run ends with results.** A hung test is stopped after a silence (`GUARDIAN_IDLE_MINUTES`, 15 by default), one failing test hides no other's results, and each step's whole output is kept in `.guardian/steps/`.
- **guardian never changes the project's own build.** A step that compiles for its own ends does it in `.guardian/` or in a copy. The call graph builds in Zig's own cache, which is content-addressed, so it only adds to it. Mutation testing's copies start as copy-on-write clones of `.guardian/cache`, which holds one build of the tests; a clone of the project's whole cache was 6 GB per worker in gui. Rust's builds go in `.guardian/rust/target`, and a workspace with no `Cargo.lock` is built in a copy in `.guardian/rust/copy/`, so cargo writes no lock file into the project.
- **Shared code asks by language.** Zig's parser and engines stay behind `src/languages/zig/` and `src/mutate/zig/`. Other code calls a function that takes a `Language` and matches on it with no `_` arm, so the compiler lists what a second language would need. A project is checked in the languages it opted in to; a file named on the command line is checked anyway.
- **New dependencies are agreed first.**
- **Exceptions to guardian's own rules.** `src/process.rs` has the only `unsafe` code: the system calls `signal` and `kill`, which Rust's standard library has no safe form of. `src/process.rs` and `src/progress.rs` each hold global state, the last signal and the progress so far, since a signal can come at any point. Two functions recurse, against R1: lowering a Zig function to steps (`src/languages/zig/flow.rs`) and reading LLVM types (`src/callgraph/ir.rs`) follow the nesting of their input, and each stops at a fixed depth. Rust's checks recurse too (R1): `syn`'s parser and its `Visit` walk, in `src/languages/rust/visitor.rs` and `errors.rs`, follow the nesting of the source. `lexer::nesting` refuses a file nested more than 512 deep before it is parsed, and the parse runs on a thread with a 64 MiB stack. `visitor.rs` has many small visitor functions with no assertions of their own (R5); the fixtures pin each check.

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
- Anything slower than a parse (a compiler, a test run) stays out of the edit hook and goes in `check`.

## Done

The details are in the git history.

- **Per-file checks** on tree-sitter-zig, matching the legacy zig-guardrails on all 28 fixtures and all 32,824 findings in Zig 0.17's std when they were ported. Since then, checks from gui's linter: more of R1, R3 and R7–R10, S26 and S27, and R4 counting a generic type without its functions.
- **Checks across files:** source the build doesn't reach (R10), and exceptions missing from the project's approved list.
- **The LLVM IR call graph:** R1 across files, R3 and S14 stack arrays, for every program the project's tests build.
- **Mutation testing** from one build for most mutants, with the rest in parallel copies with warm caches, only the tests that call each, results kept between runs, and a list of accepted mutants. The kinds from zentinel and cargo-mutants (once listed in `docs/mutation-ideas.md`, now in the git history at `9e488ac`), a first pass through `zig ast-check`, and a hint on each survivor. Also **fuzzing** through `zig build test --fuzz`.
- **`guardian init zig`** and the Claude Code hooks.
- **`guardian report`:** findings grouped by cause and ranked by tier and effort, hotspots, survivors by function, the exception audit, baseline progress, snapshots in `.guardian/history/` and `--json`.

- **From the ideas list (`docs/project-ideas.md`, now in the git history at `9e488ac`), sections 1 to 4:** seeds recorded and replayable (`mutate --seed`), "caught by chance", "no coverage" and a score, the count of mutants outside the combined build with `[mutate] static = "skip"`, `if` conditions as `true` and `false`, failing fuzz inputs kept and no longer passing, property tests that shrink and exhaustive small-input tests of guardian itself, metamorphic tests of the lint, and checks from zlinter and zwanzig with S28 and S29.

- **Section 5, ownership:** a symbol table (S30), and a bounded walk over each function's paths with a summary per function, across files (S20, S31, S32). Summaries aren't cached: they add 2 to 4 ms to a file in gui.
- **Section 6, stack bounds:** for `main`, each thread and each exported function, with real frame sizes and calls through pointers.

## Next

- **The rest of the ideas list:** `guardian reduce` (7); a token-level fallback in unparsed regions (8).
- **Report suggestions:** fuzz tests for parsers, heap tests, repeated patterns.
- **A format step in `check`:** `zig fmt --check`, so R11 layout findings come back as one `auto` item, as the report already supports.

## Known gaps

- **tree-sitter-zig 1.1.2** can't parse Zig 0.17's new `asm` clobber syntax, `async` as a name, or `error{…}` as a field type (73 of std's 600 files). guardian drops findings in unparsed regions. The grammar needs fixing, upstream or vendored.
- **The call graph** covers only functions that the tests' programs compile. It says how many that is, and which programs failed to build.
- **Ownership** has no types, so it can't follow which union field is active, division by zero or `.?`, and it skips functions with a labelled `switch`.
