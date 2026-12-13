# Plan

## Decisions

- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents` or `guardian init`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads. A language's legacy checks are rewritten, not moved, and their tests become fixtures recording the legacy tool's own findings, so we know when the rewrite matches.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit. The generated AGENTS.md and the analyser both read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **One language at a time.** Zig is done. Rust is next, then C.

## Speed budgets

Feedback has to be fast enough that nobody waits for it. Each check runs at the point where it's cheap enough. These hold for every language.

| When                             | What                                                      | Budget          |
| -------------------------------- | --------------------------------------------------------- | --------------- |
| Each edit (hook, editor on save) | One file: parse, every per-file rule                      | < 50 ms         |
| Each shell command or commit     | Changed files, in parallel                                | < 500 ms        |
| On demand: `guardian callgraph`  | Recursion across files and stack arrays, from LLVM IR     | seconds         |
| `guardian check`, before done    | Tests, compiler lints, call graph, mutation testing, fuzz | seconds–minutes |

- Each finding gives `file:line:col`, ID, title and the registry's hint. The hook puts rule findings first and caps the count.
- Anything slower than a parse (a compiler, Clippy, a test run) stays out of the edit hook and goes in `check`.

## Zig: done

1. **Repository.** Started from zig-guardrails' history; the old template lived in `legacy/zig` while it was ported.
2. **Rules.** The registry, the rules rewritten (the Zig AGENTS.md is about 30% shorter, with R22, R24 and R25 added), suggestion IDs that mean one thing in every language, and the `guardian agents` generator.
3. **Core.** `guardian lint`, `baseline`, `check` and `hook`: findings, exception comments, the baseline, `--changed` from `git diff`, the Claude Code edit, Bash and Stop hooks, the fingerprinted check report, and parallel linting.
4. **Zig checks.** Every legacy per-file check, on tree-sitter-zig.
    - All 28 fixtures match the legacy tool exactly.
    - On all of Zig 0.17's standard library, guardian and the legacy tool agree on every one of 32,824 findings wherever tree-sitter parses the code.
    - **Grammar gaps:** tree-sitter-zig 1.1.2 can't parse 0.17's new `asm` clobber syntax, `async` as a name, or `error{…}` as a field type (73 of std's 600 files). guardian drops findings in unparsed regions rather than guess. To do: fix the grammar, upstream or vendored.
    - The edit hook takes about 10 ms on a 2,100-line file.
5. **Call graph** from LLVM IR (`zig test src/root.zig -femit-llvm-ir -fno-emit-bin`): R1 recursion across files, R3/S14 stack arrays, the deepest chain. It matches the legacy tool exactly and takes about 1 s. The IR analysis is language-neutral.
6. **Mutation testing and fuzzing.** Identical results to the legacy tool. Changed functions only, in parallel copies, with scaled hang timeouts: 41 s became 5.3 s on the legacy example.
    - 6a. **Fuzzing guardian itself:** a cargo-fuzz harness, plus seeded random tests in `cargo test`. It found and fixed a diff-parser crash.
7. **Integration.** `guardian init zig` (starter is `src/main.zig` only), the pre-commit hook, `guardian hooks --install`, and fish `init --zig` calling guardian.
8. **Retired** `legacy/zig` and the zig-guardrails checkout (in the Trash).

## Rust: next

What rust-guardrails had (now `legacy/rust`):

- **Per-file linter:** `tools/xtask/src/lint.rs` (1,118 lines, on `syn`), `errors.rs` (S16–S18) and `tidy.rs` (baseline, `--changed`, hooks), with 23 tests.
- **Clippy** with the `all` and `pedantic` groups plus a list of restriction lints, set in `Cargo.toml`'s `[lints]` and `clippy.toml`.
- **`tests/no_alloc.rs`:** a counting global allocator that fails if a hot path allocates after setup (R3 at run time).
- **cargo-mutants** for mutation testing.
- **Fuzzing:** `#[test] fn fuzz_*` tests driven by `FUZZ_RUNS`.
- **Build profiles:** `dev` and `release-safe` (overflow checks and debug assertions on, `panic = "abort"`).
- **No call graph.** "Review covers" recursion across files and through traits.

### Approach

- **Parse with `syn`, not tree-sitter.** It is Rust's own parser crate, as exact for Rust as `std.zig.Ast` was for Zig, and the legacy linter already uses it, so the port is mostly moving code. guardian is written in Rust, so there's no grammar to lag behind the language. `syn` drops comments, so a small Rust comment lexer handles R20 and exceptions. It has to cope with raw strings (`r#"…"#`), nested block comments, and `'a` lifetimes versus character literals.
- **Clippy is a check-time step.** `guardian check` runs `cargo clippy --message-format=json` with guardian's lint set passed as flags, so a project needs no `[lints]` table. guardian maps each lint to its rule ID through a new registry table. `guardian init rust` still writes `[lints]`, so editors show the same warnings. Clippy takes seconds, so it stays out of the edit hook, which runs only the `syn` checks.
- **Exceptions:** `// <ID> exception:` comments for guardian's findings, and `#[expect(lint, reason = "<ID> exception: …")]` for Clippy's. guardian checks that each `#[expect]` reason names a rule. It reports `#[allow]` as R10, as the legacy setup did.
- **Call graph from IR:** `cargo rustc --profile test -- --emit=llvm-ir`, with names demangled by the `rustc-demangle` crate. The existing analysis does the rest. That gives Rust cross-file recursion and stack-array checks, which the legacy setup never had.
- **Mutation testing with guardian's own engine,** not cargo-mutants: one tool, one report format, changed functions only. Rust's mutants are the same set as Zig's, with `&&`/`||` for `and`/`or`.
- **Compile cost is the risk.** Each Rust mutant rebuilds the crate, and each worker needs its own target directory. The plan is to seed each worker's target directory from a warm build (hard-linked, not copied), and measure against cargo-mutants on the legacy example before settling on it.
- **Fuzzing:** if the project has a cargo-fuzz `fuzz/` directory, run each target for a fixed time. Otherwise run the `fuzz_*` tests with `FUZZ_RUNS`, as the legacy setup did.
- **Two builds, as with Zig:**
    - The tests run in `dev` and in `release-safe` when the project defines that profile.
    - `guardian init rust` defines it.
- **Finding the build root:** the nearest `Cargo.toml` with a `[workspace]`, else the nearest `Cargo.toml`. A workspace is tested as a whole.

### Phases

1. **Done.** Brought in the history. rust-guardrails' three commits are in guardian under `legacy/rust` (merge `2f455b3`). Its GitHub repository is deleted, and the local checkout is in the Trash.
    - The legacy tools still build and pass their 35 tests from there.
    - The legacy `tidy` lints outside code, which is how phase 4 compares against it: `cd legacy/rust && cargo xtask tidy <path>`. All of Rust's std takes 3.2 s.
2. **Done.** Rules.
    - `rules/rust.md` is what Rust adds to `core.md`, condensed from the legacy AGENTS.md: `#[expect]` exceptions, recursive types, endless iterators and channels, hidden allocation, `unsafe` with Miri, and the rest.
    - The registry's `rust` column now names guardian's checks (`lint`, `callgraph`, `mutate`, Clippy in `check`). `Language::Rust` is in, with its setup prefixes and commands.
    - The generated `docs/AGENTS.rust.md` is 4,898 words against the legacy 6,523, with R22, R24 and R25 added. Tests check that it renders and stays current.
    - Until phase 3, `detect()` never returns Rust. The per-language functions' Rust arms are `unreachable!` with that proof.
3. **Done.** Language plumbing.
    - `.rs` files are Rust; `target/` is never source. Rust files get the checks every language shares (R11, R20, exceptions) until phase 4 adds the `syn` checks.
    - A comment lexer for Rust: nested block comments, raw strings with any number of `#`, byte and C strings, line continuations, and character literals told apart from lifetimes.
    - Exceptions read through `#[...]` attributes above a function, as the legacy tool did. Only comments carry markers; an `#[expect]` reason is Clippy's.
    - A build root is the nearest `build.zig` or `Cargo.toml`. A Cargo package inside a workspace belongs to the workspace.
    - `check`, `callgraph`, `mutate` and `fuzz` dispatch on the build's language. `check` runs `cargo test` in `dev`, and in `release-safe` when the project defines it. Steps a language can't run yet are skipped, and the report says why.
    - **Parity on 60 registry crates (2,159 files):** R11 matches legacy exactly (6,541 findings). R20 is 363 against 362; the extra is a TODO in a `/* */` comment, which legacy never read. The comparison found a lexer bug, fixed: a `\` line continuation in a string lost a line.
    - Speed: 10 ms for a 43,991-line file, 192 ms for all 2,159 files.
    - **For phase 4:** legacy `tidy` aborts the whole run on the first file `syn` can't parse, as Rust's std (unstable syntax) shows. guardian must report a parse failure per file and carry on.
4. **Done.** The per-file checks.
    - The legacy `lint.rs` and `errors.rs` are ported onto `syn`, in `src/languages/rust/`: R1–R9, R12 and S1–S4, S6–S10, S16–S18. Limits and setup names come from the registry; R11, R20 and exceptions are the shared code. Test files are told by path (`tests/`, `tests.rs`, `*_tests.rs`).
    - **Fixtures:** every string snippet in the 23 legacy tests, pulled out with `syn` and run through the legacy tool, is in `tests/fixtures/rust` with its findings. All 108 match.
    - **Parity on 60 registry crates (2,159 files):**
        - All 37,786 legacy rule findings match. guardian has one extra, a TODO in a block comment.
        - All 21,737 suggestions match exactly.
    - **Unparsable files:** legacy stops at the first file `syn` can't parse. guardian gives such a file only the shared checks and carries on. Rust's std is 3,004 files, of which 3 are unparsable (unstable syntax), and it lints in 628 ms.
    - **Speed:** the edit hook takes 5.8 ms on a 2,085-line file. The largest std file (62,676 lines) takes 139 ms.
    - **Fuzzing:** a `rust_lint` fuzz target and a seeded test. Under cargo-fuzz's `--cfg fuzzing`, proc-macro2 tracks no span locations, so every line is 0. guardian now treats that as line 1 instead of panicking. 3 million inputs, no crash.
    - Columns are 1 for Rust findings: the legacy checks report lines only. Columns from spans are a possible follow-up.
5. **Done.** Clippy in `check`.
    - **The registry holds Clippy's setup** (`[languages.rust.lints]`): the lint levels, the `clippy.toml` settings, and a lint-to-ID table. A lint not in the table counts as R10. The table is validated: every ID is a registry entry, and every advice lint maps to a suggestion. Advice lints never fail the check.
    - **The project needs no Clippy setup.** guardian passes the levels as flags and its config through `CLIPPY_CONF_DIR`; a project's own `clippy.toml` wins. `check` runs `cargo fmt --check` and then Clippy on every Rust build. Clippy's rule findings fail wherever they are, as `-D warnings` did. `guardian clippy` runs it on demand.
    - **`#[expect]` reasons:** an `#[expect]` whose reason doesn't start `<ID> exception:` is R10. This is a `syn` check, so the edit hook catches it at once. `#[allow]` is Clippy's `allow_attributes`, also R10.
    - **Checked:** guardian finds no rule violations on the legacy example, which passes its own `-D warnings`. On a scratch crate, `unwrap` is R7, `as` is R16, `#[allow]` is R10, division is S5 and `println!` is S13.
    - **Formatting:** `cargo fmt --check` follows the machine's own rustfmt settings when the project has none, as `cargo fmt` does. A failing step's report now keeps stdout, where rustfmt writes its diff.
6. **Done.** The call graph from rustc's LLVM IR.
    - **One module per package.** `cargo metadata` lists the packages, then `cargo rustc -p <package> --lib -- --emit=llvm-ir=…` writes each one's IR (the first binary for a package without a library).
        - It uses the library build because a test build is an executable, and generates code only for what its tests reach. A crate with no tests showed no functions at all.
        - Cargo skips a crate it thinks is up to date and then writes no IR, so a missing file triggers `cargo clean -p` and a rebuild.
    - **Modules merge.** The analysis reads several modules now: each resolves locations against its own metadata (which numbers from `!0` in every module), then calls join across modules by symbol name. Zig emits one module.
    - **Names:** demangled with `rustc-demangle` (v0 and legacy schemes), and shortened in messages (`<T as Trait>::f` becomes `T::f`, generic arguments dropped). A cycle shows its size and four names. Test code is recognized by `::tests::` paths.
    - **Checked:** a crate with recursion across modules and an 8 KiB array gives the two R1s and the R3, with readable names.
        - **On the legacy workspace** it finds what the legacy tools couldn't: 17 R1s in `xtask/src/errors.rs`, which recurses through `syn`'s `Visit` trait and has no exception.
        - `lint.rs`, which recurses the same way, carries a file-wide `R1 exception`, and is correctly waived.
    - **Speed:** 4.5 s on the legacy workspace when it rebuilds, 0.2 s when the build is current.
7. **Done.** Mutation testing and fuzzing.
    - **Mutants** come from `syn`'s tree: the same operator and `0`/`1` changes as Zig's, plus whole-body replacement as cargo-mutants does (`bool` bodies become `{ true }` and `{ false }`, unit bodies `{}`), which finds functions no test calls.
        - Not mutated: test code, `const` and `static` items, `const` blocks, macro arguments (so `assert!` conditions), `main`, and async or const function bodies.
    - **Warm workers.** Each worker's copy gets a copy-on-write clone of `target` (`cp -c` on APFS, `--reflink=auto` elsewhere), so its first build recompiles only the mutated crate. Cloning 264 MB takes 0.1 s.
    - **Against cargo-mutants** on the legacy example's `lib.rs`: cargo-mutants tries 25 mutants in 3.9 s and misses 3. Two of those are `Display` bodies, which guardian leaves alone; the third, the untested `Queue::is_empty`, guardian finds too (7 mutants, 2.4 s, after the baseline run).
    - **Fuzzing.** A `fn fuzz_*` test anywhere runs `cargo test --workspace --profile release-safe fuzz_` (`release` when there is no `release-safe`) with `FUZZ_RUNS`. Each `fuzz/fuzz_targets/<name>.rs` runs `cargo +nightly fuzz run <name> -- -runs=<n>`. The report has a line per run.
    - **The call graph** now reports a generic function once, not once per instance.
    - **Checked:** `guardian check` on a copy of the legacy example with one new untested function: 10.6 s in all. It mutates only that function (4 survivors), finds the 17 R1s in `xtask`, and runs 100,000 fuzz inputs. The Rust lint fuzz target and the seeded fuzz test now check mutants too (667,000 runs, no failures).
8. **Done.** Integration.
    - `guardian init rust` writes `Cargo.toml` (the `release-safe` profile, a `no_alloc` test without the harness, and a `[lints]` table generated from the registry), `clippy.toml` (also from the registry), `rustfmt.toml`, `src/main.rs` and `src/lib.rs`, `tests/no_alloc.rs`, AGENTS.md, CLAUDE.md, `.gitignore` and the pre-commit hook (`cargo fmt --check`, `guardian lint --changed`).
        - The lints come from the registry rather than a copied file, so the template can't drift from what `check` passes as flags. Advice lints stay out of `Cargo.toml`.
        - In an existing Cargo project it keeps `Cargo.toml` (and says when it has no `release-safe` profile) and any crate root.
        - For both languages, an existing `.gitignore` now gains the template's missing lines (`.guardian/`, build output) instead of being left as it is.
    - A new project passes its own `guardian check`: init in 1.6 s, check in 1.3 s. A test keeps it so.
    - Fish `init --rust` calls `guardian init rust`, as `init --zig` does; the rust-guardrails version is kept as `__init_lang_rust.fish.before-guardian`.
9. **Retire** `legacy/rust` and the rust-guardrails checkout. Its GitHub repository stays as it is unless you choose otherwise.

### Open questions, to settle as we reach them

- **Mutation speed.** If Rust mutation testing is still far slower than Zig's after per-worker target directories, the fallbacks are fewer mutants (changed lines rather than changed functions) or `cargo test` filtered to the changed module.
- **New dependencies.** `rustc-demangle` for the call graph. Anything else needs agreeing first.

## C: later

After Rust. The same shape: per-file checks on a parser (tree-sitter-c or clang), compiler warnings and sanitizers mapped onto IDs as Clippy's will be, the IR call graph from clang, and `/Volumes/Code/c-guardrails` retired at the end.
