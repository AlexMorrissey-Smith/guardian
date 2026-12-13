# Plan

## Decisions

- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents` or `guardian init`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads. A language's legacy checks are rewritten, not moved, and their tests become fixtures recording the legacy tool's own findings, so we know when the rewrite matches.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit. The generated AGENTS.md and the analyser both read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **One language at a time.** Zig and Rust are done. Python is next, then C.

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

## Rust: done

What rust-guardrails had (in `legacy/rust` until phase 9):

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
9. **Done.** Retired `legacy/rust`: nothing in guardian built from it or read it, and its findings live on in the fixtures. Its history stays in git (merge `2f455b3`). The rust-guardrails checkout and GitHub repository went in phase 1.

### Open questions, to settle as we reach them

- **Mutation speed.** If Rust mutation testing is still far slower than Zig's after per-worker target directories, the fallbacks are fewer mutants (changed lines rather than changed functions) or `cargo test` filtered to the changed module.
- **New dependencies.** `rustc-demangle` for the call graph. Anything else needs agreeing first.

## Python: next

There is no legacy tool to port, so the checks are written from the rules, and fixtures record what each must find. The shape follows Rust: a fast per-file pass for the hooks, and the slow tools in `check`.

### How the rules map

Python is dynamic and garbage-collected, so some rules change meaning and a few become review only. `rules/python.md` says how each applies.

- **Kept as they are:** R1, R2, R4, R5, R11, R12, R13, R14, R15, R17, R18, R20, and the suggestions that read syntax (S1–S4, S9, S10, S13, S16, S17).
- **R1:** recursion within a file from the syntax tree, and across modules from a call graph built from the source (below). Recursive data needs no rule: Python's own structures don't recurse on drop.
- **R2:** `while True`, `itertools.count`, `cycle` and `repeat` without a bound, and queues made without a `maxsize` (`queue.Queue()`, `asyncio.Queue()`, `collections.deque()` with no `maxlen`).
- **R3 becomes "bounded memory":** Python allocates on almost every line, so the rule can't be per-call. Collections are made with their bound in setup, and nothing grows past it. A `tests/test_no_alloc.py` from `guardian init python` uses `tracemalloc` to fail when a hot path's memory grows after setup, as `no_alloc.rs` does for Rust.
- **R5 and `-O`:** `python -O` strips `assert`, so the rule says never run with `-O` or `PYTHONOPTIMIZE`, and `check` runs the tests with assertions on. Assertion density counts `assert` statements, as in the other languages.
- **R6:** module-level mutable state (a list, dict or set at module level, or a name rebound after import), and the `global` and `nonlocal` statements.
- **R7:** a bare `except:`, an `except` whose body is only `pass` or `...`, `except Exception` or `BaseException` that doesn't re-raise, and results discarded from functions that return errors. Public functions raise specific exception classes.
- **R8 is metaprogramming:** `eval`, `exec`, `compile`, `__import__`, `importlib.import_module` with a computed name, metaclasses, `globals()` and `locals()` written to, `setattr` and `getattr` with a computed name, and monkeypatching a module or class from outside it.
- **R9 becomes "dispatch the reader can follow":** no callables stored in containers for dispatch by key (a dict of functions), and no `typing.Any`. A `match` over an enum replaces the table. Passing a function to `map`, `sorted` or a callback parameter is fine, as closures are in Rust.
- **R10:** the tests pass under `python -X dev -W error` (warnings fail, as Rust's do), and Ruff, `ruff format --check` and mypy `--strict` are clean.
- **R16 becomes "fully typed":** every function annotated, mypy `--strict`, no `Any`, and conversions from outside data checked (`int(text)` inside a `try`, or a parser that returns an error).
- **R19, R21–R25:** review, or not applicable; the registry says which.
- **Suggestions:** S5 (`/` where both sides are `int`, when the type is visible), S7 (two adjacent parameters of the same type), S8 doesn't apply, S11 (an unannotated or `Any` parameter), S14 doesn't apply, S18 (an `except` path after a change to `self`), S23 (indexing that can raise `IndexError`, as advice from Ruff where it has a rule).

### Approach

- **Parse with tree-sitter-python.** It is the official grammar, it keeps comments as nodes (so exceptions and R20 need no separate lexer), and it recovers from errors, so a half-typed file still gets checked in the edit hook. The Zig checks already run on tree-sitter, so the plumbing exists.
- **Exceptions:** `# <ID> exception: <reason>` comments, on the line or above it, and file-wide ones in the comments at the top of the module. For Ruff, `# noqa: <code>` must carry `<ID> exception:` in the same comment, as `#[expect]` must for Clippy. The same goes for mypy's `# type: ignore[<code>]`. A bare `# noqa` or `# type: ignore` is R10.
- **Ruff is Python's Clippy.** `check` runs `ruff check --output-format=json` with guardian's rule selection passed as flags, so a project needs no Ruff config. A registry table maps each Ruff code to its rule ID, as the Clippy table does; an unmapped code counts as R10. Ruff takes milliseconds, so the edit hook could run it too: measure it in phase 3 and decide.
- **mypy `--strict`** runs in `check` only: it takes seconds. pyright or ty can come later if mypy is too slow; mypy is the one most projects already have.
- **Finding the tools:** a project's own environment first, `uv run` when there is a `uv.lock`, then `.venv/bin/`, then `PATH`. guardian never installs anything into the project.
- **Finding the build root:** the nearest `pyproject.toml`, else `setup.py` or `setup.cfg`. Detection skips `.venv`, `venv`, `__pycache__`, `site-packages`, `build`, `dist`, `.tox` and `.mypy_cache`.
- **Call graph from the source, not IR.** CPython has no LLVM IR. guardian resolves calls across the project's modules from the syntax trees: plain names, `module.name` after an import, `from module import name`, and `self.method` within a class. That feeds the existing Tarjan analysis for R1. It can't see calls through values (a function passed in), which review covers. There are no stack arrays, so R3 and S14 don't come from it.
- **Mutation testing is cheap here:** no build step, so each mutant costs one test run. The mutants are Zig's and Rust's (`and`/`or`, comparisons, `+`/`-`, `0`/`1`), plus `True`/`False`, and whole-body replacement for `bool` and `None` functions. Worker copies hold the sources only.
- **Fuzzing:** `fuzz_*` and `test_fuzz_*` tests driven by `FUZZ_RUNS`, as in Rust, needing no dependency. Hypothesis tests run as ordinary tests; a Hypothesis profile with more examples can come later.
- **No parity target, so other checks of correctness:**
    - Every check gets fixtures that must find exactly what their `.expected` file lists, and fixtures that must find nothing.
    - All of CPython's `Lib/` must parse without a crash, inside the speed budget.
    - A seeded fuzz test and a cargo-fuzz target run every check on random edits, as for Zig and Rust.

### Phases

1. **Done.** Rules and plumbing.
    - `rules/python.md` says what Python adds, and replaces the core text of R3, R9, R10, R16, R19, R22 and R24, whose meaning changes in Python. The generator gained a `<!-- replace -->` marker for that, and `{{comment}}` and `{{file_comment}}` placeholders, so the core's exception examples are written in each language's comments. The Zig and Rust documents come out byte for byte as before.
    - The registry has a `python` column on the 39 entries that apply, and Python's language block (`#` comments, setup prefixes, commands). `docs/AGENTS.python.md` is 4,812 words; tests check that it renders, has no C-style comments, and stays current.
    - Plumbing: `Language::Python`; `.py` detection, skipping `.venv`, `venv`, `__pycache__`, `site-packages`, `.tox` and the tool caches (`build` and `dist` are too common as source folder names to skip everywhere); `pyproject.toml`, `setup.py` and `setup.cfg` as build files. Every capability is off, and `check` says which steps it skipped. Phase 1 gave a Python file only the shared line-length check.
    - **Fixed on the way:** git's pathspecs listed only `*.zig`, so for Rust the check's fingerprint and `--changed` couldn't see `.rs` files: the Stop hook missed Rust edits. They now cover every language, and a test keeps them in step with `detect`.
2. **Done.** Per-file checks on tree-sitter-python (`src/languages/python/`), from one parse that gives both the comments and the findings.
    - Rules: R1 (recursion within the file: module functions by name, methods through `self`), R2 (`while True`, endless `itertools`, queues and deques without a bound), R4, R5 (density, and assertions that can't fail), R6 (mutable module state, `global`, `nonlocal`), R7 (bare and empty `except`), R8 (`eval` and friends, computed attribute and module names, `globals()` writes, metaclasses, `__getattr__`, patching another module), R9 (`Any`, dicts of functions), R11, R12, R15 (positional bools), R16 (missing annotations), R20.
    - Suggestions: S1–S4, S6, S7, S9–S11, S16–S18. S11's Python meaning changed to a parameter typed `object`: R16 already covers a missing annotation and R9 covers `Any`.
    - Test code (under `tests/`, `test_*.py`, `*_test.py`, `conftest.py`, and `test_*` functions and `Test*` classes anywhere) is exempt from R6, R8's patching, R9, R16 and the density count.
    - Exceptions are `#` comments: on the line, in the block above (read through decorators), or file-wide before the first statement (around the module docstring). A finding inside a function or class the parser couldn't read is dropped: tree-sitter recovers by inventing tokens, so the whole definition around an error is unread.
    - 21 hand-marked fixtures. CPython 3.15's `Lib/` (694 files) lints in 0.52 s with no crashes; the findings sampled were right. 20,000 seeded fuzz inputs and 300,000 `cargo fuzz run python_lint` inputs pass.
    - `examples/python_tree.rs` prints tree-sitter-python's tree for a file, for writing new checks.
3. **Done.** Check-time tools (`src/languages/python/tools.rs`).
    - **Environment:** `.venv` or `venv`. A project with a `uv.lock` and no environment gets one from `uv sync --frozen`. Otherwise guardian uses the `python3` on `PATH`. A tool the environment lacks comes from `PATH`, then `uv tool run`, and mypy from outside is pointed at the project's interpreter with `--python-executable`. A tool guardian can't find fails the check.
    - **Tests:** pytest, or `unittest discover` when the environment has no pytest, under `python -X dev -W error`, with `PYTHONOPTIMIZE` cleared. "No tests found" (exit 5) passes, as `cargo test` with none does.
    - **Ruff:** the selection, ignores, advice and code-to-ID map are in the registry. A code prefix maps too, and the longest prefix wins. Without a Ruff configuration of its own, the project gets guardian's settings under `--isolated`. That keeps a user's `~/.config/ruff` out, which matters: this machine's asks for tabs. `ruff format --check` runs the same way. Ruff's caches go to `.guardian/`.
    - **mypy:** `--strict`, plus `--warn-unreachable` and three extra error codes, on top of the project's own `[tool.mypy]`. Error codes map to IDs in the registry, with R16 as the default. Without a `files` setting, mypy checks the project's top-level Python files and folders, so environments stay out.
    - **Lint:** a `# noqa` or `# type: ignore` that names no code, or has no `<ID> exception:` on its line, is R10. It is read as Ruff reads it: a `#` directly followed by the directive, so a comment that only mentions noqa doesn't count.
    - Clippy's findings grouping moved to `report::group`, and Clippy's step shares the step code with Ruff and mypy.
    - Tried on a uv project (passes clean; with errors, each tool catches its own: a warning failing a test, E722, a bare `type: ignore`) and on a bare project with nothing installed (system Python, unittest, mypy through `uv tool run`).
4. **Call graph** from the source: cross-module recursion (R1) and the deepest call chain.
5. **Mutation testing and fuzzing,** measured against mutmut on a sample project.
6. **Integration:** `guardian init python` writes `pyproject.toml` (Ruff, mypy and pytest settings, generated from the registry as Rust's lints are), a `src/<package>/` layout with `__main__.py`, `tests/test_no_alloc.py`, AGENTS.md, CLAUDE.md, `.gitignore` and the pre-commit hook (`ruff format --check`, `guardian lint --changed`). Fish gets `init --python`.

## C: later

After Python. The same shape: per-file checks on a parser (tree-sitter-c or clang), compiler warnings and sanitizers mapped onto IDs as Clippy's will be, the IR call graph from clang, and `/Volumes/Code/c-guardrails` retired at the end.
