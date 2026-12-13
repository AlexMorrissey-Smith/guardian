# Plan

## Decisions

- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents` or `guardian init`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit, and each language's linter settings (Clippy, Ruff, mypy). The generated AGENTS.md, the analyser and `guardian init` all read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **One language at a time.** Zig and Rust are done. Python is under way, then C.
- **New dependencies are agreed first.**

## Speed budgets

Feedback has to be fast enough that nobody waits for it. Each check runs at the point where it's cheap enough. These hold for every language.

| When                             | What                                                      | Budget          |
| -------------------------------- | --------------------------------------------------------- | --------------- |
| Each edit (hook, editor on save) | One file: parse, every per-file rule                      | < 50 ms         |
| Each shell command or commit     | Changed files, in parallel                                | < 500 ms        |
| On demand: `guardian callgraph`  | Recursion across files and stack arrays                   | seconds         |
| `guardian check`, before done    | Tests, compiler lints, call graph, mutation testing, fuzz | seconds–minutes |

- Each finding gives `file:line:col`, ID, title and the registry's hint. The hook puts rule findings first and caps the count.
- Anything slower than a parse (a compiler, Clippy, mypy, a test run) stays out of the edit hook and goes in `check`.

## Done

The details are in the git history.

- **Zig:** per-file checks on tree-sitter-zig, matching the legacy zig-guardrails on all 28 fixtures and all 32,824 findings in Zig 0.17's std. Also: the LLVM IR call graph (R1, R3/S14, deepest chain), mutation testing and fuzzing, `guardian init zig`, and the hooks. The legacy tool is retired.
- **Rust:** per-file checks on `syn` (all 108 fixtures and 59,523 findings on 60 crates match legacy rust-guardrails), and Clippy in `check` with its settings from the registry. Also: the IR call graph through `cargo rustc --emit=llvm-ir`, guardian's own mutation engine with copy-on-write warm builds, `fuzz_*` tests and cargo-fuzz targets, and `guardian init rust`. The legacy tool is retired.
- **Python, phases 1–4:**
    - **Rules:** `rules/python.md`, and the registry's `python` column.
    - **Per-file checks** on tree-sitter-python, with 22 fixtures. CPython's `Lib/` lints in 0.5 s.
    - **In `check`:** the tests under `-X dev -W error`, Ruff and `ruff format` (with `--isolated` when the project has no Ruff config), and mypy `--strict`. They run from the project's `.venv`, made by `uv sync` for a uv project.
    - **Call graph** from the source, across modules: CPython's `Lib/` in 1.2 s.

## Now: Python phase 5, mutation testing and fuzzing

- **Mutants from tree-sitter-python**, in the changed functions only, as for the other languages:
    - the operator flips: `and`/`or`, comparisons, `+`/`-`;
    - the constant swaps: `0`/`1` and `True`/`False`;
    - whole-body replacement, as for Rust: a `-> bool` body becomes `return True` and `return False`, and a `-> None` body becomes `pass`, which finds functions no test calls.
    - Not mutated: test code, `assert` statements, `__repr__`/`__str__`, and `if __name__ == "__main__":`.
- **Cheap per mutant:** there is no build, so each mutant costs one test run, in a worker copy that holds the sources. The test command is the one `check` runs. A mutant that doesn't parse is a compile error, not a kill.
- **Fuzzing:** `fuzz_*` and `test_fuzz_*` tests, run with `FUZZ_RUNS` through the same test runner. Hypothesis tests run as ordinary tests.
- **Measure against mutmut** on a sample project: mutants found, survivors, time.

## Next

- **Python phase 6, integration:**
    - `guardian init python` writes `pyproject.toml`, with its Ruff, mypy and pytest settings generated from the registry, as Rust's lints are.
    - It also writes a `src/<package>/` layout with `__main__.py`, `tests/test_no_alloc.py` (`tracemalloc`), AGENTS.md, CLAUDE.md and `.gitignore`.
    - The pre-commit hook runs `ruff format --check` and `guardian lint --changed`.
    - Fish gets `init --python`.
- **C:** per-file checks on a parser (tree-sitter-c or clang), compiler warnings and sanitizers mapped onto IDs as Clippy's are, and the IR call graph from clang. `/Volumes/Code/c-guardrails` is retired at the end.

## Known gaps and possible follow-ups

- **tree-sitter-zig 1.1.2** can't parse Zig 0.17's new `asm` clobber syntax, `async` as a name, or `error{…}` as a field type (73 of std's 600 files). guardian drops findings in unparsed regions. The grammar needs fixing, upstream or vendored.
- **Rust findings have column 1:** the ported checks report lines only. Columns could come from `syn` spans.
- **Python's call graph** can't see calls through variables, callbacks or dynamic dispatch. `rules/python.md` leaves those to review.
- **Python's S5** (`/` on two `int`s) needs types, so it isn't checked: mypy can't flag it, and syntax can't see the types.
- **Ruff in the edit hook:** Ruff takes milliseconds, so it could run per edit. It's not done yet.
- **mypy's speed:** if it is too slow, pyright or ty could replace it.
