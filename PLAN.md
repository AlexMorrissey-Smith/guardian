# Plan

## Decisions

- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents` or `guardian init`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit, and each language's linter settings (Clippy, Ruff, mypy). The generated AGENTS.md, the analyser and `guardian init` all read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **One language at a time.** Zig, Rust and Python are done. TypeScript is under way, then C.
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
- **Python:** no legacy tool, so the checks are written from the rules, with fixtures. CPython's `Lib/` is the speed and crash test.
    - Per-file checks on tree-sitter-python: CPython's `Lib/` lints in 0.5 s.
    - `check` runs the tests under `-X dev -W error`, `ruff format`, Ruff and mypy `--strict`, from the project's `.venv`. Ruff runs `--isolated` when the project has no Ruff config.
    - A call graph from the source, across modules: CPython's `Lib/` in 1.2 s.
    - Mutation testing from tree-sitter: each worker imports its own copy and writes no bytecode. On a sample project it finds the same real gaps as mutmut.
    - `test_fuzz_*` tests with `FUZZ_RUNS`.
    - `guardian init python`, a uv project whose tool settings come from the registry. A new project passes its own `check` in 1.3 s, and a test keeps it so. Fish has `init --python`.

## Now: TypeScript

TypeScript and JavaScript are one language to guardian: `.ts`, `.tsx`, `.mts`, `.cts`, and `.js`, `.mjs`, `.cjs`, `.jsx`. As with Python, there is no legacy tool, so the checks are written from the rules, and fixtures record what each must find.

### How the rules map

`rules/typescript.md` says how each rule applies.

- **Kept as they are:** R1, R2, R4, R5, R11–R15, R17, R18, R20, and the suggestions that read syntax.
- **R2:** `while (true)`, `for (;;)`, and `setInterval` with no matching `clearInterval`.
- **R3 becomes "bounded memory"**, as in Python: collections are made with their bound in setup. `guardian init` writes a test that fails when a hot path's heap grows (`process.memoryUsage`, after `--expose-gc`).
- **R5:** assertions are `assert` from `node:assert`, or the project's own `assert`/`invariant` function. They count, and a tautology is a finding.
- **R6:** `var`, module-level `let`, and exported mutable objects or arrays.
- **R7:** an empty `catch`, a promise nobody awaits or returns, `.catch(() => {})`, and a non-`Error` thrown.
- **R8:** `eval`, `new Function`, `with`, `Proxy`, `Reflect` writes, prototype changes, and computed `import()`.
- **R9 becomes "dispatch the reader can follow":** no `any`, no `as unknown as`, no non-null `!`, and no object or `Map` of functions dispatched by key. A `switch` over a union, checked exhaustive with `never`, replaces the table.
- **R10:** `tsc --noEmit` with `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes` and `noImplicitOverride`, plus type-aware lint, plus the formatter, plus the tests. All must be clean.
- **R16 becomes "fully typed":** exported functions have explicit parameter and return types. Outside data is checked where it enters (a parser that returns a typed value or throws).

### Approach

- **Parse with tree-sitter-typescript:** its TypeScript grammar for `.ts`, and its TSX grammar for `.tsx` and the JavaScript files. It is the same plumbing as Zig and Python, it keeps comments as nodes, and it recovers from errors, so a half-typed file still gets checked in the edit hook.
- **Exceptions:**
    - `// <ID> exception: <reason>` comments, as in Rust.
    - For ESLint, `// eslint-disable-next-line <rule> -- <ID> exception: <reason>`.
    - For tsc, `// @ts-expect-error <ID> exception: <reason>`.
    - A bare `oxlint-disable` or `eslint-disable`, a `@ts-ignore` or `@ts-nocheck`, or a `@ts-expect-error` with no rule is R10.
- **Type-aware lint is TypeScript's Clippy: oxlint with `--type-aware`** (decided: fast, as Ruff is for Python). Its type-aware rules come from `oxlint-tsgolint`, built on tsgo. That is where R7's floating promises, R9's `no-unsafe-*` and R13's `switch-exhaustiveness-check` come from. ESLint and typescript-eslint aren't used.
    - guardian writes its own config to `.guardian/` and passes it with `--config`, so a project needs no lint setup. `--deny-warnings` makes every finding fail.
    - A registry table maps each rule to its ID.
    - If a rule the plan relies on is missing from oxlint, record the gap here rather than add ESLint.
- **tsc in `check` only:** it takes seconds. The project's own `typescript` comes first, and if that is TypeScript 7 (the native compiler), all the better. guardian's strict flags go on the command line, over the project's `tsconfig.json`.
- **Formatting: oxfmt** in check mode (decided), at 100 columns, for every project.
- **Finding the tools:**
    - The package manager comes from the lockfile: `package-lock.json` is npm, `pnpm-lock.yaml` is pnpm, `bun.lock` is Bun.
    - Tools come from `node_modules/.bin`, else `PATH`, else the package manager's `exec` or `dlx`.
    - The tests are the project's `test` script, through its package manager.
- **Finding the build root:** the nearest `package.json`. A workspace root (a `workspaces` field, or `pnpm-workspace.yaml`) is the build for the packages under it. Detection skips `node_modules`, `dist`, `coverage`, `.next` and `.turbo`.
- **Call graph from the source,** as for Python. ES `import`/`export` are resolved through relative paths, index files and `tsconfig.json` `paths`. Classes resolve through `this.` and `super.`, and `new Class()` through the constructor.
- **Mutation testing:** the same mutants as Python, with `&&`/`||`, `===`/`!==`, `true`/`false` and `void` bodies. Worker copies hold the sources, with `node_modules` cloned copy-on-write as Rust's `target` is. Compare with StrykerJS.
- **Fuzzing:** `fuzz_*` and `test_fuzz_*` tests (or `fuzz` in the name) with `FUZZ_RUNS`, through the test script.
- **Checks of correctness:**
    - Fixtures for every check.
    - A large real codebase must lint without a crash and inside the budget, for example the TypeScript compiler's own `src/`. Getting it needs a download, which I'll ask about when we get there.
    - A seeded fuzz test and a cargo-fuzz target, as for the other languages.

### Phases

1. **Rules and plumbing:** `rules/typescript.md`, the registry's `typescript` column, `Language::TypeScript`, detection, build roots, and `docs/AGENTS.typescript.md`. **Done.**
    - Detection covers `.ts`, `.tsx`, `.mts`, `.cts`, `.js`, `.jsx`, `.mjs` and `.cjs`. It skips `node_modules`, `dist`, `coverage`, framework caches and `*.min.*`.
    - `package.json` marks a build root. An npm, Yarn or Bun `workspaces` field, or `pnpm-workspace.yaml`, makes the workspace the build root for the packages under it.
    - Every whole-project step is off until its phase, and `lint` checks only line length until phase 2.
2. **Per-file checks** on tree-sitter-typescript, with exceptions, fixtures, the corpus run and fuzz targets. **Done.**
    - One checker for both grammars: TypeScript for `.ts`, `.mts` and `.cts`; TSX for `.tsx` and JavaScript. JavaScript skips R16's signature check, since its types live in JSDoc.
    - Exceptions read `//` and block comments and decorators. File-wide exceptions are the comments before the first statement. `@ts-ignore`, `@ts-nocheck`, and an `@ts-expect-error` or `oxlint-disable`/`eslint-disable` without a rule or an exception are R10.
    - R9's dispatch tables are objects of functions stored in a variable, field or assignment. An object passed or returned is callbacks, which the rules allow.
    - 22 hand-marked fixtures (`.ts`, `.tsx`, `.js`), a seeded fuzz test and the `typescript_lint` cargo-fuzz target (300,000 runs clean).
    - The corpus is npm's own source, already on the machine: 1,145 files in 0.24 s with no crash. Sampled findings were real, such as a recursion npm's own comment admits.
3. **Check-time tools:** tsc, oxlint `--type-aware`, `oxfmt --check` and the tests, with tool discovery and the rule-to-ID map. **Done.**
    - Tools come from `node_modules/.bin` in the build root or the workspace above it, then `PATH`. The package manager comes from the lockfile, and a missing tool's message says how to add it with that manager.
    - The tests are the `test` script, run with `--throw-deprecation`. A package with no `test` script fails.
    - oxfmt and oxlint get the files guardian lints, by name: both read ignore patterns relative to their config file, which lives in `.guardian/`.
    - oxlint's config is generated from the registry: categories `correctness` and `suspicious` plus named rules fail; `no-console` is advice. node:test's `test` and `describe` are known-safe promises. The `any` rules are off for JavaScript, where every untyped value is `any`.
    - tsc runs with `--strict`, `--noUncheckedIndexedAccess`, `--exactOptionalPropertyTypes`, `--noImplicitOverride` and `--noFallthroughCasesInSwitch`. TypeScript without a `tsconfig.json` fails; JavaScript, with or without `.d.ts` files, skips tsc.
    - A small sample project checks clean in 0.8 s. On a copy of a real JavaScript client, the type-aware `any` rules first gave 3,428 findings; turning them off for JavaScript left 153, which sampled as real.
4. **Call graph** from the source, across modules. **Done.**
    - A function is a declaration, a method, a class field holding a function, a function bound to a variable, or a named function expression. A callback's calls belong to the function it is written in.
    - Calls resolve through nested functions, the module, `import` (named, default, namespace), `export { … } from`, `export *`, `export default`, CommonJS `require`, `this.`, `super`, `new` and class bases in other modules. `./a.js` finds `a.ts`, and a folder finds its `index`. Class expressions (`module.exports = class Agent {}`) count.
    - On npm's source the graph finds all 170 cycles the per-file check finds, plus 18 it can't: recursion through `new` in constructors, and cycles across files. It takes 0.2 s.
    - The comparison turned up a per-file false positive, now fixed: a function stored as an object property was taken to be called by a bare call of the same name.
5. **Mutation testing and fuzzing,** measured against StrykerJS. **Done.**
    - Mutants come from the syntax tree: comparisons, `&&`/`||`, `+`/`-`, shifts, `0`/`1`, `true`/`false`, strings compared for equality, and the bodies of `: boolean` and `: void` functions. Types, declaration files, test files, assertion arguments, `main` and `toString` aren't mutated.
    - Each worker's copy sits under the build root, so Node finds the project's `node_modules` by walking up: nothing is copied or cloned for dependencies.
    - Fuzz tests are tests named `fuzz…`, run through the `test` script with `FUZZ_RUNS`, narrowed by name under node:test, Vitest and Jest.
    - Against StrykerJS 9 on a sample: guardian makes 6 mutants where Stryker makes 16, and their survivors fall on the same lines, with strong tests and weak. guardian takes 0.8 s, Stryker 2.5 s. Stryker can't rewrite a tsconfig under TypeScript 7, which has no JavaScript API; it ran with that step off.
6. **Integration:** `guardian init typescript` and fish `init --ts`. **Done.**
    - The template runs on Node, which runs `.ts` files directly (type stripping) and has `node:test`, so the tests need no extra dependency.
    - It has a `package.json` with `typescript`, `oxlint`, `oxlint-tsgolint` and `oxfmt` as dev dependencies, and a `tsconfig.json`, `.oxlintrc.json` and `.oxfmtrc.json` generated from the registry.
    - It also has `src/`, a test, and the shared files.
    - The generated JSON is run through the project's own oxfmt once it is installed, so the files are already formatted; files the user had are left alone. The pre-commit hook checks the staged sources only, as `check` does, since oxfmt also formats Markdown and JSON.
    - Formatting follows the editor settings: tabs everywhere, a tab counting as 4 columns. `limits.tab_columns` in the registry sets R11's count, oxfmt's `tabWidth`, Ruff's `indent-width` and the Rust template's `tab_spaces`. Ruff's W191 (tab indentation) is off, and the Python and Rust templates and `rules/python.md`'s examples now use tabs.
    - Bun as the runtime is the open choice, to settle at phase 6.

## Next

- **C:** per-file checks on a parser (tree-sitter-c or clang), compiler warnings and sanitizers mapped onto IDs as Clippy's are, and the IR call graph from clang. `/Volumes/Code/c-guardrails` is retired at the end.

## Known gaps and possible follow-ups

- **TypeScript's call graph** doesn't follow package names, workspace packages or `tsconfig` path aliases: only relative imports.

- **TypeScript's per-file checks** can't see types, so these are left to tsc, oxlint or review: computed property writes on objects (R8), shadowing (R6), and `/` on integers (S5).
- **tree-sitter-zig 1.1.2** can't parse Zig 0.17's new `asm` clobber syntax, `async` as a name, or `error{…}` as a field type (73 of std's 600 files). guardian drops findings in unparsed regions. The grammar needs fixing, upstream or vendored.
- **Rust findings have column 1:** the ported checks report lines only. Columns could come from `syn` spans.
- **Python's call graph** can't see calls through variables, callbacks or dynamic dispatch. `rules/python.md` leaves those to review.
- **Python's S5** (`/` on two `int`s) needs types, so it isn't checked: mypy can't flag it, and syntax can't see the types.
- **Ruff in the edit hook:** Ruff takes milliseconds, so it could run per edit. It's not done yet.
- **mypy's speed:** if it is too slow, pyright or ty could replace it.
