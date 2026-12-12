# zig-guardrails

Agent instructions and checking tools that apply NASA's Power of Ten rules, plus parts of TigerStyle, to Zig 0.17 projects.

- **Rules (R1–R20)** are requirements. A violation fails the build.
- **Suggestions (S1–S18)** are advice: near-misses, and patterns that often lead to a violation.

| File                    | What it is                                                                              |
| ----------------------- | --------------------------------------------------------------------------------------- |
| `AGENTS.md`             | The rules, suggestions, workflow and checklist that coding agents follow                |
| `CLAUDE.md`             | One line, `@AGENTS.md`, so Claude Code loads the same instructions                      |
| `.claude/settings.json` | Claude Code hooks: `tidy` after each edit and shell command, `check` before stopping    |
| `.githooks/pre-commit`  | A git hook: `zig fmt --check` and `tidy --changed` on every commit                      |
| `tools/errors.zig`      | Error-handling checks (R7, S16–S18) that `tidy` runs on each file                       |
| `tools/tidy.zig`        | Per-file checks for rules and suggestions, plus baseline and hook modes                 |
| `tools/callgraph.zig`   | Whole-program checks from LLVM IR: recursion across files, stack arrays, stack depth    |
| `tools/mutate.zig`      | Mutation testing: finds behavior that no test or assertion checks                       |
| `tools/check.zig`       | `zig build check`: every check before done, with a report; also the Stop hook           |
| `build.zig`             | A drop-in build: needs no edits, and finds the library, executable and tools itself      |
| `justfile`              | Drop-in recipes for every step: `just test`, `just advice`, `just mutate`, ...           |
| `starter/src/`          | The near-empty library and executable that `init --zig` starts a project with            |
| `src/root.zig`          | An example that passes every check, with one test of each kind that AGENTS.md asks for   |

The tools need only `std`, and they follow the rules themselves.

## Start a new project: `init --zig`

`init` is a fish function. It isn't part of this repository: it lives in your fish config, in `~/.config/fish/functions/init.fish`, with the Zig template in `__init_lang_zig.fish` next to it. It uses this checkout as the template, at `/Volumes/Code/zig-guardrails`; on another machine, clone the repository and point at it:

```bash
set -U init_template_zig /path/to/zig-guardrails
```

Then:

```bash
init --zig my-app
```

This creates `my-app/` and runs `zig init --minimal`, which writes only `build.zig.zon`. It then adds a near-empty `src/root.zig` and a `src/main.zig` that does nothing, with no sample code to delete. It adds `AGENTS.md`, `CLAUDE.md`, the Claude hooks, the git hook, `tools/`, the `build.zig`, the `justfile` and a `.gitignore`, and runs `zig build test`. It creates a git repository, turns on the pre-commit hook (`git config core.hooksPath .githooks`), and leaves you in the directory.

**Start the agent from inside the project.** Claude Code loads `.claude/settings.json` from the folder a session starts in. An agent that runs `init --zig` itself, or a session started in a parent folder, gets none of the project's hooks. `init` prints a warning when it runs inside a Claude Code session, and AGENTS.md tells the agent what to run by hand in that case. The git pre-commit hook works either way.

| Option             | Effect                                                                    |
| ------------------ | ------------------------------------------------------------------------- |
| `--zig`            | The language. Each language is a fish function named `__init_lang_<name>` |
| `--lang=zig`       | The same, spelled out                                                     |
| `-f`, `--force`    | Add to a directory that already has files. Existing files are never overwritten |
| `--no-check`       | Skip the `zig build test` run                                             |
| `--no-git`         | Don't create a git repository                                             |

Without a name, `init` works in the current directory.

**Adding a language:** write `__init_lang_rust.fish` with a function `__init_lang_rust`. It runs inside the new project directory, receives `--no-check` when it should skip verification, and returns non-zero on failure. `init --rust` then works, and `init --help` lists it. `init` itself doesn't change.

## Add it to an existing project

1. Copy `AGENTS.md`, `CLAUDE.md`, `.claude/settings.json`, `.githooks/`, `justfile` and `tools/` into the project root. `init --zig --force` does this from inside the project, and it keeps every file that's already there. Turn on the git hook with `just hooks`.
2. If the project's `build.zig` is the one from `zig init`, replace it with this one. It needs a `build.zig.zon` with a `.name`, and `src/root.zig`, `src/main.zig` or both. Otherwise, copy the `addChecks`, `addTools` and `runTool` functions into your `build.zig`.
3. Run `zig build tidy`. On an older codebase, record what's there now so that only new violations fail:

```bash
zig build tidy -- --write-baseline
```

`tidy-baseline.txt` lists the violations each file is allowed to keep. A file fails only when a count rises above it. When counts fall, `tidy` says so; regenerate the baseline to lock them in.

## The build and the justfile

`build.zig` reads the project name from `build.zig.zon`. It then looks for its pieces, and re-runs its configuration when files are added or removed:

- `src/root.zig` becomes a library module named after the project, which other packages can import.
- `src/main.zig` becomes an executable, which can `@import` the library by the project's name. It gets a `run` step. It is named after the project, unless `build.zig.zon` has an `.exe_name` field (`.exe_name = "kv",`). Zig ignores fields it doesn't know there.
- `tools/tidy.zig`, `tools/callgraph.zig`, `tools/mutate.zig` and `tools/check.zig` each become a step when present.

`zig build --release` builds ReleaseSafe.

| `just`                 | `zig build`                          | What it does                                                            |
| ---------------------- | ------------------------------------ | ----------------------------------------------------------------------- |
| `just test`            | `zig build test`                     | Tests in Debug and ReleaseSafe, `zig fmt --check`, `tidy`, `callgraph` |
| `just unit`            | `zig build unit`                     | The project's tests in Debug only, for a fast loop                     |
| `just watch`           | `zig build unit --watch`             | The same, re-run on every save                                         |
| `just run <args>`      | `zig build run -- <args>`            | Builds and runs the executable                                         |
| `just release`         | `zig build --release`                | A ReleaseSafe build                                                    |
| `just fmt`             | `zig build fmt`                      | Formats the sources                                                    |
| `just lint`            | `zig build tidy`                     | The rules only                                                         |
| `just advice`          | `zig build tidy -- --advice`         | The rules, plus suggestions                                            |
| `just changed`         | `zig build tidy -- --changed`        | The rules, on changed lines and new files only                         |
| `just baseline`        | `zig build tidy -- --write-baseline` | Records current violation counts in `tidy-baseline.txt`                |
| `just callgraph`       | `zig build callgraph`                | Recursion, stack arrays and the deepest call chain                     |
| `just mutate <file>`   | `zig build mutate -- <file>`         | Mutation testing in a copy of the project, about 2 seconds per change  |
| `just fuzz <runs>`     | `zig build unit --fuzz=<runs>`       | Runs the fuzz tests for that many inputs                               |
| `just check`           | `zig build check`                    | Everything before handing work back; writes `zig-out/check-report.txt` |
| `just review`          | `zig build tidy -- --advice`         | The suggestions, to act on after `check`                               |
| `just hooks`           | `git config core.hooksPath .githooks`| Turns on the git pre-commit hook in an existing clone                  |

## What each tool checks

**`tidy`, per file:**

- **Rules:**
    - R1: recursion within a file
    - R2: `while (true)`
    - R3: allocator parameters outside init and deinit, and, outside them, global allocators (`std.heap.page_allocator`) and allocators made on the spot (`x.allocator()`)
    - R4: functions over 60 lines
    - R5: assertion density in non-test code, and assertions that can't fail (`assert(true)`, `x == x`, `or true`, `len >= 0`), which are reported and not counted
    - R6: container-level `var`
    - R7: `catch {}`, `catch unreachable` without a proof of at least four words, and `pub fn` with an inferred error set
    - R8: reflection built-ins
    - R9: pointer casts, pointers to pointers and function pointers
    - R11: lines over 100 columns
    - R12: compound assertions
    - R20: `TODO`, `FIXME` and `XXX` comments, as whole words
- **Suggestions:** S1–S13 and S16–S18. See the table in AGENTS.md. `--advice` leaves out files under `tools/` (the template's own code) unless they are named on the command line.
- **Test code** is exempt from R5 and S2, and may print (S13): `test` blocks, `test*` functions, fuzz harnesses, `test*`/`Test*` declarations, and files with tests and no `pub` declarations.
- **Error handling** lives in `tools/errors.zig`, which `tidy` runs on each file:
    - R7: an error switch with `else => {}`, an unproven `else => unreachable`, and `_ = f()` discarding an error from a function in the same file;
    - S16: an `else` prong in an error switch;
    - S17: a declared error the function never returns;
    - S18: a `try` that can fail after an earlier acquisition, with no `errdefer` between.
- **`--changed[=ref]`** keeps only findings on lines changed since `ref` (default `HEAD`), plus untracked files, and ignores the baseline. A finding about a function counts when any of its lines changed; R5's file-wide average counts only for new files.

**`callgraph`, whole program:**

- **Rules:** R1, recursion across files and through callbacks; R3, a stack array of 4 KiB or more.
- **Suggestion:** S14, a stack array of 1 KiB or more.
- It also prints the deepest call chain that starts outside the tests, with an estimate of its stack use in Debug frames.
- Recursion that lies entirely inside the standard library is left out of the estimate.

**`mutate`, tests:** S15. It flips operators and constants in a file one at a time, runs `zig build unit`, and reports each change no test notices.

- It works in a copy of the project under `.zig-cache/mutate/`, so the working tree never changes.
- A change that doesn't compile is reported as "did not compile" and left out of the score.
- A test run over 10 minutes counts as caught: the change made the tests hang.
- It doesn't mutate tests, `test*` helpers, fuzz harnesses, `test*`/`Test*` declarations, `comptime` blocks or `assert(...)` conditions.

**`check`, before done:** runs `zig build test`, `tidy --changed=<base>`, `mutate` on every `src/` file changed since `<base>` with no cap, and the fuzz tests when there are any. `<base>` is the commit of the last passing check, else the first commit. It writes `zig-out/check-report.txt` with the commit, a fingerprint of the working tree, each step's result, each file's mutation score and every survivor.

**The Claude Code hooks:**

- After each `Edit` or `Write`, `tidy` lints the edited `.zig` file and applies the baseline. Rule violations go to the agent as an error (exit status 2); suggestions go as a note (`additionalContext`).
- After each Bash command, `tidy` lints every line changed since `HEAD`, since a command can edit files too. It reports rule violations only, and only when the report differs from the last one.
- On Stop, `check --stop` blocks the agent once when code under `src/` changed since the last passing check, telling it to run `zig build check`. A second stop goes through, so an agent can still stop to ask a question.
- `zig run` compiles each tool on first use, so that run takes a few seconds; later runs use the cache.

**The git hook** `.githooks/pre-commit` runs `zig fmt --check` and `tidy --changed=HEAD` on every commit.

Any finding can be waived with a `// <ID> exception: <why>` comment, on the line, directly above it, or file-wide with `//!`.

## Limits

- `tidy` can't see loops bounded by a variable, or whether an assertion is meaningful beyond the obvious tautologies.
- `callgraph` doesn't follow indirect calls, which R9 forbids anyway. Its stack figure is an estimate: struct-typed locals count as zero bytes, and Debug frames are larger than release ones.
- `mutate`'s timeout kills `zig build`, but a test process it started may keep running until it finishes.
- The Stop hook trusts `zig-out/check-report.txt`; `zig build check` is what writes it.
