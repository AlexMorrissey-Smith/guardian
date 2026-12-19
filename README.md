# guardian

Power of Ten rules for Zig, with one analyser that runs on any source tree. Nothing is copied into the project it checks: point `guardian` at the code and it reports which rules are broken, with a one-line fix for each.

The rules are Gerard Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf), plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to Zig.

**Status:** done for Zig: the rules, the per-file checks, the call graph, mutation testing, fuzzing, `guardian init zig`, the hooks and `guardian report`. It matches the old zig-guardrails it replaces. guardian once covered Rust, Python, TypeScript and Swift too; that support was removed to keep it small, and is in the git history.

## Layout

| Path                       | What it is                                                                  |
| -------------------------- | --------------------------------------------------------------------------- |
| `rules/registry.toml`      | Every rule and suggestion: ID, title, fix hint, how Zig checks it, limits   |
| `rules/core.md`            | The rules, independent of language                                          |
| `rules/zig.md`             | What Zig adds: examples, Zig specifics, tools, version notes                |
| `docs/AGENTS.zig.md`       | The generated AGENTS.md; a test fails if it is stale                        |
| `docs/power-of-ten-zig.md` | An explainer: how each of the ten rules maps to Zig                         |
| `src/`                     | guardian itself, in Rust                                                    |
| `templates/zig/`           | What `guardian init zig` writes                                             |
| `tests/fixtures/zig/`      | Sources with the findings each must give; keep them byte-exact, unformatted |

## Use

```bash
cargo install --path .
```

| Command                                                     | What it does                                                                                                                                                                                                                                                                                                                                                                                      |
| ----------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `guardian init zig [dir] [--no-check] [--no-git]`           | A new Zig project, or guardian added to one: AGENTS.md, build.zig, a starter program, CLAUDE.md and the pre-commit hook. Existing files are kept                                                                                                                                                                                                                                                  |
| `guardian hooks [--install]`                                | Shows the Claude Code hooks for your user settings; `--install` adds them, keeping everything else                                                                                                                                                                                                                                                                                                |
| `guardian lint [--advice] [--changed[=ref]] [path...]`      | The rules, per file. `--advice` adds suggestions; `--changed` keeps only lines changed since `ref` (default `HEAD`), with no baseline                                                                                                                                                                                                                                                             |
| `guardian baseline [path...]`                               | Records today's rule violations in `guardian-baseline.txt`                                                                                                                                                                                                                                                                                                                                        |
| `guardian check [--base=ref]`                               | Before calling work done: tests in Debug and ReleaseSafe, every rule on lines changed since the last passing check, the call graph, mutation testing of changed functions, and fuzzing. Writes `.guardian/check-report.txt` and keeps each step's output in `.guardian/steps/`                                                                                                                    |
| `guardian report [--refresh] [--json]`                      | Everything guardian found, ranked as a plan of work: findings grouped by cause and ordered by what they break and what fixing them takes, plus hotspots, surviving mutants by function, weak and stale exceptions, baseline progress, and what changed since the last report. Writes `.guardian/report.md` and a snapshot in `.guardian/history/`. It never fails; `--refresh` runs `check` first |
| `guardian callgraph`                                        | Recursion across files, stack arrays and the deepest call chain, from the compiler's LLVM IR                                                                                                                                                                                                                                                                                                      |
| `guardian mutate [--changed[=ref]] [--workers n] [file...]` | Mutation testing: most mutants compiled into one build and picked at run time, the rest in parallel copies; `--changed` keeps only functions changed since `ref`. Survivors listed in `accepted-mutants.txt` with a reason aren't reported                                                                                                                                                        |
| `guardian fuzz [--runs n]`                                  | Runs the fuzz tests for `n` inputs each                                                                                                                                                                                                                                                                                                                                                           |
| `guardian hook`                                             | Claude Code's `PostToolUse` and `Stop` hook                                                                                                                                                                                                                                                                                                                                                       |
| `guardian agents zig`                                       | Prints the Zig AGENTS.md                                                                                                                                                                                                                                                                                                                                                                          |

### Checks that read more than one file

- **Files the build doesn't reach (R10).** Zig compiles only what is imported, and says nothing about tests in a file that isn't. guardian follows imports from each `.zig` path in `build.zig` and the files it imports. It says nothing about a folder without a `build.zig`, or whose build looks for files itself or joins paths with `++`, and it can't tell an import that nothing uses. A file that something else builds, such as a script, has `//! R10 exception: <what builds it>`.
- **Approved exceptions.** In a project with a `docs/exceptions.md`, every exception comment for a rule must be in that list, by the file's path or its folder's. Suggestions need no row:

    ```text
    | R9 | `src/state/erased.zig` | Casts stored entities back to their type |
    ```

    `guardian.toml` can name another file:

    ```toml
    [exceptions]
    approved = "docs/approved.md"
    ```

The edit hook checks the list, but not which files are reached. `--changed` reports an unreached file only when the file is new, so run `guardian lint` to find one that lost its last import.

### Mutation testing

- **One build.** Each function with mutants becomes one copy of itself per mutant, and `GUARDIAN_MUTANT` picks the copy at run time, so the project compiles once. A mutant that can't go in that build (outside a function, in one that returns a type), or that the build's tests don't notice, runs again by itself, so every survivor is seen in the plain code.
- **Kinds.** Comparisons, `and`/`or`, `+ - * /`, `+=`/`-=`, `@max`/`@min`, `true`/`false`, `0`/`1`, a `!` taken out of a condition, and statements taken out: assignments, calls and early `if (...) return`.
- **The test command.** `zig test src/root.zig` when its imports reach the files being mutated, else `zig build test`. A project whose test step also lints or checks formatting names one that only runs the tests in `guardian.toml`:

    ```toml
    [mutate]
    test = ["zig", "build", "unit"]
    ```

- **Disk space.** Each worker's copy starts as a clone of `.guardian/cache`, a build cache that holds only what the project's tests need, so a copy is as big as one build of the tests and not the project's whole `.zig-cache`. The first run builds it, which takes longer; later ones keep it until it passes 1 GiB. The copies go when the run ends, or, if it was killed, at the next run or `Stop` hook.
- **Accepted mutants.** A change no test can see goes in `accepted-mutants.txt` at the project root, under a `#` line giving the reason. The entry is the line the report prints: file, function, and the line before and after, so it survives edits elsewhere. An entry whose mutant is now caught is reported, to be taken out.

Findings read `path:line:column: ID message`, followed by one line per ID with its title and what to do instead.

`check` and `fuzz` run every step to the end, so one failure hides no other. A step that prints nothing for 15 minutes is stopped as hung, with everything it started; `GUARDIAN_IDLE_MINUTES` changes the limit.

### Starting a project

```bash
guardian init zig my-app
```

This runs `zig init --minimal`, then adds AGENTS.md, a drop-in `build.zig`, a starter `src/main.zig`, CLAUDE.md, a `.gitignore` and a git pre-commit hook. The hook runs `zig fmt --check` and `guardian lint --changed` on every commit.

### Opting a project in

`guardian lint` and `guardian check` work in any directory. The hooks act only in projects that opt in, so they can be installed once for every session. A project opts in with either of these at its root:

- a `guardian.toml`, or
- an AGENTS.md from `guardian agents zig > AGENTS.md`.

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

`guardian agents zig` prints the AGENTS.md: `core.md` merged with `zig.md`, with titles, limits, commands and tables filled from the registry. To change a rule, edit `rules/`, then regenerate:

```bash
cargo run -q -- agents zig > docs/AGENTS.zig.md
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

| Target     | What it feeds arbitrary text to                                                     |
| ---------- | ----------------------------------------------------------------------------------- |
| `zig_lint` | The whole Zig lint and mutant selection; findings and mutants must stay in the file |
| `git_diff` | The `git diff -U0` parser; changed ranges must be 1-based and in order              |
| `llvm_ir`  | The LLVM IR parser and the call-graph analysis                                      |
| `baseline` | The `guardian-baseline.txt` parser                                                  |

`seeds/` holds real starting inputs, and is committed. `corpus/` grows as the fuzzer runs, and isn't.

## Rule IDs

An ID means one thing and is never reused. Rules are R1–R26 and suggestions S1–S27. Zig has no R21 (undefined behavior), R23 (headers) or R26 (SwiftUI views), and no S19–S25: those IDs belonged to languages guardian no longer checks, and stay retired.
