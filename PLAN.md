# Plan

## Decisions

- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents`), and a `guardian-baseline.txt` if it adopted the rules late. Claude Code hooks go in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every project, wherever the session started.
- **Written in Rust.** It parses Zig with tree-sitter (`tree-sitter-zig`), and Rust and C later the same way. It parallelises across files with threads. The Zig checks in `legacy/zig/tools/` get rewritten, not moved; their tests become language-neutral fixtures, so we know when the rewrite matches.
- **Zig first.** Rust and C come once Zig's analyser is in daily use.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit. The generated AGENTS.md and the analyser both read it.
- **guardian runs the project's own tests.** It doesn't own them: `guardian check` runs `zig build test` in Debug and with `-Doptimize=ReleaseSafe`.

## Speed budgets

Feedback has to be fast enough that nobody waits for it. Each check runs at the point where it's cheap enough.

| When                             | What                                                       | Budget          |
| -------------------------------- | ---------------------------------------------------------- | --------------- |
| Each edit (hook, editor on save) | One file: parse, every per-file rule                       | < 50 ms         |
| Each shell command or commit     | Changed files, in parallel, with unchanged results cached  | < 500 ms        |
| On demand: `guardian callgraph`  | Recursion across files and stack arrays, from LLVM IR      | about 1 s       |
| `guardian check`, before done    | Tests in both modes, IR call graph, mutation testing, fuzz | seconds–minutes |

- Results are cached in `.guardian/` by content hash.
- Mutation testing touches only changed functions, runs mutants in parallel, and filters tests where it can.
- Each finding gives `file:line:col`, ID, title and the registry's hint. The hook puts rule findings first and caps the count.
- `guardian bench` times each step on a fixed sample, and its test fails when a budget is broken.

## Phases

1. **Done.** Repository with zig-guardrails' history; the old template moved to `legacy/zig`; the duplicate `zig-power-of-ten.md` removed.
2. **Done.** Registry, rules rewritten (the Zig AGENTS.md is about 30% shorter, with R22, R24 and R25 added), unified suggestion IDs, and the `guardian agents` generator.
3. **Done.** The core:
    - `guardian lint`, `baseline`, `check` and `hook`.
    - Findings, exception comments, the baseline, `--changed` from `git diff`, and the Claude Code edit, Bash and Stop hooks.
    - The check report and its fingerprint, and files linted in parallel.
    - The only checks so far are text checks for R11 and R20, which run on every language.
    - Measured on a release build: the edit hook takes 2–5 ms on a 2,100-line file, the Bash hook 17–23 ms, and all 563 files of Zig's standard library lint in 20 ms. A results cache isn't needed yet; revisit once the parser-based checks land.
4. **Done.** The Zig checks.
    - Every check in the legacy `tidy.zig` and `errors.zig` now runs in Rust on a tree-sitter-zig parse: R1–R9, R11, R12, R20, S1–S13 and S16–S18.
    - The legacy tests are fixtures in `tests/fixtures/zig`, each with the legacy tool's own findings recorded by line. All 28 match exactly.
    - On all of Zig 0.17's standard library, guardian and the legacy tool agree on every one of 32,824 findings wherever tree-sitter parses the code.
    - **Grammar gaps:** tree-sitter-zig 1.1.2 doesn't yet parse three things from 0.17: inline `asm` with the new clobber syntax, `async` used as an ordinary name, and `error{…}` as a field's type. 73 of std's 600 files hit one. guardian drops findings inside an unparsed region, and skips the function checks for any function containing one, rather than guess. To do: fix these in the grammar (upstream, or a vendored copy).
    - Measured on a release build:
        - the edit hook takes about 10 ms on a 2,100-line file
        - the Bash hook takes about 27 ms
        - a 13,700-line file takes about 51 ms, of which 28 ms is tree-sitter's parse
        - all 563 files of std take about 270 ms
5. **Done.** The whole-program checks, from LLVM IR.
    - `guardian callgraph`, and a step in `guardian check`, report three things: R1 recursion across files and through callbacks, R3 and S14 stack arrays, and the deepest call chain with its estimated stack use.
    - The IR comes from `zig test src/root.zig -femit-llvm-ir -fno-emit-bin`, so the project's build needs no changes. A project whose root imports modules only `build.zig` provides can't be compiled that way; `check` then reports the call graph as skipped, not passed. A `guardian.toml` setting for those projects is a possible follow-up.
    - The IR analysis is language-neutral; only producing the IR is per language, so Rust and C can reuse it.
    - It matches the legacy `callgraph` exactly on the legacy example project (deepest chain included) and on a project with cross-file recursion and large stack arrays.
    - It takes about 1 s on the legacy example: about 0.65 s for Zig to compile, and the rest to read 24 MB of IR.
    - The planned source-level recursion index is dropped. The IR graph is already about 1 s, and source alone can't resolve method calls without types.
6. **Done.** Mutation testing and fuzzing.
    - `guardian mutate` and `guardian fuzz`, and both as steps in `guardian check`. Survivors are listed but don't fail the check, as before; tests failing before any change do.
    - The mutant rules are the legacy tool's, on tree-sitter tokens.
    - On the legacy example's `src/root.zig` the results are identical: 23 mutants, 20 caught, the same survivor, and 2 that don't compile.
    - **Speed-ups**, all measured on the legacy example on a 12-core machine:
        - Mutants run in parallel, in one project copy per worker. Two-thirds of the cores, at most 8, is the default.
        - `zig test src/root.zig` is used before `zig build test`, which skips the build runner.
        - In `check`, only functions that changed are mutated.
        - A hung run is cut off at 20 times the baseline test time (at least 60 s), not after 10 minutes, and its whole process group is killed.
    - **Results:** the whole file took 41 s under legacy, 30 s on one guardian worker, and 5.3 s on eight. A full `guardian check` after editing one function took 3.8 s with warm caches.
    - `check` passes `-Doptimize=ReleaseSafe` only to builds that offer that option; a build that picks its own modes is recorded as doing so.
      6a. **Done.** Fuzzing guardian itself. A cargo-fuzz harness in `fuzz/` has four targets: the Zig lint, the git diff parser, the LLVM IR analysis and the baseline parser. Seeded random-input tests also run in `cargo test`. Within seconds the fuzzer found a crash in the diff parser: a hunk whose new side started at line 0, with an overflow next to it. Both are fixed, and the crash input is a regression test. guardian is now a library plus a thin binary, so the fuzz targets can call it.
7. **Done.** Integration.
    - `guardian init zig` writes a project from templates compiled into guardian. It runs `zig init --minimal`, then adds AGENTS.md, a drop-in `build.zig` (tests in Debug and ReleaseSafe, `unit`, `run`, `fmt`, and `--release` meaning ReleaseSafe), a starter `src/main.zig` with no library until one is needed, CLAUDE.md, a `.gitignore` and `.githooks/pre-commit`. It never overwrites a file.
    - The pre-commit hook runs `zig fmt --check` and `guardian lint --changed=HEAD`. Tested: it passes a clean commit and blocks one that adds a TODO.
    - `guardian hooks` shows the user-level Claude Code hook entries, and `--install` merges them into `~/.claude/settings.json`, keeping every other setting in order and backing the file up first.
    - The fish `init --zig` now calls `guardian init zig`. The old handler is saved as `__init_lang_zig.fish.before-guardian`.
8. **Done.** Retired the legacy Zig tools. `legacy/zig` is removed (it remains in the git history), and the `/Volumes/Code/zig-guardrails` checkout is in the Trash. Every commit of both its branches is in guardian's history; its GitHub repository has only `main`.

Later: Rust (`rust` column of the registry, Clippy output mapped onto IDs), then C (compiler warnings and sanitizers mapped the same way). `/Volumes/Code/rust-guardrails` and `c-guardrails` stay as they are until then.
