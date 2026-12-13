# rust-guardrails

Agent instructions and checks that apply NASA's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) rules, plus parts of TigerStyle, to Rust projects. It is the Rust counterpart of `zig-guardrails`, and keeps its rule numbers.

- **Rules (R1–R20)** are requirements. A violation fails `cargo xtask test`.
- **Suggestions (S1–S18)** are advice: near-misses, and patterns that often lead to a violation.

| File                          | What it is                                                                             |
| ----------------------------- | -------------------------------------------------------------------------------------- |
| `AGENTS.md`                   | The rules, suggestions, workflow and checklist that coding agents follow               |
| `CLAUDE.md`                   | One line, `@AGENTS.md`, so Claude Code loads the same instructions                     |
| `.claude/settings.json`       | Claude Code hooks: `tidy` after each edit and shell command, `check` before stopping   |
| `.githooks/pre-commit`        | A git hook: `cargo fmt --check` and `tidy --changed` on every commit                   |
| `Cargo.toml`                  | `[workspace.lints]`: the rules rustc and Clippy check. Also the `release-safe` profile |
| `clippy.toml`, `rustfmt.toml` | Clippy thresholds (4 KiB stack arrays, two `bool` parameters) and 100 columns          |
| `.cargo/config.toml`          | The `cargo xtask` alias                                                                |
| `tools/xtask/src/lint.rs`     | `tidy`'s checks, built on `syn`: what Clippy can't see                                 |
| `tools/xtask/src/errors.rs`   | Error-handling checks (R7, S16–S18) that `tidy` runs on each file                      |
| `tools/xtask/src/tidy.rs`     | `tidy`'s file walk, baseline and hook mode                                             |
| `tools/xtask/src/changed.rs`  | `tidy --changed`: which lines changed, from git                                        |
| `tools/xtask/src/check.rs`    | `cargo xtask check`: every check before done, with a report; also the Stop hook        |
| `tools/xtask/src/main.rs`     | `cargo xtask test`, `tidy`, `mutate` and `check`                                       |
| `justfile`                    | Drop-in recipes for every step: `just test`, `just advice`, `just check`, ...          |
| `starter/`                    | The near-empty manifest, library, executable and no-alloc test that `init --rust` uses |
| `docs/power-of-ten.md`        | The ten rules, and what each one means in Rust                                         |
| `src/`                        | An example that passes every check, with one test of each kind AGENTS.md asks for, a fuzz test included |
| `tests/no_alloc.rs`           | R3 at runtime: a counting global allocator fails the test if the hot path allocates    |

## Start a new project: `init --rust`

`init` is a fish function. It isn't part of this repository: it lives in your fish config, in `~/.config/fish/functions/init.fish`, with the Rust template in `__init_lang_rust.fish` next to it. It uses this checkout as the template, at `/Volumes/Code/rust-guardrails`; on another machine, clone the repository and point at it:

```bash
set -U init_template_rust /path/to/rust-guardrails
```

Then:

```bash
init --rust my-app
```

This creates `my-app/` with a `Cargo.toml` from `starter/` (the workspace, the `release-safe` profile and every lint), a near-empty `src/lib.rs`, a `src/main.rs` that does nothing, and a `tests/no_alloc.rs` with the counting allocator and an empty hot path to fill in. It adds `AGENTS.md`, `CLAUDE.md`, the Claude hooks, the git hook, `tools/xtask`, the Clippy and rustfmt configuration, the `justfile` and a `.gitignore`, and runs `cargo xtask test`. It creates a git repository, turns on the pre-commit hook (`git config core.hooksPath .githooks`), and leaves you in the directory.

**Start the agent from inside the project.** Claude Code loads `.claude/settings.json` from the folder a session starts in. An agent that runs `init --rust` itself, or a session started in a parent folder, gets none of the project's hooks. `init` prints a warning when it runs inside a Claude Code session, and AGENTS.md tells the agent what to run by hand in that case. The git pre-commit hook works either way.

`cargo xtask check` needs cargo-mutants for mutation testing. Install it once with `cargo install --locked cargo-mutants`; without it the check fails and says why.

`init`'s options (`--force`, `--no-check`, `--no-git`) work as they do for `--zig`. Existing files are never overwritten. A project that already has a `Cargo.toml` keeps it, and `init` says what to merge into it.

`starter/Cargo.toml` must keep the same profiles and lints as this repository's `Cargo.toml`. A test in `tools/xtask` fails when they drift apart, and `cargo xtask test` checks the starter's formatting.

## Add it to an existing project

1. Copy `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.githooks/`, `.cargo/config.toml`, `clippy.toml`, `rustfmt.toml`, `justfile` and `tools/xtask` into the project root. `init --rust --force` does this from inside the project, and it keeps every file that's already there. Turn on the git hook with `just hooks`.
2. Merge the `[workspace]` (with the `tools/xtask` member), the profiles and `[workspace.lints]` from `starter/Cargo.toml` into your `Cargo.toml`, and add `[lints] workspace = true` to each crate.
3. Copy `starter/tests/no_alloc.rs` and its `[[test]]` entry, and run your hot paths in it.
4. Run `cargo xtask tidy`. On an older codebase, record what's there now so that only new violations fail:

```bash
cargo xtask tidy --write-baseline
```

`tidy-baseline.txt` lists the violations each file is allowed to keep. A file fails only when a count rises above it. When counts fall, `tidy` says so; regenerate the baseline to lock them in. Clippy has no baseline: turn its lints on a group at a time, or add `#[expect]` where they fire.

## The justfile

| `just`               | Runs                                  | What it does                                               |
| -------------------- | ------------------------------------- | ---------------------------------------------------------- |
| `just test`          | `cargo xtask test`                    | fmt, Clippy, tests in `dev` and `release-safe`, and `tidy` |
| `just unit`          | `cargo test`                          | The tests in `dev` only, for a fast loop                   |
| `just run <args>`    | `cargo run -- <args>`                 | Builds and runs the executable                             |
| `just release`       | `cargo build --profile release-safe`  | The build that ships: optimized, with checks on            |
| `just fmt`           | `cargo fmt --all`                     | Formats the sources                                        |
| `just lint`          | Clippy, then `cargo xtask tidy`       | The rules only                                             |
| `just advice`        | `cargo xtask tidy --advice`           | The rules, plus suggestions from `tidy` and Clippy         |
| `just changed`       | `cargo xtask tidy --changed`          | `tidy`'s rules, on changed lines and new files only        |
| `just baseline`      | `cargo xtask tidy --write-baseline`   | Records current violation counts in `tidy-baseline.txt`    |
| `just mutate <file>` | `cargo xtask mutate <file>`           | Mutation testing with cargo-mutants, in a copy of the project |
| `just fuzz <runs>`   | `FUZZ_RUNS=<runs> cargo test ... fuzz_` | The `fuzz_*` tests, for that many inputs each, in release-safe |
| `just miri`          | `cargo +nightly miri test`            | Checks `unsafe` code for undefined behavior                |
| `just check`         | `cargo xtask check`                   | Everything before handing work back; writes `target/check-report.txt` |
| `just review`        | `cargo xtask tidy --advice`           | The suggestions, to act on after `check`                   |
| `just hooks`         | `git config core.hooksPath .githooks` | Turns on the git pre-commit hook in an existing clone      |

zig-guardrails' `watch` recipe has no counterpart: it needs `cargo-watch`, and adding a tool is a new dependency (R20). Its `fuzz` recipe uses Zig's built-in fuzzer; Rust has none in std, so fuzz tests here are ordinary `#[test] fn fuzz_*` tests that draw seeded random input `FUZZ_RUNS` times. That needs no dependency, though it is random testing rather than coverage-guided fuzzing.

## How the checks divide up

Zig has one tool, `tidy`, for nearly everything. Here rustc and Clippy already check a lot, with type information, so `tidy` covers only the rest:

| Rule | rustc / Clippy                                                                                               | `tidy` (syntax, one file)                                          | Elsewhere              |
| ---- | ------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------ | ---------------------- |
| R1   |                                                                                                              | recursion within a file; types that contain themselves             |                        |
| R2   |                                                                                                              | `loop`, `while true`, `0..`, endless iterators, unbounded channels |                        |
| R3   | `large_stack_arrays` (4 KiB)                                                                                 | allocating calls outside `new`/`init`; setup names with `_and_`    | `tests/no_alloc.rs`    |
| R4   |                                                                                                              | 60 lines, counted as AGENTS.md says                                |                        |
| R5   | `assertions_on_constants`, `eq_op`, `absurd_extreme_comparisons`                                             | density per file; assertions that can't fail, not counted          |                        |
| R6   | `shadow_unrelated`                                                                                           | `static mut`, interior-mutable statics, `thread_local!`            |                        |
| R7   | `unwrap_used`, `let_underscore_must_use`, `unused_result_ok`, `wildcard_enum_match_arm`, `unnecessary_wraps` | `Err(..) => {}`; opaque public errors; 4-word proofs for `expect`, `unreachable!` | `panic = "abort"` |
| R8   |                                                                                                              | `macro_rules!`, proc macros, `Any`/`TypeId`, `cfg(feature)`        |                        |
| R9   | `unsafe_code`, `borrowed_box`, `redundant_allocation`                                                        | `dyn`, `fn` pointers, raw pointers, `&&T`, `Rc<RefCell>`, `Weak`   | Miri, for exceptions   |
| R10  | `-D warnings`, pedantic                                                                                      |                                                                    | `dev` + `release-safe`; `check` |
| R11  | rustfmt                                                                                                      | long strings and comments                                          |                        |
| R12  |                                                                                                              | `assert!(a && b)`                                                  |                        |
| R16  | `as_conversions`, pedantic `cast_*`                                                                          |                                                                    |                        |
| R20  | `todo`, `unimplemented`, `dbg_macro`                                                                         | `TODO`, `FIXME`, `XXX` comments, as whole words                    |                        |

**Error handling** lives in `tools/xtask/src/errors.rs`, which `tidy` runs on each file:

- R7: an `Err(..)` arm with an empty body;
- S16: an `Err(_) =>` arm, which handles every error alike, including variants added later;
- S17: a variant of an `*Error` enum that nothing in its file constructs;
- S18: a `?` that can return after the function changed `self`. `Drop` already does what Zig's `errdefer` does for resources; what it can't undo is half-updated state.

**`--changed[=ref]`** keeps only findings on lines changed since `ref` (default `HEAD`), plus untracked files, and ignores the baseline. A finding about a function counts when any of its lines changed; R5's file-wide average counts only for new files. In a repository with no commits, every file is new.

**Test code** is exempt from R3, R5, S2 and the R7 proofs: everything under `tests/`, in a `#[cfg(test)]` module or a `#[test]` function, and files named `tests.rs` or `*_tests.rs`. `--advice` leaves out suggestions for files under `tools/` (the template's own code) unless they are named on the command line.

**`check`, before done:** runs `cargo xtask test`, `tidy --changed=<base>`, cargo-mutants on every `src/` file changed since `<base>` with no cap, and the `fuzz_*` tests with `FUZZ_RUNS=100000` when there are any. `<base>` is the commit of the last passing check, else the first commit. It writes `target/check-report.txt` with the commit, a fingerprint of the working tree, each step's result, each file's mutation score and every missed mutant. cargo-mutants works in a copy of the project, reports mutants that don't compile ("unviable") separately, and times out runs that hang; `check` counts a timeout as caught.

**The Claude Code hooks:**

- After each `Edit` or `Write`, `tidy` lints the edited `.rs` file and applies the baseline. Rule violations go to the agent as an error (exit status 2); suggestions go as a note (`additionalContext`).
- After each Bash command, `tidy` lints every line changed since `HEAD`, since a command can edit files too. It reports rule violations only, and only when the report differs from the last one (kept in `target/tidy-bash-hook.txt`).
- On Stop, `check --stop` blocks the agent once when code under `src/` changed since the last passing check, telling it to run `cargo xtask check`. A second stop goes through, so an agent can still stop to ask a question.
- `cargo xtask` builds the tools on first use, so that run takes a while; later runs use the cache.

**The git hook** `.githooks/pre-commit` runs `cargo fmt --check` and `tidy --changed=HEAD` on every commit.

Exceptions follow the tool. For `tidy`, it's a `// R2 exception: <why>` comment, as in zig-guardrails. For Clippy and rustc, it's `#[expect(lint, reason = "R7 exception: <why>")]`. `#[allow]` is banned, and a stale `#[expect]` fails the build.

## Limits

- `tidy` works from syntax, one file at a time. It doesn't see types, calls across files, or calls through traits and closures. For R1 it follows `name()`, `Self::name()`, `Type::name()` and `self.name()`, keyed by module and impl type, so it can miss recursion through any other kind of call.
- `tidy`'s R3 check is a heuristic: it flags calls that usually allocate. `push` past capacity is caught only at runtime, by `tests/no_alloc.rs`, and only for the paths that test runs.
- S17 sees only its own file, so a variant constructed in another file is reported. It's advice; leave it or add an exception.
- There's no counterpart to zig-guardrails' `callgraph`, which follows the whole program through LLVM IR. Rust's IR is much noisier (monomorphized generics, inlined `core`). `cargo-call-stack` does whole-program stack analysis on nightly, and is the next step if R1 across files matters.
- Test modules in their own file are recognized by name (`tests.rs`, `*_tests.rs`), since `tidy` can't follow `mod tests;`.
- The Stop hook trusts `target/check-report.txt`; `cargo xtask check` is what writes it.
- cargo-mutants (27.1) doesn't try off-by-one changes to a comparison: it replaces `>=` with `<`, never with `>`. An untested boundary can survive mutation testing, so the limit tests R10 asks for (exactly full, one past full) still matter.
- The fuzz tests are seeded random tests, not a coverage-guided fuzzer, so they find shallow bugs well and deep ones by luck. Mixing in mutations of valid input helps.
- The tools depend on `syn`, `proc-macro2`, `quote` and `serde_json`. Unlike zig-guardrails' tools they can't use `std` alone. They're dev tooling only; nothing ships with them.
