# zig-guardrails

Agent instructions and checking tools that apply NASA's Power of Ten rules, plus parts of TigerStyle, to Zig 0.17 projects.

- **Rules (R1–R20)** are requirements. A violation fails the build.
- **Suggestions (S1–S18)** are advice: near-misses, and patterns that often lead to a violation.

| File                    | What it is                                                                              |
| ----------------------- | --------------------------------------------------------------------------------------- |
| `AGENTS.md`             | The rules, suggestions, workflow and checklist that coding agents follow                |
| `CLAUDE.md`             | One line, `@AGENTS.md`, so Claude Code loads the same instructions                      |
| `.claude/settings.json` | A Claude Code hook that runs `tidy` on each `.zig` file an agent edits                  |
| `tools/errors.zig`      | Error-handling checks (R7, S16–S18) that `tidy` runs on each file                       |
| `tools/tidy.zig`        | Per-file checks for rules and suggestions, plus baseline and hook modes                 |
| `tools/callgraph.zig`   | Whole-program checks from LLVM IR: recursion across files, stack arrays, stack depth    |
| `tools/mutate.zig`      | Mutation testing: finds behavior that no test or assertion checks                       |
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

This creates `my-app/` and runs `zig init --minimal`, which writes only `build.zig.zon`. It then adds a near-empty `src/root.zig` and a `src/main.zig` that does nothing, with no sample code to delete. It adds `AGENTS.md`, `CLAUDE.md`, the Claude hook, `tools/`, the `build.zig`, the `justfile` and a `.gitignore`, runs `zig build test`, creates a git repository, and leaves you in the directory.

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

1. Copy `AGENTS.md`, `CLAUDE.md`, `.claude/settings.json`, `justfile` and `tools/` into the project root. `init --zig --force` does this from inside the project, and it keeps every file that's already there.
2. If the project's `build.zig` is the one from `zig init`, replace it with this one. It needs a `build.zig.zon` with a `.name`, and `src/root.zig`, `src/main.zig` or both. Otherwise, copy the `addChecks`, `addTools` and `runTool` functions into your `build.zig`.
3. Run `zig build tidy`. On an older codebase, record what's there now so that only new violations fail:

```bash
zig build tidy -- --write-baseline
```

`tidy-baseline.txt` lists the violations each file is allowed to keep. A file fails only when a count rises above it. When counts fall, `tidy` says so; regenerate the baseline to lock them in.

## The build and the justfile

`build.zig` reads the project name from `build.zig.zon`. It then looks for its pieces, and re-runs its configuration when files are added or removed:

- `src/root.zig` becomes a library module named after the project, which other packages can import.
- `src/main.zig` becomes an executable, which can `@import` the library by the project's name. It gets a `run` step.
- `tools/tidy.zig`, `tools/callgraph.zig` and `tools/mutate.zig` each become a step when present.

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
| `just mutate <file>`   | `zig build mutate -- <file>`         | Mutation testing, about 2 seconds per change                           |
| `just fuzz <runs>`     | `zig build unit --fuzz=<runs>`       | Runs the fuzz tests for that many inputs                               |
| `just check`           | `test`, then `advice`                | Everything to run before handing work back                             |

## What each tool checks

**`tidy`, per file:**

- **Rules:**
    - R1: recursion within a file
    - R2: `while (true)`
    - R3: allocator parameters outside init and deinit
    - R4: functions over 60 lines
    - R5: assertion density
    - R6: container-level `var`
    - R7: `catch {}`, `catch unreachable` without a comment, and `pub fn` with an inferred error set
    - R8: reflection built-ins
    - R9: pointer casts, pointers to pointers and function pointers
    - R11: lines over 100 columns
    - R12: compound assertions
    - R20: `TODO`, `FIXME` and `XXX` comments
- **Suggestions:** S1–S13 and S16–S18. See the table in AGENTS.md.
- **Error handling** lives in `tools/errors.zig`, which `tidy` runs on each file:
    - R7: an error switch with `else => {}`, an unproven `else => unreachable`, and `_ = f()` discarding an error from a function in the same file;
    - S16: an `else` prong in an error switch;
    - S17: a declared error the function never returns;
    - S18: a `try` that can fail after an earlier acquisition, with no `errdefer` between.
- **`--changed[=ref]`** keeps only findings on lines changed since `ref` (default `HEAD`), plus untracked files, and ignores the baseline. A finding about a function counts when any of its lines changed; R5's file-wide average counts only for new files.

**`callgraph`, whole program:**

- **Rules:** R1, recursion across files and through callbacks; R3, a stack array of 4 KiB or more.
- **Suggestion:** S14, a stack array of 1 KiB or more.
- It also prints the deepest call chain from project code, with an estimate of its stack use in Debug frames.
- Recursion that lies entirely inside the standard library is left out of the estimate.

**`mutate`, tests:** S15. It flips operators and constants in a file one at a time, runs `zig build unit`, and reports each change no test notices. It doesn't mutate tests, `test*` helpers, `comptime` blocks or `assert(...)` conditions.

**The Claude Code hook** runs `tidy` on each edited `.zig` file and applies the baseline.

- Rule violations go to the agent as an error (exit status 2).
- Suggestions go to the agent as a note (`additionalContext`).
- `zig run` compiles `tidy` on the first edit, so that edit takes a few seconds; later runs use the cache.

Any finding can be waived with a `// <ID> exception: <why>` comment, on the line, directly above it, or file-wide with `//!`.

## Limits

- `tidy` can't see loops bounded by a variable, or whether an assertion is meaningful.
- `callgraph` doesn't follow indirect calls, which R9 forbids anyway. Its stack figure is an estimate: struct-typed locals count as zero bytes, and Debug frames are larger than release ones.
- `mutate` changes your source file while it runs. It restores the file after each change, and keeps a `<file>.mutate-original` copy until it finishes.
