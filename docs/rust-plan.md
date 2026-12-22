# Plan: Rust support

A plan to bring Rust back to guardian beside Zig. Nothing here is built yet.

**In short:** restore the old Rust checks on `syn`, behind a proper language boundary, in nine phases. The lint and `guardian check` come first. The whole-program features (call graph, combined mutation, stack bounds) follow, each on its own. Zig keeps its present behaviour throughout.

## Evidence

"Old" is commit `219293e`, the parent of `bdb9f70`, which removed Rust. "Today" is `9e488ac`. Paths under "old" are read with `git show bdb9f70^:<path>`. Both versions were built in release mode in scratch clones. Timings are means from hyperfine on one arm64 Mac, with cargo 1.100.0, and include starting the process.

| Measured                                                                                        | Result                                |
| ----------------------------------------------------------------------------------------------- | ------------------------------------- |
| Old test suite                                                                                  | 183 unit and 19 end-to-end tests pass |
| Old lint, one 1,849-line file (`src/mutate.rs` of today)                                        | 11.2 ms                               |
| Old lint, the largest file in `Alter`'s `crates/*/src` (546 KB, generated)                      | 29.6 ms                               |
| Old lint, 4,495 files of crates and std (2.17 million lines)                                    | 767 ms                                |
| Old lint, every file of `Alter` (4,494 `.rs` files, and 763 in other languages it then covered) | 881 ms                                |
| `cargo metadata --no-deps`, guardian and `Alter`                                                | 10.3 ms, 22.8 ms                      |
| Today's lint on guardian's own `src` (no Zig files, so start-up only)                           | 6.0 ms                                |

`Alter` is a large local Cargo workspace. It was exported to a scratch folder and not changed.

Claims marked **(unverified)** were not tested. Sizes are estimates, with the old line counts as a guide: `src/languages/rust/` was 2,759 lines in eight files.

## 1. What to do with each old file

### Source

| Old file (lines)                             | Action    | Reason                                                                                                                                                                                                                    |
| -------------------------------------------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/languages/rust/mod.rs` (110)            | Adapt     | `package_of`, `package_arguments` and `is_test_file` are still right. `check` returns nothing for a file `syn` can't parse; it must say so instead.                                                                       |
| `src/languages/rust/checks.rs` (1,143)       | Adapt     | The checks and their fixtures hold. Its `Finding` has no column, so every finding has column 1; carry the column of the span. Split it: guardian has a 60-line function limit and the file is the longest of the old set. |
| `src/languages/rust/errors.rs` (261)         | Adapt     | Same column change. The checks stay.                                                                                                                                                                                      |
| `src/languages/rust/lexer.rs` (257)          | Restore   | Finds comments without parsing, so R11, R20 and exceptions work in a broken file. Add one function to it: the deepest nesting (section 3).                                                                                |
| `src/languages/rust/clippy.rs` (296)         | Adapt     | Build in `.guardian/`, not in the project's `target` (section 6). Read the workspace from `cargo metadata`, not from a line that is exactly `[workspace]`.                                                                |
| `src/languages/rust/ir.rs` (235)             | Rewrite   | It wrote one IR file per package, for the library or the first binary only, with no assembly. Today's `Program::emit` wants IR and assembly for every program the tests build. Keep the `cargo metadata` reading.         |
| `src/languages/rust/fuzz.rs` (169)           | Adapt     | Today's `fuzz_commands` takes no root and `FuzzCommand` lost its name. Both must return, as Rust has one run per target.                                                                                                  |
| `src/languages/rust/mutants.rs` (288)        | Adapt     | Today's `Mutant` has `replacement: String`, a `kind` and an `owner`. Add the newer kinds that mean something in Rust.                                                                                                     |
| `examples/rust_parse_gate.rs` (28)           | Adapt     | Fold into today's `examples/parse_gate.rs` with a language argument.                                                                                                                                                      |
| `fuzz/fuzz_targets/rust_lint.rs` (34)        | Restore   | Its 108 seeds in `fuzz/seeds/rust_lint` come back too.                                                                                                                                                                    |
| `guardian clippy` command (in `src/main.rs`) | Leave out | `check` runs Clippy, and `init rust` writes the same levels to `[lints]`, so `cargo clippy` gives the same answer. A project with its own `[lints]` keeps its own levels.                                                 |

### Rules, templates and tests

| Old file                                                                              | Action  | Reason                                                                                                                                                                                                                                                                     |
| ------------------------------------------------------------------------------------- | ------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tests/fixtures/rust` (109 `.rs` and 109 `.expected`)                                 | Restore | Each expectation is `<line> <ID>`, so adding columns breaks none. PLAN.md said 108 because one, `doc_mentions_self`, was not from the legacy tool. Add fixtures for R4, R10, R11 and S1, which have none.                                                                  |
| `rules/rust.md` (217)                                                                 | Adapt   | Merge with today's `rules/core.md`, which has changed since.                                                                                                                                                                                                               |
| `docs/AGENTS.rust.md` (467)                                                           | Rewrite | Generated. Run `guardian agents rust`; never restore by hand.                                                                                                                                                                                                              |
| `rules/registry.toml`, `[languages.rust]` and 41 `rust` values                        | Adapt   | Section 4 gives each value. The Clippy lint lists and ID map come back, with additions for unsafe code.                                                                                                                                                                    |
| `templates/rust/Cargo.toml`, `rustfmt.toml`, `src/lib.rs`, `src/main.rs`, `gitignore` | Restore | Nothing in them is out of date. The template has release-safe settings and takes its lints from the registry.                                                                                                                                                              |
| `templates/rust/tests/no_alloc.rs`                                                    | Restore | R3 at run time, which no lint can prove.                                                                                                                                                                                                                                   |
| `templates/rust/githooks/pre-commit`                                                  | Adapt   | One hook must serve both languages (section 6).                                                                                                                                                                                                                            |
| `templates/rust/CLAUDE.md`                                                            | Restore | One line.                                                                                                                                                                                                                                                                  |
| Six Rust tests in `tests/cli.rs`                                                      | Adapt   | `check_runs_a_rust_project`, `rust_steps_leave_the_project_build_alone`, `check_keeps_going_past_a_failing_package`, `check_fails_on_clippy_rule_findings`, `check_finds_rust_recursion_across_modules` and `init_rust_passes_its_own_check`. The report text has changed. |

### Rust parts of shared files

| Old part                                                     | Action    | Reason                                                                                  |
| ------------------------------------------------------------ | --------- | --------------------------------------------------------------------------------------- |
| `src/registry.rs`: `LintSettings`, `validate_lints`          | Restore   | Clippy's levels belong in the registry.                                                 |
| `src/check.rs`: `run_rust_tests`, `rust_lints`               | Adapt     | `check` now runs its steps side by side and reports progress.                           |
| `src/init.rs`: `scaffold_rust`, `package_name`, `crate_name` | Restore   | Fits today's `match language` in `src/init.rs:38`.                                      |
| `src/project.rs`: `is_cargo_workspace`                       | Adapt     | A package's build root is its workspace. It needs the language of the file (section 2). |
| `src/mutate.rs`: `scoped_commands`, `test_scope`             | Leave out | Today's engine chooses tests by test binary, which is finer.                            |
| `src/callgraph.rs`: `display_name`, `short_name`             | Adapt     | Demangle where names are shown or matched.                                              |
| `src/finding.rs`: exceptions read through attributes         | Restore   | `// R4 exception:` above `#[test]` must reach the function.                             |
| Python, TypeScript, Swift and `tree.rs`                      | Leave out | Not asked for.                                                                          |

## 2. A boundary for two languages

`Language` returns to two variants, and every `match` stays exhaustive with no `_` arm, so the compiler lists what is missing. Use enums and free functions, not a `dyn Language` trait: R9 forbids it.

Three kinds of code need different treatment:

1. **Choose by language.** Small functions that already take a `Language`: add an arm.
2. **Move behind a boundary.** Zig engines that shared code calls directly: callers must ask by language.
3. **Leave alone.** `src/languages/zig/*` stays Zig's.

### Every place that assumes Zig

| Place                                                                                                                                                                                                              | Assumption                                                                             | Change                                                                                                                                                                                                                                      |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/registry.rs`: `Language`, `ALL`, `from_name`, `name`, `Entry.zig`, `checked_by`, `Languages`, `language`, the test helper                                                                                     | One language                                                                           | Add `Rust` and a `rust` field to each.                                                                                                                                                                                                      |
| `src/languages/mod.rs`: `PATHSPECS`, `detect`                                                                                                                                                                      | Only `*.zig`; skips `build.zig`                                                        | Make the pathspecs a function of the project's languages. `check.rs` builds the fingerprint from them, so a fixed `*.rs` would make an edited `.rs` file in a Zig project ask for a new `check`. `build.rs` is ordinary code and is linted. |
| same: `GENERATED_DIRECTORIES`                                                                                                                                                                                      | No `target`                                                                            | Add `target`, but only beside a `Cargo.toml`. A Zig project may have a source folder of that name, and it must still be linted.                                                                                                             |
| same: `BUILD_FILE`, `is_build_root`, `language_of_build`, `language_for`                                                                                                                                           | A build has one language                                                               | `is_build_root(dir, language)`, and `languages_of_build(dir)` that returns a list.                                                                                                                                                          |
| same: `pub use zig::{Followed, Program, combine, imports, probe, source_paths, units}`                                                                                                                             | Zig's engines are everyone's                                                           | Kind 2. Remove the re-exports. `Program` becomes a shared type; the rest are named as `zig::…` by the Zig engine only.                                                                                                                      |
| same: `ownership`                                                                                                                                                                                                  | No language at all                                                                     | Filter by language. Today it would give `.rs` text to Zig's parser.                                                                                                                                                                         |
| same: `lint`, `lint_waived`, `mutants`                                                                                                                                                                             | No path                                                                                | Give them the path: Rust's test files are known by name.                                                                                                                                                                                    |
| same: `programs`, `test_support`, `first_pass`, `callee`, `compiler_version`, `cache_directories`, `copy_cache`, `cache_environment`, `outside_dependencies`, `test_commands`, `is_compile_error`, `fuzz_commands` | One arm                                                                                | Kind 1. `test_support` and `outside_dependencies` need real Rust versions: `#[cfg(test)] mod`, and `path` dependencies.                                                                                                                     |
| same: `is_failure_line`, `REPORTED_IDS`                                                                                                                                                                            | Zig's test runner; Zig's IDs                                                           | Take a language.                                                                                                                                                                                                                            |
| `src/lint.rs`: `add_ownership`, `say_unfollowed`                                                                                                                                                                   | Every file is Zig; "labelled switch"                                                   | Call it for Zig files only.                                                                                                                                                                                                                 |
| `src/reach.rs`: `check`, `reached`, `follow`, `matches`                                                                                                                                                            | `build.zig`, `@import`, `test "`                                                       | Keep the loop; choose the follower by language.                                                                                                                                                                                             |
| `src/project.rs`: `build_root`                                                                                                                                                                                     | The nearest `build.zig`                                                                | Take a language. Rust's is the nearest `[workspace]`, or else the nearest package.                                                                                                                                                          |
| `src/check.rs`: `run_tests`, `run_zig_tests`, `offers_optimize`, skip messages, `mutate_changed`                                                                                                                   | One build, one language; no format or linter step                                      | Loop over the builds (section 6).                                                                                                                                                                                                           |
| `src/init.rs`: `scaffold_zig`, `project_name`, the test command, `zig fmt`                                                                                                                                         | Zig's template                                                                         | Kind 1.                                                                                                                                                                                                                                     |
| `src/agents.rs`: `ZIG`                                                                                                                                                                                             | One rules text                                                                         | Kind 1.                                                                                                                                                                                                                                     |
| `src/fuzz.rs`: `SAVED`, the `.corpus` and `@embedFile` hint, the run's label                                                                                                                                       | Zig's fuzzer                                                                           | Kind 1. Use cargo-fuzz's artefact path for Rust.                                                                                                                                                                                            |
| `src/config.rs`: the example in the error; `[mutate]` and `[fuzz]` `test`                                                                                                                                          | One command per project                                                                | Accept `[mutate.rust] test` as well. `[mutate] test` stays Zig's.                                                                                                                                                                           |
| `src/mutate.rs`: `units`, `History`, `choose_command`, `copyable`, `function_of`, `stop_in_copies` (hard-codes `Language::Zig`), `SKIP_CALLS_DEFAULT`, survivor hints                                              | The engine is Zig's                                                                    | Kind 2. See below.                                                                                                                                                                                                                          |
| `src/mutate/combined.rs`, `direct.rs`, `session.rs`, `probes.rs`, `first_pass.rs`, `saved.rs`                                                                                                                      | `zig env`, `_zcu.o`, `std.zig.Server`, `@compileError`, `zig ast-check`, `zig version` | Kind 2: move under `src/mutate/zig/`.                                                                                                                                                                                                       |
| `src/callgraph.rs`: `pointed_to` (`start.`), `is_test_name` (splits on `.`), `without_numbers` (`__func_`)                                                                                                         | Zig's symbol names                                                                     | Kind 1: a small `Names` per language.                                                                                                                                                                                                       |
| `src/callgraph/stack.rs`: `PANICS`, `entry` (`Thread.…entryFn`, `[_, "main"]`)                                                                                                                                     | Zig's std                                                                              | The same `Names`.                                                                                                                                                                                                                           |
| `src/callgraph/ir.rs`                                                                                                                                                                                              | Nothing: it reads LLVM IR                                                              | None. It read a whole Rust program correctly (section 5).                                                                                                                                                                                   |
| `src/audit.rs`: `TOOL_IGNORES`; `src/triage.rs:506`                                                                                                                                                                | `zig fmt: off`; `zig fmt --check`                                                      | Add `rustfmt::skip`, and cargo's format step.                                                                                                                                                                                               |
| `src/main.rs`, `src/lib.rs`, `src/finding.rs`, `README.md`, `Cargo.toml`                                                                                                                                           | Text says Zig                                                                          | Reword.                                                                                                                                                                                                                                     |

`src/hook.rs`, `src/approved.rs`, `src/baseline.rs`, `src/git.rs` and `src/graph.rs` need no language of their own. The hook's one language question is which languages a project opted in to (section 6).

### Zig-only features

These stay Zig's, and the boundary says so with a reason the user can read, as `language_for` does today: the ownership walk, `@compileError` probes, `zig ast-check`, the test-runner protocol and unit discovery from the `--verbose` log. For mutation testing, the shared part is the list of targets, saved results, the recorder, accepted mutants, scoring and the report. Each language brings an engine: take targets, return verdicts.

## 3. The parser

**Recommendation: `syn`, with two additions: real columns and a nesting guard.**

No copy of the current `tree-sitter-rust` was available without a download. The comparison used the copy compiled into a local app, from November 2024, with `tree-sitter` 0.27.2. A newer grammar should parse more of the corpus **(unverified)**.

| Question                                                           | `syn` 3.0.10                                                                                                  | `tree-sitter-rust` (2024)                 |
| ------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| Columns                                                            | Real ones, from `span-locations`, which the old build already had on. Column 1 was an omission in our struct. | Real ones                                 |
| Valid files it can't read, of 4,495                                | 3 (unstable syntax in std)                                                                                    | 518                                       |
| The same for `Alter`, 4,494 files                                  | 1                                                                                                             | Not measured                              |
| Parse one 1,849-line file                                          | 4.3 ms                                                                                                        | 4.1 ms                                    |
| Parse the corpus, one thread                                       | 2,075 ms                                                                                                      | 2,325 ms                                  |
| A broken file: 463 breaks, one bracket, comma or semicolon removed | Nothing can be read                                                                                           | 83% of functions still read without error |
| 10,000 nested parentheses                                          | **Stack overflow; guardian dies**                                                                             | Parses                                    |
| The 109 fixtures                                                   | Pass today                                                                                                    | 1,404 lines of checks to write again      |
| New crates                                                         | `syn`, `proc-macro2`, `quote`                                                                                 | `tree-sitter-rust`                        |

`syn` reads nearly every valid file, costs nothing in time and keeps 109 fixtures that work. Its weakness is a file that is broken mid-edit. That matters little: the compiler rejects such a file anyway, and the next edit brings the findings back. So:

- **A file `syn` can't read** gets the checks that need no tree (R11, R20, exceptions) and a note with the parse error's line. The old tool said nothing. The edit hook shows the note and does not block; `lint` and `check` show it too, and `check` fails through the compiler.
- **A nesting guard.** The old lint aborts on 3,000 nested parentheses on the main thread, and somewhere between 600 and 800 on a worker thread, which has a smaller stack. A run of 20,000 `!` aborts it too. One hostile or generated file would kill the hook. Before parsing, `lexer.rs` counts bracket depth and runs of prefix operators; over 256, the file gets a note instead. The deepest file in `Alter` is about 26. Parse on threads with a fixed 8 MiB stack. The fuzz target then looks for any other way in.

Take `tree-sitter-rust` later only if notes on broken files prove common in practice.

## 4. Every ID

"Back" means as before. "New" means Rust did not have it. An ID keeps its meaning; R21 and S23 come back with the titles they have now.

### Rules

| ID                 | For Rust             | How                                                                                                                       |
| ------------------ | -------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| R1                 | Back                 | `lint`: recursion in a file, types that contain themselves; `callgraph` across files                                      |
| R2                 | Back                 | `lint`: `loop`, `while true`, endless iterators, unbounded channels                                                       |
| R3                 | Back                 | `lint`: allocation outside setup; `callgraph`: large arrays; Clippy `large_stack_arrays`; `no_alloc.rs`                   |
| R4                 | Back                 | `lint`                                                                                                                    |
| R5                 | Back                 | `lint`: assertion density, assertions that can't fail                                                                     |
| R6                 | Back                 | `lint`: `static mut`, interior-mutable statics, `thread_local!`; Clippy `shadow_unrelated`                                |
| R7                 | Back                 | `lint`: `Err(..) => {}`, proofs; Clippy: `unwrap_used`, ignored results                                                   |
| R8                 | Back                 | `lint`: `macro_rules!`, proc macros, `Any`, `cfg(feature)`                                                                |
| R9                 | Back                 | `lint`: `dyn`, function and raw pointers, `&&T`, `Rc<RefCell>`; rustc `unsafe_code`                                       |
| R10                | Back, extended       | `check`; `lint`: `#[expect]` reasons. New: files no target reaches, tests that expect nothing, `#[ignore]` with no reason |
| R11                | Back                 | rustfmt; `lint` for what it can't wrap                                                                                    |
| R12                | Back                 | `lint`                                                                                                                    |
| R13, R14, R17, R18 | Back                 | Review                                                                                                                    |
| R15                | Back                 | Review; Clippy `fn_params_excessive_bools`                                                                                |
| R16                | Back, left to Clippy | `as_conversions` and the `cast_*` lints                                                                                   |
| R19                | Back, left to Clippy | `large_types_passed_by_value`, `large_enum_variant`; review                                                               |
| R20                | Back                 | `lint`: `TODO` and the like; Clippy `todo`, `dbg_macro`                                                                   |
| R21                | New; was retired     | No undefined behaviour: approved `unsafe` code only (section 5)                                                           |
| R22                | Left to the language | Slices carry their length; raw pointers are R9                                                                            |
| R23                | Does not apply       | Headers are C's. Stays retired.                                                                                           |
| R24                | Left to rustc        | The borrow checker; review for `Rc` and `'static`                                                                         |
| R25                | Left to rustc        | `Send` and `Sync`; review                                                                                                 |
| R26                | Does not apply       | About UI views. Stays retired.                                                                                            |

### Suggestions

| ID              | For Rust                    | How                                                                                          |
| --------------- | --------------------------- | -------------------------------------------------------------------------------------------- |
| S1, S2, S3, S4  | Back                        | `lint`                                                                                       |
| S5              | Back, left to Clippy        | `integer_division`                                                                           |
| S6              | Back                        | `lint`: `..Default::default()`                                                               |
| S7, S8, S9, S10 | Back                        | `lint`                                                                                       |
| S11             | Does not apply              | Generics have bounds, and `Any` is R8                                                        |
| S12             | Back, left to Clippy        | `question_mark`                                                                              |
| S13             | Back, left to Clippy        | `print_stdout`, `print_stderr`                                                               |
| S14             | Back                        | `callgraph`                                                                                  |
| S15             | Back                        | `mutate`                                                                                     |
| S16             | Back                        | `lint`: `Err(_)`; enum values are Clippy's `wildcard_enum_match_arm`, which stays R7         |
| S17             | Back                        | `lint`: an `*Error` variant nothing makes                                                    |
| S18             | Back                        | `lint`: `?` after a change to `self`                                                         |
| S19             | Does not apply              | Stays retired. `usize` in a field is S8.                                                     |
| S20             | Does not apply in safe Rust | In `unsafe` code it is part of R21                                                           |
| S21, S22        | Does not apply              | C's. Stay retired.                                                                           |
| S23             | Back, left to Clippy        | `indexing_slicing`. No longer retired.                                                       |
| S24             | Stays retired               | Its meaning would suit `thread::sleep` in tests, but nobody has asked                        |
| S25             | Does not apply              | Stays retired                                                                                |
| S26             | New                         | `lint`: a `while` or `while let` that doesn't count and has no comment                       |
| S27             | Does not apply              | R7 already wants a proof in each `.expect` and `unreachable!`                                |
| S28             | New                         | `lint`: `Instant::now`, `SystemTime::now`, `rand`, `std::env`, `fs` and `net` outside `main` |
| S29             | New                         | `lint`: `encode`/`decode` and the like, in a file with tests                                 |
| S30             | New, left to rustc          | `dead_code`, mapped to S30 in `check`. No lint of our own.                                   |
| S31             | Left to rustc in safe code  | Unsafe: section 5                                                                            |
| S32             | Mostly left to rustc        | `Drop` releases. Unsafe, and `mem::forget` through Clippy: section 5                         |

Reported by `lint`, the IDs are those of the old visitor plus S26, S28, S29 and, later, R21. R10's reach check belongs to `src/reach.rs`.

## 5. Newer features

| Feature                       | Rust?            | When                                                                                                                                                |
| ----------------------------- | ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| Metamorphic tests of the lint | Yes              | Phase 2. Renames, blank lines and comments mean the same in Rust. `src/languages/zig/metamorphic.rs` edits Zig text, so write a Rust one beside it. |
| Approved exceptions           | Yes              | Phase 2 for comments, phase 3 for `#[expect]`                                                                                                       |
| Unreached files               | Yes              | Phase 8                                                                                                                                             |
| Combined mutation build       | Yes              | Phase 7                                                                                                                                             |
| Stack bounds                  | Yes, with limits | Phase 9                                                                                                                                             |
| Ownership (S20, S31, S32)     | No port          | A small check for `unsafe` in phase 8                                                                                                               |

**Approved exceptions.** `src/approved.rs` is neutral. `src/audit.rs` finds exceptions in comments only, but Rust also has `#[expect(clippy::x, reason = "R7 exception: …")]`. Count those reasons too, or approval can be bypassed with an attribute.

**Unreached files.** Start from each target's `src_path` in `cargo metadata --no-deps`, and follow `mod`, `#[path]` and `include!`. `cfg` is ignored: a file any configuration reaches is reached. Metadata costs 10 to 23 ms, so the edit hook fits beside a lint of 11 to 30 ms, with little to spare at the top end. Keep the answer in `.guardian/` by the manifests' hashes. If a `mod` sits inside a macro, say the build can't be followed and report nothing.

**Combined mutation build.** A hand-made copy with three mutants behind one `GUARDIAN_MUTANT` switch was built once, then run once per mutant. Two were caught. The third, `>` to `>=`, survived, as it should: it is equivalent there. The test binary takes 1.2 ms a run. Changing one file of guardian takes 442 ms to rebuild its unit-test binary (hyperfine, library tests only), and each one-at-a-time mutant pays that before its tests. Differences from Zig:

- libtest has no protocol like `std.zig.Server`, and its JSON output is nightly only (confirmed). Use `--list`, and then one process for each test with `--exact`. Both are stable, and a process per test contains a hang or an abort.
- The test binaries' paths come from `cargo test --no-run --message-format=json`. Don't guess them: cargo 1.100 puts them in `target/debug/build/…/out/`, not `target/debug/deps/`.
- A mutant that doesn't compile breaks the whole build. Run `cargo check` with JSON messages, drop the mutants its errors point at, and repeat a fixed number of times. rustc reports type errors before borrow errors, so expect more than one round **(unverified)**.
- `const fn`, constants, statics, patterns, macro arguments and `no_std` crates can't hold the switch. They run one at a time.
- Doctests are outside the count.

**Stack bounds.** Cargo's IR for a binary only declares what it calls in other crates. With `CARGO_PROFILE_DEV_LTO=fat`, set in the environment so no manifest changes, the IR held the whole program, std included: 2,645 functions in a small binary, and 3,041 in its test binary. Today's `src/callgraph/ir.rs` read it unchanged. It found source lines, true frame sizes (8,256 bytes for a function with an 8,192-byte array), calls through `dyn`, and the thread entry. Three things must change:

1. **Panics.** Every check can panic, and panic code is one huge cycle. Without a cut, the bound ran into a cycle of 503 functions. With `panicking` and `precondition_check` treated as `PANICS`, the same kind of program got a finite bound of about 100 KB. That is mostly std's environment and thread code, not the project's, so the report must name which part is ours.
2. **Names.** `main` and test names are found by Zig's patterns, so `main` was not listed as an entry point. Demangled names fix that.
3. **Cost.** Old guardian's own build took 18.1 s cold, with 365 MB of IR and 236 MB of assembly; reading it took 1.15 s. That would use most of the 30-second budget for `check` on one function. Bounds therefore run in `guardian callgraph`, and in `check` only when `guardian.toml` asks.

R1 across files and S14 don't need bounds. They can use a build with no LTO and lose only cycles that cross crates, as before. Phase 5 ships that.

**Unsafe code and S31.** In safe Rust rustc rejects use after release, double release and returned locals. What is left, all inside `unsafe` or at its edge:

- `Box::from_raw`, `Arc::from_raw` or `Vec::from_raw_parts` twice on one pointer
- `ptr::read` of a value that is still dropped afterwards, and use after `ManuallyDrop::drop`
- a raw pointer kept after its owner moved, reallocated or dropped
- `into_raw`, `mem::forget` and `Box::leak` with nothing to take the value back (S32)
- handles from C, released twice or never

Zig's ownership walk is not worth porting for this. It is a Zig lowering of 1,519 lines, and Rust code that follows R9 has no `unsafe` at all. Instead, for approved `unsafe` code:

1. Clippy's `undocumented_unsafe_blocks` and `multiple_unsafe_ops_per_block`, with rustc's `unsafe_op_in_unsafe_fn`, reported as R21. (All three names are accepted by Clippy 1.100; only the first was seen to fire.)
2. A check within one function for the first two cases above, reported as S31, and an `into_raw` that some path never takes back, as S32.
3. `cargo +nightly miri test` when Miri is installed, as an optional step. It finds far more than any lint. Nothing is installed for the user.

## 6. Check, init, hooks

### Which languages a project has

`.rs` files appear in some Zig projects, and those projects must not start failing. So the languages come from the opt-in: the first line of a generated AGENTS.md names them, or `languages = ["zig", "rust"]` in `guardian.toml`. If neither says, the answer is Zig. This decides the hook, `--changed`, the Stop check and `check`. A path given by name, such as `guardian lint src/a.rs`, is always linted.

### `guardian check` in Rust

1. **Tests:** `cargo test --all-targets --no-fail-fast`, again with `--profile release-safe` if the project defines it. This is the project's own command, so it uses the project's own `target`.
2. **Doctests:** `cargo test --doc`, since `--all-targets` leaves them out. New.
3. **Format:** `cargo fmt --check`, as one `auto` item.
4. **Clippy:** a package with its own `[lints]` table, or `lints.workspace = true`, runs at its own levels, with no flags from guardian. Any other package gets the registry's levels as flags. Flags apply to a whole run, so a workspace with both kinds takes two runs, each with its packages named by `-p`. Either way the registry's map gives each diagnostic its ID, and a lint with no ID is R10. The report says whose levels were used.

    A project with its own `[lints]` therefore gets the IDs left to Clippy (R16, R19, S5, S12, S13, S23 and parts of others) only for the lints it turns on, and `unsafe_code` only if it denies it. `init rust` writes the registry's levels to `[lints]` without the suggestions, as before, so those suggestions don't appear in a project it made.

5. **Changed files, call graph, mutants and fuzzing,** as for Zig, as each phase arrives.

**Nothing of the project's changes.** The old Clippy step built in the project's `target`. Every build of guardian's own now sets `CARGO_TARGET_DIR` to `.guardian/rust/target`. That folder must be outside `.guardian/ir`, which each call-graph run deletes. Pass `--locked` when there is a `Cargo.lock`. When there is none, cargo would write one, so build in a copy. The cost is one extra build of the dependencies, kept for later runs; the size limit on `.guardian/cache` should cover this folder too.

### Workspaces

`cargo metadata` gives the members, default members and excluded packages, and the target directory. Tests run with `--workspace`, and so does Clippy unless only some packages have their own `[lints]`. Mutation and fuzzing run by package. A `Cargo.toml` outside the workspace, such as `fuzz/Cargo.toml`, is its own build.

### Both languages in one repository

`check` runs one build today, the one at the working directory. It will also run a Rust build that holds changed `.rs` files, and the reverse for Zig. Builds run one after another. Each step is named by language (`test-debug`, `rust-test-dev`), and the report passes only if all do. A repository with only Zig gets the same steps, names and order as today.

### `init rust`

It writes the template, keeps every existing file, sets up the hook and runs `cargo test`. In a repository that already has guardian's AGENTS.md for Zig, it does not overwrite it. It prints the command that rebuilds the file for both: `guardian agents zig rust`, which writes the shared rules once and then each language's part.

### Hooks

- **Edit hook:** no change but the languages. Findings in a `.rs` file come from `syn` alone; nothing compiles. S30 is not held back for Rust, because only `check` reports it.
- **Stop hook:** the fingerprint must cover `.rs`, `Cargo.toml` and `Cargo.lock` in Rust projects.
- **Pre-commit:** one template, with a formatter line for each language the project has, then `guardian lint --changed=HEAD`. `init` keeps an existing hook and prints the line to add: `cargo fmt --check`, or `cargo fmt --all --check` for a workspace.

## 7. guardian on its own source

The old checks on today's source (`src`, `examples`, `fuzz/fuzz_targets` and `tests/cli.rs`) give **1,109 rule violations**. Clippy with the old levels gives **none**, and 493 suggestions (388 S23, 94 S13, 11 S5); `fuzz/` is a package of its own and was not in that run. guardian has its own `[lints]`, so from phase 3 `check` uses those, and the suggestions won't appear.

| ID  | Count | What to do                                                                                                        |
| --- | ----- | ----------------------------------------------------------------------------------------------------------------- |
| R3  | 913   | Exception. A short-lived tool allocates freely. One `// R3 exception:` at the top of each of 49 files.            |
| R5  | 54    | Baseline, and lower it as files are touched                                                                       |
| R11 | 43    | Fix: long comments and strings                                                                                    |
| R1  | 30    | 29 are in `zig/flow.rs` and one in `callgraph/ir.rs`. Both are already exceptions in PLAN.md; mark the two files. |
| R4  | 27    | Baseline. Splitting 27 functions is work of its own.                                                              |
| R7  | 13    | Fix: longer proofs, and two dropped errors                                                                        |
| R2  | 8     | Fix: bound each `loop`, or name why it ends                                                                       |
| R9  | 6     | Fix five `&&T`; an exception for the raw pointer for `signal`. Phase 1 removed the one `dyn`                      |
| R6  | 6     | Exceptions. `process.rs` and `progress.rs` are in PLAN.md; the counters in tests and the fuzz registry are not.   |
| R10 | 4     | Fix: add the ID to four `#[expect]` reasons                                                                       |
| R20 | 3     | Fix: one comment that names the markers, which the check should read past                                         |
| R12 | 2     | Fix                                                                                                               |

So 78 to fix, 81 to baseline and 950 as exceptions. Adding the Rust checks adds findings of the same kinds. `tests/fixtures/rust` breaks the rules on purpose, and lint has no way to leave a folder out today: give `guardian.toml` an `ignore` list, for fixtures only.

The baseline goes in `guardian-baseline.txt`. Opting guardian in also turns on its own Stop hook, so do it last in phase 4.

## 8. Phases

Each phase leaves every Zig test, fixture and message as it is. **The common check for Zig,** run before and after each phase:

- `cargo test --release` passes, with no Zig expectation edited.
- `guardian lint --advice .` in `/Volumes/Code/zig/gui` gives byte-identical output. `guardian callgraph` there does too.
- hyperfine shows no more than 5% added to linting one file.

| Phase                   | What ships                                                                                                                | Done when                                                                                                                                                                                                                           | Size                                            | Main risk                                                                                 |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------- | ----------------------------------------------------------------------------------------- |
| 1. Boundary             | Section 2, with `Language` still one variant: `src/mutate/zig/`, no re-exports, `Names`, languages from the opt-in        | The common check. `grep -rn "Language::Zig\|zig::" src --include='*.rs'` finds nothing outside `src/languages/`, `src/mutate/zig/`, the registry and `match` arms.                                                                  | Medium: about 800 lines moved or changed        | Breaking mutation testing without noticing. Compare a whole `mutate` run on one gui file. |
| 2. Lint                 | The `Rust` variant, parser, checks, columns, notes, nesting guard, registry values, `agents rust`, hooks, baseline, audit | 109 fixtures pass, with columns checked in new ones. The corpus lints with no crash. One file under 50 ms, `Alter` under 2 s. 10,000 nested parentheses give a note.                                                                | Large: about 2,200 lines, of which 1,900 return | Noise: guardian reporting on Rust in a project that only wanted Zig                       |
| 3. Check and init       | Tests, format, Clippy, workspaces, mixed repositories, `init rust`, pre-commit                                            | The six old CLI tests pass, with three new ones: a repository with both languages, one with no `Cargo.lock` that is left without one, and a workspace where one package has its own `[lints]`. `git status` is clean after `check`. | Medium: about 900 lines                         | Clippy's first build in `.guardian/` is slow on a large workspace                         |
| 4. On itself            | Section 7                                                                                                                 | `guardian check` passes on guardian                                                                                                                                                                                                 | Medium, mostly small edits                      | Fixing for the tool's sake. Keep to the table.                                            |
| 5. Call graph           | R1 across files, R3 and S14 arrays, for every target and test binary, with no LTO                                         | A test workspace's cross-file recursion and 8 KB array are reported with real lines. `guardian callgraph` on guardian takes seconds once warm.                                                                                      | Medium: about 500 lines                         | Closures and generics report one function many times                                      |
| 6. Mutation and fuzzing | One mutant at a time in copies; `fuzz_*` tests and cargo-fuzz                                                             | On ten chosen functions, the verdicts equal the old version's. The project's `target` is untouched.                                                                                                                                 | Large: about 900 lines                          | Slow: a rebuild for each mutant. Say so in the output.                                    |
| 7. Combined mutation    | Section 5                                                                                                                 | Verdicts equal phase 6's on guardian's own `src`, and the run is at least five times as fast                                                                                                                                        | Large: about 1,200 lines                        | Type inference: a switch around an expression can stop it compiling                       |
| 8. Newer lints          | S26, S28, S29, S30, unreached files, R10 tests, R21 and unsafe checks                                                     | Fixtures for each. Fewer than one false report in ten, by reading 50 findings from `Alter`.                                                                                                                                         | Medium: about 700 lines                         | Noise from S28                                                                            |
| 9. Stack bounds         | Section 5, fat LTO                                                                                                        | A known program's bound is within 10% of its measured use, or above it. Finite bounds where the project doesn't recurse.                                                                                                            | Medium: about 400 lines                         | std's own cycles hide the project's numbers                                               |

**Phase 1 is done** (20 December 2026), on the branch `rust-phase-1`. What the next phases need to know:

- Languages come from `Project::languages`: `languages` in `guardian.toml`, then the first line of AGENTS.md, then Zig.
- The `grep` also finds tests, `run_zig_tests` in `src/check.rs`, the call graph's entry for its fuzz target, and Zig as the default in `src/project.rs`. All four name Zig on purpose.
- `guardian callgraph` in gui isn't byte-identical even between two runs of the old version. The Zig compiler numbers a generic function's instances differently from run to run (`floats__func_1010`, `floats__func_1033`), so compare without those numbers.
- The `dyn` in `zig/ownership.rs` is gone, so it needs no R9 exception.
- Left for phase 2, as nothing in Zig needs them: `target` in `GENERATED_DIRECTORIES`, a list from `language_of_build`, and a path for `lint` and `mutants`.

**Phase 2 is done** (20 December 2026), merged to `main` as `a73f11c`. Against its "done when":

- **Fixtures:** all 109 old ones give their findings, through `rust_fixtures_give_their_findings`. Six new ones (`columns`, `r4_long_function`, `s1_near_limit`, `r10_expect_reason`, `r11_long_line`, `exception_above_attribute`) check columns as `line:column ID`, counted in characters.
- **Corpus:** the 4,495 `.rs` files in the cargo registry and std's source (2.17 M lines) lint with no crash in 5.0 s on one thread. syn can't read 3 of them, which get the note. `Alter`'s 4,494 files give 43,110 rule findings and 1 note.
- **Speed**, hyperfine, release: one `Alter` file takes 2.9 ms at the median size (289 lines), 6.4 ms at the 99th percentile (1,714 lines) and 17.2 ms for the largest (15,777 lines). The edit hook on the largest takes 28 ms. `guardian lint .` on `Alter` takes 1.15 s.
- **Nesting:** `rust_nesting_is_bounded` builds 14 ways to nest, from brackets to `else if`, `&` and `mod`. Each parses at the deepest the guard allows and is refused at 9,999.
- **Zig:** gui's `lint --advice .` is byte-identical to the version before phase 1, `callgraph` is the same without instance numbers, and `mutate`'s verdicts and report are identical. Linting one file takes 127.46 M instructions against 127.24 M (+0.2%). No Zig test, fixture or message changed.
- `cargo test` passes (180 unit, 2 ignored; 16 CLI); Clippy and `cargo fmt --check` are clean; the fuzz package type-checks.

What the next phases need to know:

- **The nesting limit is 512, not 256.** The guard counts what nests without brackets too (`a.b().c()`, `!!a`, `if … else if`), so it reads deeper than brackets alone, and one real file reaches 453. A debug build overflowed 8 MiB at about 450 nested blocks and 300 nested `mod`s, and 2 MiB at 48. So every file is parsed on a thread with a 64 MiB stack, which is address space only.
- **`reach::check` skips a language with no reach check** (`languages::checks_reach`). Before, it listed every source in the project before finding that out, which cost 80 ms per file in `Alter`.
- **Cargo's `target`** is left out only beside a `Cargo.toml`, both in the walk and in what git lists, so `src/target/mod.rs` is still linted.
- **Steps not built for Rust say so.** `check`'s test step says to run `cargo test`, `cargo fmt --check` and `cargo clippy --all-targets`. `callgraph`, `mutate` and `fuzz` stop with "isn't built for Rust yet", and `init rust` says there is no template. `rules/rust.md` says the same, and replaces the core text that promises mutants.
- **Left for later:** a Rust metamorphic test beside `src/languages/zig/metamorphic.rs` (section 5 put it in phase 2; not written), and `#[expect]` reasons in the approved-exceptions list (phase 3).

**Phase 3 is done** (20 December 2026), on `rust-phase-3`, merged to `main`. Against its "done when":

- **CLI tests:** 25 pass. Of the six old Rust ones, five came back adapted (`check_runs_a_rust_project`, `rust_steps_leave_the_project_build_alone`, `check_keeps_going_past_a_failing_package`, `check_fails_on_clippy_rule_findings`, `init_rust_passes_its_own_check`); their mutation and fuzzing parts wait for phase 6. `check_finds_rust_recursion_across_modules` needs the call graph, so it returns with phase 5. The new ones: `check_runs_both_languages`, `rust_check_leaves_no_lock_file`, `own_lints_win_in_a_workspace` and `init_rust_beside_zig_names_both`.
- **`git status` is clean after `check`**, with and without a `Cargo.lock` (`rust_steps_leave_the_project_build_alone`, `rust_check_leaves_no_lock_file`, `init_rust_passes_its_own_check`).
- **Zig:** gui's `lint --advice .` is byte-identical, `callgraph` is the same without instance numbers, `mutate`'s verdicts and report are identical, and so is the report of a whole `check --base=HEAD` against phase 2's binary. Linting one file takes 127.43 M instructions against 127.27 M (+0.13%). The pre-commit hook `init zig` writes is byte-identical, from the shared template.

What the next phases need to know:

- **Steps:** `rust-test-dev`, `rust-test-release-safe`, `rust-doctest`, `rust-fmt` and `rust-clippy`, in `src/check/rust.rs`. Another build's steps carry its folder: `rust-test-dev (tools/demo)`. Zig's names are as they were.
- **Where things run** (`src/languages/rust/cargo.rs`): with a `Cargo.lock`, in the project with `--locked`, the tests in its own target and Clippy in `.guardian/rust/target`. With none, everything runs in a copy in `.guardian/rust/copy/<folder>`, made from what git lists, which keeps the `Cargo.lock` cargo writes there. `cargo fmt`'s diffs then name the copy's paths.
- **Clippy** (`src/languages/rust/clippy.rs`) runs once for packages with their own `[lints]` and once, with guardian's flags and `clippy.toml`, for the rest, each naming its packages with `-p` unless it covers the whole workspace.
- **Which build is the main one** now comes from the project's languages (`language_of_build(root, wanted)`), Zig first. Before, a `Cargo.toml` made a Zig-only project's build Rust's.
- **Another build** that holds changed files gets its tests, and Rust's its lints; the call graph, mutation testing and fuzzing stay for the main build.
- **`#[expect]` reasons** are exceptions for the approved list (`languages::attribute_exceptions`); none goes stale there, as rustc reports an expectation that is no longer met.
- **`init rust`** writes the old template, with one pre-commit template for both languages. In a project with guardian's Zig AGENTS.md it keeps that and writes `guardian.toml` with both languages. `guardian agents zig rust`, one AGENTS.md for both, isn't built.
- **Clippy on `Alter`:** see below; it now builds in the project's `target` when it runs at the project's own levels.

**Phase 4 is done** (20 December 2026), on `rust-phase-4`, merged to `main`. `guardian check` passes on guardian: tests, doctests, `cargo fmt --check`, Clippy at guardian's own levels and lint on changed lines, and `git status` is clean after it. What was done, against section 7's table:

- **Lint went from 1,234 rule violations to 93,** all of them R4 (29) and R5 (64), which are in `guardian-baseline.txt`.
- **Exceptions:** a file-wide `//! R3 exception:` in each of the 58 files that allocate; R1 marked in `zig/flow.rs` (file-wide) and on `Types::fields`; R2 on six loops that wait on a child, a deadline or the command, and on the syntax-tree walk in `examples/dump.rs`; R6 on the globals in `process.rs`, `progress.rs`, the two test counters and the fuzz registries; R9 on the handler address for `signal`. Each is in PLAN.md's new table of approved exceptions, which `guardian.toml` names, so a new one fails lint until it is listed.
- **Fixed:** 42 long lines (comments rewrapped, strings split with `\` so their text is unchanged); 11 short `.expect` proofs and one dropped error; one bounded loop (`zig::ast_check`'s workers); four `&&T`; two compound assertions; IDs in four `#[expect]` reasons; the R20 comment.
- **Two checks were wrong,** and are fixed with fixtures: R1 took `zig::programs::Program` inside `enum Program` for recursion (`expressions::local_words` now skips another module's path), and R7 reported `Err(RecvTimeoutError::Timeout) => {}`, which passes over one kind of error on purpose (only `Err(_)`, `Err(..)` and `Err(name)` with an empty arm drop one now).
- **Found by running it on guardian:** `cargo test --all-targets` selects every binary, even one marked `test = false`, so `check` ran `fuzz/`'s five libFuzzer targets as tests, and each fuzzed with no end. The tests now run as plain `cargo test --no-fail-fast`, which keeps such targets out and runs the doctests too, so the `rust-doctest` step is gone (`rust_tests_keep_to_cargos_own_targets`).
- **New:** `ignore` in `guardian.toml`, for `tests/fixtures`, `fuzz/seeds` and `templates` (whose `Cargo.toml` has placeholders, and which `init_rust_passes_its_own_check` checks as written), tested in `lint_leaves_ignored_folders_out`.
- **Not done:** guardian has no `release-safe` profile; its `release` profile already keeps overflow checks and debug assertions, so `rust-test-release-safe` is skipped. Clippy's 923 suggestions are advice and weren't acted on.

**Phase 5 is done** (20 December 2026), on `rust-phase-5`. Against its "done when":

- **A test workspace's cross-file recursion and 8 KB array** are reported with their real lines, with and without a `Cargo.lock` (`callgraph_reads_rust_builds`).
- **`guardian callgraph` on guardian** covers 3 programs and 3,210 functions, and finds one S14: a 1,344-byte array in a test. It takes 0.6 s with nothing changed, about 17 s after an edit, of which 2 s is guardian's and the rest cargo's, and 47 s cold. All on a USB disk that reads 35 MB/s.
- **Zig:** gui's `lint --advice .` is byte-identical, and `callgraph` is the same without instance numbers.

What the next phases need to know:

- **Programs** (`src/languages/rust/programs.rs`): each member's library, binaries and test targets, built by `cargo rustc --profile test` with `-C link-dead-code`, since rustc otherwise leaves out what the tests don't reach. The arguments also set the debug information and optimization, so the project's profile can't hide calls or lines.
- **The IR is 420 MB** for guardian's library alone, so `digest.rs` keeps the 50 MB the graph reads and deletes the rest. It drops small stack slots and where a function's address is used, and there is no assembly: phase 9 needs all three, and a new number in the digest's first line.
- **256 codegen units** are asked for, as one unit took 103 s to build. rustc then writes a file for each, and a unit that didn't change comes back with the same size and time, so its part of the digest is used again.
- **rustc types every stack slot as bytes,** so an array is told by its variable's type in the debug information. One inside a struct, or in no variable, isn't counted.
- **`#[derive]` on a type that contains itself** gives an R1 for each derived method that recurses, beside the lint's R1 on the type. One exception comment above the attribute covers them.
- **Not run on `Alter`,** whose tests take 15 minutes to compile cold.

**Phase 6 is done** (20 December 2026), on `rust-phase-6`. Against its "done when":

- **The verdicts equal the old version's** on 46 mutants in 15 functions of guardian's `finding.rs`, `config.rs`, `project.rs` and `git.rs`: 36 caught and 10 survived in both. The new version took 2 min 25 s and the old 3 min 29 s, each timed once. `tests/cli.rs` was left out for both, since the old version's copies pass `CARGO_TARGET_DIR` on to the tests, which breaks those that run cargo. None of the 46 hung or failed to compile; `mutate_tests_rust_functions` covers both.
- **The project's `target` is untouched:** every file's name, size and time was the same afterwards.
- **Zig:** gui's `lint --advice .` is byte-identical, `mutate`'s verdicts and report are identical, and `callgraph` is the same without instance numbers.

What the next phases need to know:

- **Time.** One function with two mutants takes 18.3 s (hyperfine, 3 runs, the cache warm, no `tests/cli.rs`). With it, `finding.rs`'s 15 mutants take 3 min 14 s, the first build included: the build after a change is about 4 s, the unit tests 5 s and the command-line tests 35 s. So phase 7 can save the builds, but not the tests; choosing the tests that reach a function matters as much.
- **cargo is told where to build by arguments** (`cargo::building_in`), not variables, since tests inherit variables.
- **The unchanged tests run in a copy,** in the folder `0` each time, so `env!("CARGO_MANIFEST_DIR")` is the same and nothing is built again. Copied files keep their times for the same reason.
- **The kinds are the old version's.** Zig's others (statements taken out, conditions, `unreachable`) wait for phase 7, where each costs little.
- **Fuzzing** builds in `.guardian/rust/fuzz-target`. `cargo fuzz run` writes to the project's `fuzz/`, so the targets are built by cargo-fuzz and run directly. guardian's lint target reached 89,000 inputs in 10 minutes, so each target stops after 30 s unless `--runs` is given; `guardian fuzz` on guardian then takes 3 min 43 s.
- **guardian's own mutants run only its unit tests** (`[mutate.rust] test` in `guardian.toml`), decided on 20 December 2026. With `tests/cli.rs`, `guardian check` on this phase's 144 mutants had done 18 after 20 minutes, and was stopped; without it, all of `check` took 19 min 28 s. Both were on the repository's own USB disk, where 8 workers read their first copies slowly; the other timings here are from the internal disk. A mutant that only a command-line test would catch now shows as a survivor.
- **The 30 s limit on a cargo-fuzz target** doesn't cover loading its saved inputs: beside mutation testing, `zig_lint` took 349 s.
- **Fixed on the way:** with no `Cargo.lock`, the call graph emptied and refilled the copy that the tests were running in. Only files that differ are written now.
- **Not run on `Alter`.**

**Phase 7 is done** (22 December 2026), on `main`. Each mutant site sits behind `crate::guardian_mutant::on(N)`, and `GUARDIAN_RUST_MUTANT` chooses one. The unchanged run of each test notes the switches it reaches in the file that `GUARDIAN_RUST_REACH` names, and each mutant then runs only in those tests, quickest first, each test alone. A mutant whose switch doesn't compile is blamed by the error's byte and built by itself. So is one in a package with a test that fails unchanged, and one that only a test failing at random catches.

- **Time.** `guardian check` on guardian took 3 min 18 s in all, against about 24 min before: mutate 1 min 44 s (was 23 min 46 s), with 127 mutants in one build and 6 alone. Fuzzing took 2 min 18 s (was 16 min 07 s). Its targets now run side by side, and they no longer share the cores with the mutants.
- **The verdicts match one-by-one builds** on `src/git.rs`, 16 of 20 caught with the same 4 survivors, and on `mutate_tests_rust_functions`. They haven't been compared across all of `src`.
- **Fixed on the way:** the table of switches reached was sized by how many mutants were left. After one was taken out, the highest number fell outside it and was never noted.

**Phase 8 is done** (22 December 2026), on `rust-phase-8`, but for the checks inside `unsafe` code. Against its "done when":

- **Fixtures** for each new check: `s26_while`, `s28_sources`, `s29_round_trips` and `r10_tests`. Unit tests in `loops.rs`, `sources.rs` and `reach.rs` pin the shapes, and `lint_finds_unreached_rust_files` runs the reach check from the command line.
- **False reports,** read on `Alter`: of the 25 S28 and 14 S26 findings sampled last, none is false; of its 5 tests that expect nothing, one is, which only checks that hostile input is survived and doesn't say so in its name. The first version was much worse, and four changes came from reading it. A test named for not panicking, or ignored with a reason, is left alone (R10). A file or an address counts only when it is written out, since a test can choose one that the caller passes (S28: 1,653 to 635). A `while` that steps any variable its condition reads counts (S26: 431 to 369). A module for serde's `with` isn't an encoder (S29: 7 to 2).
- **Unreached files:** none in `Alter`. Cargo's own dependency files list about 160 sources never compiled there on a Mac: 109 are declared by a `mod` for another platform, and the others are named by `#[path]` or a string, are targets of their own, or have no package.
- **Speed:** all of `Alter` lints in 1.25 s, from 1.06 s (hyperfine, 8 runs), inside phase 2's 2 s. The edit hook lints one file and doesn't check reach.
- **Every finding `Alter` had is unchanged,** and gui's `lint --advice .` is byte-identical.

What differs from the plan:

- **Reach reads `Cargo.toml` itself,** not `cargo metadata`, so nothing is kept in `.guardian/`.
- **S30 isn't mapped.** `dead_code` fails `check` today as R10. S30 is a suggestion, so mapping it would let dead code pass.
- **R21 is three lints,** at guardian's levels: `undocumented_unsafe_blocks`, `multiple_unsafe_ops_per_block` and `unsafe_op_in_unsafe_fn`. A package with its own `[lints]` keeps its own.
- **Not built:** S31 and S32 inside `unsafe` functions, and Miri as a step of `check`. Code that follows R9 has no `unsafe`, and nothing here would have tested them.

**Phase 9 is done** (22 December 2026), on `rust-phase-9`. Against its "done when":

- **A known program's bound is within 10% of its measured use, or above it.** Four threads painted their stacks and read how much was used. The bounds were 19,520 to 20,864 bytes; the use, 2,448 to 15,856. Down to the project's own deepest function, where std's printing isn't in the way, two were 7,392 and 9,472 bytes against 7,584 and 9,712 used, 2.5% under: the rest is the system's C code, which isn't counted. `callgraph_bounds_a_rust_thread` measures a thread the same way each time.
- **Bounds are finite where the project doesn't recurse:** 22,416 bytes for that program's `main`. guardian's own are unbounded, since it recurses over syntax trees, and a call through a pointer is matched by type alone.
- **Time and size on guardian**, on its USB disk: 5.6 s with nothing changed (hyperfine, 3 runs), 2 min after an edit, most of it waiting for the disk, against about 17 s without bounds. The IR and assembly are 520 MB, reading them takes 1.5 GB of memory, and the folder is 937 MB. So `check` makes this build only when `guardian.toml` asks.
- **Zig:** gui's `callgraph` is the same without instance numbers.

What it took, beyond the plan:

- **`catch_unwind` is in `std::panicking`,** so cutting off panics by that name also cut off all that a thread runs. It is told apart, and what it is given is called only by what gave it.
- **What only a panic points to** can be called only from a panic's code. Without that, any `Box<dyn FnOnce()>` could print a backtrace: 76 KB for `main`, and 34 KB with it.
- **Running out of memory** counts as a panic.
- **A thread's closure** is called only by the function the system starts.
- **"At least"** is said where another crate recurses, since each turn is counted once. Sorting in std is enough to cause it, so most bounds say it.
- **Large frames** are taken a page at a time, in a loop. The reader takes the loop's end, on ARM and x86-64; only ARM was run.

These rest on names inside std (`spawn_unchecked`, `catch_unwind`, `__rust_try`), read from Rust 1.100. If std renames `spawn_unchecked`, no thread is listed and `callgraph_bounds_a_rust_thread` fails. If it renames another, a bound grows, or stops short of what a thread runs, which the same test sees.

**On `Alter`** (20 December 2026). Lint: 43,058 rule violations, matching the old version's counts, in 1.05 s; one file at the 99th percentile in 15.5 ms, the largest in 41.9 ms; with a baseline it passes. In 40 sampled findings, 6 were false: R2 took `std::array::from_fn` for `iter::from_fn` and a two-argument `repeat` helper for `iter::repeat`, R8 took an enum variant named `Any` for `std::any::Any`, and R1 took a local closure named like a function for a call to it. All four are fixed, with fixtures: a bare name is std's unless a `use` brings it from another module, a qualified one only under `iter` or `any`, `repeat` needs std's one argument, and a name a function binds isn't a call to another function. That took 394 findings away (R2 1,152 to 838, R8 572 to 508, R1 467 to 451); no other finding changed, and the lint costs 0.77% more instructions. `check` was too slow, for two reasons of guardian's, now fixed:

- **Clippy built from cold for nothing:** every package has its own `[lints]`, so Clippy ran as the project's own `cargo clippy`, yet built in `.guardian/rust/target`: 12 min 24 s. Without guardian's flags it now builds in the project's `target`, as the tests do: 121 s the first time, 0.93 s warm.
- **A vendored path dependency's warning failed it.** Clippy lints path dependencies too; only the workspace's own packages count now (`clippy_keeps_to_the_workspace_in_its_own_target`).

The rest is Alter's own suite: `cargo test --workspace` took 15 min 29 s to compile and ran past 13 min, one binary for 396 s. Alter's CONTRIBUTING.md tests one crate at a time. `check` has no setting for its test command, for either language.

**On `Alter` again** (22 December 2026), after its next 2,400 commits. The check crashed after 50 minutes, and showed these, now fixed:

- **A codegen unit with only statics in it** failed an assertion in `digest.rs`, which ended the whole run (`a_unit_without_functions_is_an_empty_part`).
- **No settings meant Zig,** so tests and lints were skipped and reported as a pass, while the call graph, mutation and fuzzing steps ignored the choice of language and ran on the Rust. A `Cargo.toml` with no `build.zig` now means Rust, in every step.
- **`init rust`** beside a project's own AGENTS.md wrote `languages = ["zig", "rust"]`.
- **25 tests failed under `cargo test`.** Many count what their process does. Of the 24 that `cargo nextest` ran again, 19 passed. A project with a nextest configuration now has its tests run with it.
- **Clippy took 21 min, 17.5 of them waiting** for cargo's lock on the folder the tests were building in, and the call graph and mutation waited for Clippy. It now has a line of steps of its own.
- **The call graph built one target at a time:** about 170 `cargo rustc` commands shared one locked folder. One command now builds them all, with guardian as the compiler's wrapper to add its arguments (`wrapper.rs`).
- **The disk.** The USB drive wrote 15 MB/s, and compilers sat at 0 to 5% CPU. guardian and its tests build in 8.8 s on the internal disk. `GUARDIAN_BUILD_DIR` puts guardian's builds elsewhere.

- **The IR filled the disk.** The call graph's build came to 49 GB before it was stopped, 24.6 GB of it IR and 16.3 GB copies of that for incremental builds. Each crate's IR is now digested and deleted as soon as the crate is compiled, and that build isn't incremental. On guardian, a first build takes the same 27 s, one after an edit 21.7 s and not 16.7 s, and the folder is 1.0 GB and not 1.8 GB.
- **`CARGO_INCREMENTAL=0`** gave no call graph at all: rustc then names its IR files another way, and `digest.rs` took each for a build of its own (`units_with_no_run_are_read_together`).

- **The call graph compiled and linked every test program,** and read only their IR. It now stops at the IR: the same 39,342 functions on guardian for about 15% less processor time, and none of the 12 GB of programs `Alter`'s build wrote.
- **Fuzzing waited for the tests,** and its two builds for each other. Each now has its own line and folder.
- **Four cargo commands at once each started a compiler per core.** They now share one jobserver, a named pipe (`jobs.rs`).
- **A commit made the last pass look stale,** so the Stop hook asked for a whole new check of the same source. The fingerprint is now of the source alone.

Tried and left out: tests without debug information build no faster on guardian.

- **Mutation testing's copies were on the USB drive** wherever the builds went: 189 s on guardian, and 32 s with them on the internal disk, where `GUARDIAN_BUILD_DIR` now puts them too.
- **cargo-fuzz compiles each crate on one core** by default. With 16 codegen units guardian's targets build in 14 s and not 49 s, and fuzz at nearly the same speed.

With all but the last two, a check of guardian on the internal disk took 127 s and not 168 s, each after an edit.

Phases 1 to 4 are the useful core. Phases 5, 6, 8 and 9 don't depend on each other; 7 needs 6. Budgets for `check` on Rust (30 s for one function) aren't promised: phase 6's timings are above, and phase 7 changes them.

## Dependencies

Agreed (decision 1).

All four were in the old `Cargo.toml`. They bring one more crate, `unicode-ident`.

| Crate            | Version then                                       | Why                                                             | When    |
| ---------------- | -------------------------------------------------- | --------------------------------------------------------------- | ------- |
| `syn`            | 3, features `full`, `parsing`, `printing`, `visit` | Parses Rust                                                     | Phase 2 |
| `proc-macro2`    | 1.0.107, `span-locations`                          | Lines and columns                                               | Phase 2 |
| `quote`          | 1.0.47                                             | `syn`'s `printing` needs it; we use it to compare types as text | Phase 2 |
| `rustc-demangle` | 0.1.28                                             | Readable names in the call graph                                | Phase 5 |

`tree-sitter-rust` is not needed. Clippy, rustfmt, cargo-fuzz and Miri are tools the user has or hasn't. guardian never installs them; a missing one is a step that says it was skipped, except Clippy and rustfmt, which fail.

## Exceptions to guardian's own rules

To list in PLAN.md as each arrives:

| Rule | Where                                                  | Why                                                                                     |
| ---- | ------------------------------------------------------ | --------------------------------------------------------------------------------------- |
| R1   | `languages/rust/visitor.rs`, `errors.rs`, `mutants.rs` | `syn`'s `Visit` walks the tree by recursion. The nesting guard bounds its depth.        |
| R1   | `syn`'s parser, in the dependency                      | The same, and the same guard                                                            |
| R3   | Every file of guardian                                 | A short-lived tool allocates freely. True already; unlisted.                            |
| R5   | `languages/rust/visitor.rs`                            | Many small visitor functions; the fixtures pin each check                               |
| R6   | `testing.rs`, `tests/cli.rs`, `fuzz/fuzz_targets/*`    | Counters for unique folder names, and the registry loaded once. True already; unlisted. |

No new `unsafe`.

## New wording for PLAN.md

Replace the "Zig only" decision with:

> **Zig and Rust.** guardian checks Zig and Rust, and no other language. Zig came first and sets the shape: a feature is built for Zig, and Rust gets it when it finds something rustc and Clippy don't. Each language's parser and engines stay behind `src/languages/` and `src/mutate/<language>/`, and shared code asks by language. A project is checked only in the languages it opted in to. The Python, TypeScript and Swift support was removed so the tool stays small enough to maintain; it is in the git history. An ID keeps one meaning for good. R21 and S23 are in use again for Rust, with the meaning they had. R23, R26, S19, S21, S22, S24 and S25 stay retired and are never reused for anything else.

R21 is first used in phase 8, so until then the wording names only S23 as back in use, and R21 stays in the retired list.

Under "Exceptions to guardian's own rules", add the table above. Under "Guardian never changes the project's own build", add: "Rust's builds go in `.guardian/rust/target`."

## 9. Decisions

Answered on 20 December 2026.

1. **The four crates come back.** Three in phase 2, and `rustc-demangle` with phase 5 if that goes ahead.
2. **`.rs` files in a Zig project aren't checked** unless AGENTS.md or `guardian.toml` names Rust.
3. **A half-edited Rust file doesn't block the edit hook.** It shows a note, and `check` fails on it.
4. **Each of guardian's files gets its own `// R3 exception:`.** The tool needs no special case.
5. **A project's own `[lints]` wins.** guardian's Clippy levels apply only to packages with none. A project's own `clippy.toml` still replaces guardian's settings.
6. **Phases 1 to 4 are agreed.** Phases 5 to 9 are decided after using those on real Rust code.
7. **guardian proves it first, then `Alter`,** with a baseline. The old lint finds 24,307 S2 and 22,725 R3 there.

## Not verified

- The current `tree-sitter-rust`; only a 2024 copy was tested.
- Whether a Clippy build in `.guardian/` stays fast on a workspace the size of `Alter`.
- Combined mutation beyond one hand-made function, and how many compile rounds real code needs.
- Stack bounds on a large program that doesn't recurse.
- x86-64, Linux and Windows. Every measurement was on an arm64 Mac.
- The old claim that 59,523 findings on 60 crates matched the legacy tool; that tool is retired.
