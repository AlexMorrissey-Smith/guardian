# guardian

Power of Ten rules for Zig, Rust and C, with one analyser that runs on any source tree. Nothing is copied into the project it checks: point `guardian` at the code and it reports which rules are broken, with a one-line fix for each.

The rules are Gerard Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf), plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to each language.

**Status:** done for Zig, Rust, Python and TypeScript: the rules, the per-file checks, the compiler-side linters (Clippy; Ruff and mypy), the call graph, mutation testing, fuzzing, `guardian init` and the hooks. Zig and Rust match the old zig-guardrails and rust-guardrails they replace. TypeScript is done too, with tsc, oxlint and oxfmt as its compiler-side tools. Swift is under way, with SwiftUI apps in mind (see PLAN.md): its per-file checks, its strict build, `swift format lint` and tests in `guardian check`, its call graph, mutation testing, fuzzing and `guardian init swift` are done; Xcode projects with no package work, with gaps parked in docs/xcode-gaps.md. C comes after.

## Layout

| Path                       | What it is                                                                          |
| -------------------------- | ----------------------------------------------------------------------------------- |
| `rules/registry.toml`      | Every rule and suggestion: ID, title, fix hint, how each language checks it, limits |
| `rules/core.md`            | The rules for every language                                                        |
| `rules/zig.md`             | What Zig adds: examples, Zig specifics, tools, version notes                        |
| `rules/rust.md`            | What Rust adds                                                                      |
| `rules/python.md`          | What Python adds, and the rules whose meaning changes in Python                     |
| `docs/AGENTS.<lang>.md`    | The generated AGENTS.md for each language; a test fails if one is stale             |
| `docs/power-of-ten-zig.md` | An explainer: how each of the ten rules maps to Zig                                 |
| `src/`                     | guardian itself, in Rust                                                            |
| `templates/<lang>/`        | What `guardian init <lang>` writes                                                  |
| `tests/fixtures/<lang>/`   | Sources with the findings each must give; keep them byte-exact, unformatted         |

## Use

```bash
cargo install --path .
```

| Command                                                                              | What it does                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `guardian init <zig\|rust\|python\|typescript\|swift> [dir] [--no-check] [--no-git]` | A new project, or guardian added to one: AGENTS.md, the build files, a starter program, CLAUDE.md and the pre-commit hook. Existing files are kept                                                                                                                                                                                                                                                                                                                                                                                                              |
| `guardian hooks [--install]`                                                         | Shows the Claude Code hooks for your user settings; `--install` adds them, keeping everything else                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `guardian lint [--advice] [--changed[=ref]] [path...]`                               | The rules, per file. `--advice` adds suggestions; `--changed` keeps only lines changed since `ref` (default `HEAD`), with no baseline                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `guardian baseline [path...]`                                                        | Records today's rule violations in `guardian-baseline.txt`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `guardian check [--base=ref]`                                                        | Before calling work done: tests in Debug and ReleaseSafe (Rust: `dev` and `release-safe`, plus rustfmt and Clippy; Python: under `-X dev -W error`, plus `ruff format`, Ruff and mypy), every rule on lines changed since the last passing check, the call graph, mutation testing of changed functions, and fuzzing. Writes `.guardian/check-report.txt`, which names each failed test, and keeps each step's whole output in `.guardian/steps/`                                                                                                               |
| `guardian report [--refresh] [--json]`                                               | Everything guardian found, ranked as a plan of work: the rules over the whole project, fresh, and the last check's steps, with findings grouped by cause, ordered by what they break and what fixing them takes; plus hotspots (findings times recent commits), surviving mutants by function, weak and stale exceptions, baseline progress, and what is new, fixed, better or worse since the last report. Writes `.guardian/report.md` and a snapshot in `.guardian/history/`. It never fails; `--refresh` runs `check` first; `--json` prints it all as JSON |
| `guardian callgraph`                                                                 | Recursion across files, stack arrays and the deepest call chain, from the compiler's LLVM IR (Python: from the source)                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `guardian mutate [--changed[=ref]] [--workers n] [file...]`                          | Mutation testing in parallel copies of the project; `--changed` keeps only functions changed since `ref`                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `guardian fuzz [--runs n]`                                                           | Runs the fuzz tests for `n` inputs each                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `guardian hook`                                                                      | Claude Code's `PostToolUse` and `Stop` hook                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `guardian agents <language>`                                                         | Prints the language's AGENTS.md                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |

Findings read `path:line:column: ID message`, followed by one line per ID with its title and what to do instead.

`check` and `fuzz` run every step to the end, so one failure hides no other: Rust's tests run with `--no-fail-fast`, and a mutant or fuzz run in a Cargo workspace builds and tests only its own package, so a package whose tests already fail holds up no other. A step that prints nothing for 15 minutes is stopped as hung, with everything it started; `GUARDIAN_IDLE_MINUTES` changes the limit.

### Starting a project

```bash
guardian init zig my-app
```

This runs `zig init --minimal`, then adds AGENTS.md, a drop-in `build.zig`, a starter `src/main.zig`, CLAUDE.md, a `.gitignore` and a git pre-commit hook. The hook runs `zig fmt --check` and `guardian lint --changed` on every commit. `init --zig` in fish does the same through guardian.

```bash
guardian init rust my-app
```

This writes a `Cargo.toml` with the `release-safe` profile and the registry's lints (so `cargo clippy` and editors report what `guardian check` does), `clippy.toml`, `rustfmt.toml`, a starter `src/main.rs` and `src/lib.rs`, `tests/no_alloc.rs` (R3 at runtime), AGENTS.md, CLAUDE.md, a `.gitignore` and the pre-commit hook, which runs `cargo fmt --check` and `guardian lint --changed`. In an existing Cargo project it keeps `Cargo.toml` and the crate roots. `init --rust` in fish does the same through guardian.

```bash
guardian init python my-app
```

This writes a `pyproject.toml` (the tools as dev dependencies, and Ruff, mypy and pytest settings generated from the registry, so editors report what `guardian check` does), a `src/my_app/` package with `__main__.py` and `py.typed`, `tests/test_no_alloc.py` (R3 at runtime, with `tracemalloc`), AGENTS.md, CLAUDE.md, a `.gitignore` and the pre-commit hook, which runs `ruff format --check` and `guardian lint --changed`. With uv on `PATH` it makes `.venv` with `uv sync`. In an existing project it keeps `pyproject.toml` and the package. `init --python` in fish does the same through guardian.

```bash
guardian init typescript my-app
```

This writes a `package.json` (typescript, oxlint, oxlint-tsgolint, oxfmt and `@types/node` as dev dependencies, and a `test` script on `node:test`), a `tsconfig.json` with the registry's strict flags, `.oxlintrc.json` and `.oxfmtrc.json` generated from the registry, a starter `src/index.ts` and `src/main.ts`, `tests/no_alloc.test.ts` (R3 at runtime, under `--expose-gc`), AGENTS.md, CLAUDE.md, a `.gitignore` and the pre-commit hook, which runs `oxfmt --check` on the staged sources and `guardian lint --changed`. It installs the dev dependencies with the project's package manager. In an existing project it keeps `package.json` and `src/`. `init --ts` in fish does the same through guardian.

```bash
guardian init swift my-app
```

This writes a `Package.swift` with a core library (`MyAppKit`), a SwiftUI app target (`MyApp`) that depends on it, and a test target; a starter source for each; `Tests/MyAppKitTests/NoAllocTests.swift` (R3 at runtime, with `mstats`); `.swift-format` from the registry, so editors and `swift format` report what `guardian check` does; AGENTS.md, CLAUDE.md, a `.gitignore` and the pre-commit hook, which runs `swift format lint --strict` on the staged files and `guardian lint --changed`. In an existing package it keeps `Package.swift` and its sources. `init --swift` in fish does the same through guardian.

Every template indents with tabs, a tab counting as 4 columns toward R11's 100 (`limits.tab_columns`), and tells its formatter the same: `rustfmt.toml`, Ruff's settings and `.oxfmtrc.json`. Zig's is the exception: `zig fmt` has no settings.

### Opting a project in

`guardian lint` and `guardian check` work in any directory. The hooks act only in projects that opt in, so they can be installed once for every session. A project opts in with either of these at its root:

- a `guardian.toml`, or
- an AGENTS.md from `guardian agents <language> > AGENTS.md`.

### Claude Code hooks

Install once, for every project, with `guardian hooks --install`. It backs your settings up to `settings.json.before-guardian` first, and adds these entries to `~/.claude/settings.json` (`guardian hooks` shows the change without making it):

```json
{
	"hooks": {
		"PostToolUse": [
			{
				"matcher": "Edit|MultiEdit|Write|Bash",
				"hooks": [{ "type": "command", "command": "guardian hook", "timeout": 60 }]
			}
		],
		"Stop": [{ "hooks": [{ "type": "command", "command": "guardian hook", "timeout": 60 }] }]
	}
}
```

- **After an edit,** guardian lints the file. A rule finding blocks the agent until it's fixed; suggestions come back as a note.
- **After a shell command,** it lints lines changed since `HEAD`, and reports only when that report changed.
- **On stop,** it blocks once while source has changed since the last passing `guardian check`.

The hooks find the project from the edited file, so a session started in a parent folder is covered too.

## Changing the rules

`guardian agents <language>` prints that language's AGENTS.md: `core.md` merged with the language's file, with titles, limits, commands and tables filled from the registry. To change a rule, edit `rules/`, then regenerate:

```bash
for language in zig rust python typescript; do cargo run -q -- agents $language > docs/AGENTS.$language.md; done
```

## Testing guardian

```bash
cargo test
```

The unit and end-to-end tests include seeded random-input tests of guardian's parsers. Each failure prints a seed that `GUARDIAN_SEED=<seed>` replays, and `GUARDIAN_FUZZ_RUNS=<n>` runs more inputs.

For deep, coverage-guided fuzzing there is a cargo-fuzz harness in `fuzz/`. It needs nightly Rust and `cargo install cargo-fuzz`:

```bash
cd fuzz
cargo +nightly fuzz run zig_lint corpus/zig_lint seeds/zig_lint -- -max_total_time=300
```

| Target      | What it feeds arbitrary text to                                                     |
| ----------- | ----------------------------------------------------------------------------------- |
| `zig_lint`  | The whole Zig lint and mutant selection; findings and mutants must stay in the file |
| `rust_lint` | The whole Rust lint: the comment lexer, `syn` and the ported checks                 |
| `git_diff`  | The `git diff -U0` parser; changed ranges must be 1-based and in order              |
| `llvm_ir`   | The LLVM IR parser and the call-graph analysis                                      |
| `baseline`  | The `guardian-baseline.txt` parser                                                  |

`seeds/` holds real starting inputs, and is committed. `corpus/` grows as the fuzzer runs, and isn't.

## Rule IDs

An ID means one thing in every language and is never reused. Rules are R1–R25 and suggestions S1–S23. A language that doesn't have an entry leaves it out: Zig has no R21 (undefined behavior) or R23 (headers), which C needs.
