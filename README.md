# rust-guardrails

Agent instructions and checks that apply NASA's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) rules, plus parts of TigerStyle, to Rust projects. It is the Rust counterpart of `zig-guardrails`, and keeps its rule numbers.

- **Rules (R1–R20)** are requirements. A violation fails `cargo xtask test`.
- **Suggestions (S1–S18)** are advice: near-misses, and patterns that often lead to a violation.

| File                          | What it is                                                                              |
| ----------------------------- | --------------------------------------------------------------------------------------- |
| `AGENTS.md`                   | The rules, suggestions, workflow and checklist that coding agents follow                |
| `CLAUDE.md`                   | One line, `@AGENTS.md`, so Claude Code loads the same instructions                      |
| `.claude/settings.json`       | A Claude Code hook that runs `tidy` on each `.rs` file an agent edits                   |
| `Cargo.toml`                  | `[workspace.lints]`: the rules rustc and Clippy check. Also the `release-safe` profile  |
| `clippy.toml`, `rustfmt.toml` | Clippy thresholds (4 KiB stack arrays, two `bool` parameters) and 100 columns          |
| `.cargo/config.toml`          | The `cargo xtask` alias                                                                 |
| `tools/xtask/src/lint.rs`     | `tidy`'s checks, built on `syn`: what Clippy can't see                                  |
| `tools/xtask/src/errors.rs`   | Error-handling checks (R7, S16–S18) that `tidy` runs on each file                       |
| `tools/xtask/src/tidy.rs`     | `tidy`'s file walk, baseline and hook mode                                              |
| `tools/xtask/src/changed.rs`  | `tidy --changed`: which lines changed, from git                                         |
| `tools/xtask/src/main.rs`     | `cargo xtask test`, `tidy` and `mutate`                                                 |
| `justfile`                    | Drop-in recipes for every step: `just test`, `just advice`, `just check`, ...           |
| `starter/`                    | The near-empty manifest, library, executable and no-alloc test that `init --rust` uses  |
| `docs/power-of-ten.md`        | The ten rules, and what each one means in Rust                                          |
| `src/`                        | An example that passes every check, with one test of each kind AGENTS.md asks for       |
| `tests/no_alloc.rs`           | R3 at runtime: a counting global allocator fails the test if the hot path allocates     |

## Start a new project: `init --rust`

`init` is a fish function. It isn't part of this repository: it lives in your fish config, in `~/.config/fish/functions/init.fish`, with the Rust template in `__init_lang_rust.fish` next to it. It uses this checkout as the template, at `/Volumes/Code/rust-guardrails`; on another machine, clone the repository and point at it:

```bash
set -U init_template_rust /path/to/rust-guardrails
```

Then:

```bash
init --rust my-app
```

This creates `my-app/` with a `Cargo.toml` from `starter/` (the workspace, the `release-safe` profile and every lint), a near-empty `src/lib.rs`, a `src/main.rs` that does nothing, and a `tests/no_alloc.rs` with the counting allocator and an empty hot path to fill in. It adds `AGENTS.md`, `CLAUDE.md`, the Claude hook, `tools/xtask`, the Clippy and rustfmt configuration, the `justfile` and a `.gitignore`, runs `cargo xtask test`, creates a git repository, and leaves you in the directory.

`init`'s options (`--force`, `--no-check`, `--no-git`) work as they do for `--zig`. Existing files are never overwritten. A project that already has a `Cargo.toml` keeps it, and `init` says what to merge into it.

`starter/Cargo.toml` must keep the same profiles and lints as this repository's `Cargo.toml`. A test in `tools/xtask` fails when they drift apart, and `cargo xtask test` checks the starter's formatting.

## Add it to an existing project

1. Copy `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.cargo/config.toml`, `clippy.toml`, `rustfmt.toml`, `justfile` and `tools/xtask` into the project root. `init --rust --force` does this from inside the project, and it keeps every file that's already there.
2. Merge the `[workspace]` (with the `tools/xtask` member), the profiles and `[workspace.lints]` from `starter/Cargo.toml` into your `Cargo.toml`, and add `[lints] workspace = true` to each crate.
3. Copy `starter/tests/no_alloc.rs` and its `[[test]]` entry, and run your hot paths in it.
4. Run `cargo xtask tidy`. On an older codebase, record what's there now so that only new violations fail:

```bash
cargo xtask tidy --write-baseline
```

`tidy-baseline.txt` lists the violations each file is allowed to keep. A file fails only when a count rises above it. When counts fall, `tidy` says so; regenerate the baseline to lock them in. Clippy has no baseline: turn its lints on a group at a time, or add `#[expect]` where they fire.

## The justfile

| `just`               | Runs                                  | What it does                                                         |
| -------------------- | ------------------------------------- | -------------------------------------------------------------------- |
| `just test`          | `cargo xtask test`                    | fmt, Clippy, tests in `dev` and `release-safe`, and `tidy`           |
| `just unit`          | `cargo test`                          | The tests in `dev` only, for a fast loop                             |
| `just run <args>`    | `cargo run -- <args>`                 | Builds and runs the executable                                       |
| `just release`       | `cargo build --profile release-safe`  | The build that ships: optimized, with checks on                      |
| `just fmt`           | `cargo fmt --all`                     | Formats the sources                                                  |
| `just lint`          | Clippy, then `cargo xtask tidy`       | The rules only                                                       |
| `just advice`        | `cargo xtask tidy --advice`           | The rules, plus suggestions from `tidy` and Clippy                   |
| `just changed`       | `cargo xtask tidy --changed`          | `tidy`'s rules, on changed lines and new files only                  |
| `just baseline`      | `cargo xtask tidy --write-baseline`   | Records current violation counts in `tidy-baseline.txt`              |
| `just mutate <file>` | `cargo xtask mutate <file>`           | Mutation testing; needs `cargo install cargo-mutants`                |
| `just miri`          | `cargo +nightly miri test`            | Checks `unsafe` code for undefined behavior                          |
| `just check`         | `test`, then `changed`, then `advice` | Everything to run before handing work back                           |

zig-guardrails' `watch` and `fuzz` recipes have no counterpart: both need a tool Cargo doesn't ship (`cargo-watch`, `cargo-fuzz`), and adding one is a new dependency (R20).

## How the checks divide up

Zig has one tool, `tidy`, for nearly everything. Here rustc and Clippy already check a lot, with type information, so `tidy` covers only the rest:

| Rule | rustc / Clippy                                                     | `tidy` (syntax, one file)                                   | Elsewhere              |
| ---- | ------------------------------------------------------------------ | ----------------------------------------------------------- | ---------------------- |
| R1   |                                                                    | recursion within a file; types that contain themselves      |                        |
| R2   |                                                                    | `loop`, `while true`, `0..`, endless iterators, unbounded channels |                 |
| R3   | `large_stack_arrays` (4 KiB)                                       | allocating calls outside `new`/`init`                       | `tests/no_alloc.rs`    |
| R4   |                                                                    | 60 lines, counted as AGENTS.md says                         |                        |
| R5   |                                                                    | assertion density per file                                  |                        |
| R6   | `shadow_unrelated`                                                 | `static mut`, interior-mutable statics, `thread_local!`     |                        |
| R7   | `unwrap_used`, `let_underscore_must_use`, `unused_result_ok`, `wildcard_enum_match_arm`, `unnecessary_wraps` | `Err(..) => {}`; opaque public error types | `panic = "abort"` |
| R8   |                                                                    | `macro_rules!`, proc macros, `Any`/`TypeId`, `cfg(feature)` |                        |
| R9   | `unsafe_code`, `borrowed_box`, `redundant_allocation`              | `dyn`, `fn` pointers, raw pointers, `&&T`, `Rc<RefCell>`, `Weak` | Miri, for exceptions |
| R10  | `-D warnings`, pedantic                                            |                                                             | `dev` + `release-safe` |
| R11  | rustfmt                                                            | long strings and comments                                   |                        |
| R12  |                                                                    | `assert!(a && b)`                                           |                        |
| R16  | `as_conversions`, pedantic `cast_*`                                |                                                             |                        |
| R20  | `todo`, `unimplemented`, `dbg_macro`                               | `TODO`, `FIXME`, `XXX` comments                             |                        |

**Error handling** lives in `tools/xtask/src/errors.rs`, which `tidy` runs on each file:

- R7: an `Err(..)` arm with an empty body;
- S16: an `Err(_) =>` arm, which handles every error alike, including variants added later;
- S17: a variant of an `*Error` enum that nothing in its file constructs;
- S18: a `?` that can return after the function changed `self`. `Drop` already does what Zig's `errdefer` does for resources; what it can't undo is half-updated state.

**`--changed[=ref]`** keeps only findings on lines changed since `ref` (default `HEAD`), plus untracked files, and ignores the baseline. A finding about a function counts when any of its lines changed; R5's file-wide average counts only for new files. In a repository with no commits, every file is new.

Exceptions follow the tool. For `tidy`, it's a `// R2 exception: <why>` comment, as in zig-guardrails. For Clippy and rustc, it's `#[expect(lint, reason = "R7 exception: <why>")]`. `#[allow]` is banned, and a stale `#[expect]` fails the build.

## Limits

- `tidy` works from syntax, one file at a time. It doesn't see types, calls across files, or calls through traits and closures. For R1 it follows `name()`, `Self::name()`, `Type::name()` and `self.name()`, keyed by module and impl type, so it can miss recursion through any other kind of call.
- `tidy`'s R3 check is a heuristic: it flags calls that usually allocate. `push` past capacity is caught only at runtime, by `tests/no_alloc.rs`, and only for the paths that test runs.
- S17 sees only its own file, so a variant constructed in another file is reported. It's advice; leave it or add an exception.
- There's no counterpart to zig-guardrails' `callgraph`, which follows the whole program through LLVM IR. Rust's IR is much noisier (monomorphized generics, inlined `core`). `cargo-call-stack` does whole-program stack analysis on nightly, and is the next step if R1 across files matters.
- Test modules in their own file are recognized by name (`tests.rs`, `*_tests.rs`), since `tidy` can't follow `mod tests;`.
- The tools depend on `syn`, `proc-macro2`, `quote` and `serde_json`. Unlike zig-guardrails' tools they can't use `std` alone. They're dev tooling only; nothing ships with them.
