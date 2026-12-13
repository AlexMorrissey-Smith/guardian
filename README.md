# guardian

Power of Ten rules for Zig, Rust and C, with one analyser that runs on any source tree. Nothing is copied into the project it checks: point `guardian` at the code and it reports which rules are broken, with a one-line fix for each.

The rules are Gerard Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf), plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to each language.

**Status:** for Zig, the rules, the AGENTS.md generator, the analyser and every per-file check are done. The call graph, mutation testing and fuzzing are done too. Project integration (`guardian init`, hooks, pre-commit) is next. See [PLAN.md](PLAN.md).

## Layout

| Path                       | What it is                                                                          |
| -------------------------- | ----------------------------------------------------------------------------------- |
| `rules/registry.toml`      | Every rule and suggestion: ID, title, fix hint, how each language checks it, limits |
| `rules/core.md`            | The rules for every language                                                        |
| `rules/zig.md`             | What Zig adds: examples, Zig specifics, tools, version notes                        |
| `docs/AGENTS.zig.md`       | The generated AGENTS.md for Zig projects; a test fails if it's stale                |
| `docs/power-of-ten-zig.md` | An explainer: how each of the ten rules maps to Zig                                 |
| `src/`                     | guardian itself, in Rust                                                            |
| `legacy/zig/`              | The old zig-guardrails template, kept as the source for porting its checks          |
| `tests/fixtures/zig/`      | Zig sources with the findings each must give; keep them byte-exact, unformatted     |

## Use

```bash
cargo install --path .
```

| Command                                                     | What it does                                                                                                                                                                                                                |
| ----------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `guardian lint [--advice] [--changed[=ref]] [path...]`      | The rules, per file. `--advice` adds suggestions; `--changed` keeps only lines changed since `ref` (default `HEAD`), with no baseline                                                                                       |
| `guardian baseline [path...]`                               | Records today's rule violations in `guardian-baseline.txt`                                                                                                                                                                  |
| `guardian check [--base=ref]`                               | Before calling work done: tests in Debug and ReleaseSafe, every rule on lines changed since the last passing check, the call graph, mutation testing of changed functions, and fuzzing. Writes `.guardian/check-report.txt` |
| `guardian callgraph`                                        | Recursion across files, stack arrays and the deepest call chain, from the compiler's LLVM IR                                                                                                                                |
| `guardian mutate [--changed[=ref]] [--workers n] [file...]` | Mutation testing in parallel copies of the project; `--changed` keeps only functions changed since `ref`                                                                                                                    |
| `guardian fuzz [--runs n]`                                  | Runs the fuzz tests for `n` inputs each                                                                                                                                                                                     |
| `guardian hook`                                             | Claude Code's `PostToolUse` and `Stop` hook                                                                                                                                                                                 |
| `guardian agents <language>`                                | Prints the language's AGENTS.md                                                                                                                                                                                             |

Findings read `path:line:column: ID message`, followed by one line per ID with its title and what to do instead.

### Opting a project in

`guardian lint` and `guardian check` work in any directory. The hooks act only in projects that opt in, so they can be installed once for every session. A project opts in with either of these at its root:

- a `guardian.toml`, or
- an AGENTS.md from `guardian agents zig > AGENTS.md`.

### Claude Code hooks

Install once, in `~/.claude/settings.json`:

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

An ID means one thing in every language and is never reused. Rules are R1–R25 and suggestions S1–S23. A language that doesn't have an entry leaves it out: Zig has no R21 (undefined behavior) or R23 (headers), which C needs.
