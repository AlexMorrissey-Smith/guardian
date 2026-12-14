# Plan

## Decisions

- **One standalone tool.** guardian runs on any source tree. A project needs nothing from it: no `tools/`, no build changes. At most it has an AGENTS.md (from `guardian agents` or `guardian init`), and a `guardian-baseline.txt` if it adopted the rules late. The Claude Code hooks live in the user's `~/.claude/settings.json` and call `guardian hook`, so they work in every opted-in project, wherever the session started.
- **Written in Rust.** It parallelises across files with threads.
- **The registry is the single source.** `rules/registry.toml` holds every ID, title, hint and limit, and each language's linter settings (Clippy, Ruff, mypy). The generated AGENTS.md, the analyser and `guardian init` all read it.
- **guardian runs the project's own tests.** It doesn't own them.
- **Every run ends with results.** A hung test is stopped after a silence (`GUARDIAN_IDLE_MINUTES`, 15 by default), one failing test or package hides no other's results, and each step's whole output is kept in `.guardian/steps/`. Mutants and fuzz runs build and test only their own package where the build has packages (Cargo workspaces today).
- **guardian never changes the project's own build.** A step that compiles for its own ends does it in `.guardian/` or in a copy, started as a copy-on-write clone of the project's cache wherever the project keeps it (Cargo's `CARGO_TARGET_DIR` or `build.target-dir`, Zig's `ZIG_LOCAL_CACHE_DIR`), so the project's next build has nothing to redo. Rust's call graph builds in `.guardian/ir/target`; each mutation copy builds in its own cache; Zig's cache is content-addressed, so the call graph only adds to it. Swift and C follow the same rule.
- **One language at a time.** Zig, Rust, Python and TypeScript are done. Swift is under way, then C.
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
- **TypeScript and JavaScript:** no legacy tool, so the checks are written from the rules, with fixtures. npm's own source is the speed and crash test.
    - Per-file checks on tree-sitter-typescript (its TSX grammar for `.tsx` and JavaScript): npm's 1,145 files lint in 0.24 s.
    - `check` runs the `test` script with deprecations thrown, `oxfmt --check`, oxlint `--type-aware` with its config generated from the registry, and tsc (TypeScript 7) with guardian's strict flags. Tools come from `node_modules/.bin`; the package manager from the lockfile.
    - A call graph from the source, across ES and CommonJS modules: npm's source in 0.2 s, finding 18 cycles the per-file check can't.
    - Mutation testing from tree-sitter, with no dependencies copied; its survivors match StrykerJS's, in a third of the time. Fuzz tests are tests named `fuzz…` with `FUZZ_RUNS`.
    - `guardian init typescript`, a Node project (`node:test`, type stripping) whose tool configs come from the registry. Fish has `init --ts`.
    - Every template indents with tabs, a tab counting as 4 columns (`limits.tab_columns`), and tells its formatter the same.

## Now: Swift

Swift files are `.swift`. As with Python and TypeScript, there is no legacy tool, so the checks are written from the rules, and fixtures record what each must find. The question that shapes the plan is SwiftUI: how much of the rules a declarative UI layer can keep.

### What exploring the existing apps found

Measured on copies of Cycle (11,700 lines, 84 SwiftUI files) and Lines (12,400 lines, 40), with Rift and Euca for parsing.

- **SwiftUI helps with R25.** Views run on the main actor, so Swift 6's data-race checking enforces the rule. Both apps build in Swift 5 mode; with complete concurrency checking, Cycle has 19 findings, all in AppKit and dispatch code and none in views.
- **R4 agrees with SwiftUI's own advice:** small subviews redraw less. Lines has 14 view bodies over 60 lines (the longest 104), Cycle 1.
- **R5 is the largest gap:** Cycle has 1 assertion and Lines none.
- **R6:** 39 `.shared` singletons in Cycle, which SwiftUI would rather inject through `@Environment`.
- **What SwiftUI can't keep:** R3 (views are rebuilt on every update), R8 (the framework is macros, result builders and property wrappers) and R9 (closures are its event handlers, about 200 per app).
- **Tools:** `swift format` ships with Xcode and lints all of Cycle in 0.17 s. Lines' `.swift-format` already uses tabs and 100 columns. tree-sitter-swift 0.7 parses 338 of 341 files across the four apps, about 1 ms each. `-strict-memory-safety` flags unsafe code, and `malloc_zone_statistics` can measure heap growth for R3's test.

### Two layers

A file that imports SwiftUI, AppKit or UIKit is in the **UI layer**; every other file is **core**. The rule is per file, so the edit hook needs no project model, and it works the same in a Swift package and an Xcode project.

- **Core** keeps every rule, as in the other languages: R3 with a heap test, R5's assertion density, mutation testing and fuzzing.
- **The UI layer** relaxes what a declarative UI can't keep, and adds rules of its own:
    - **R3** doesn't apply, and neither do S8 and S19: SwiftUI's own types use `CGFloat` and `Int`.
    - **R5:** a view's `body`, and a `ViewModifier`'s `body(content:)`, need no assertions. Other functions in the file still do.
    - **R8:** Apple's macros, result builders and property wrappers are allowed; ones the project defines are findings, in either layer.
    - **R9:** closures passed as event handlers (`Button`, `.onChange`, `.task`) are allowed. A closure stored in a property of a model type is still a finding.
    - **R4 counts a `body` like any function,** so a long view is split into subviews.
- **New rules for the UI layer,** with new IDs:
    - A `body` has no side effects: no assignments to state, no `Task {}`, no printing.
    - `@State` and `@StateObject` are `private`.
    - No `AnyView`: it is SwiftUI's `dyn`, and it defeats diffing.
    - Async work that starts with a view uses `.task`, which is cancelled with it, not `onAppear` with `Task {}` (R24).
    - Views get services from `@Environment`, not `.shared` (R6).
    - `DispatchQueue.main.asyncAfter` as a timing fix is a suggestion: say what it waits for, or await it.
- **A suggestion for the project:** logic in a file that imports SwiftUI (a type that isn't a `View`, with functions over the length where assertions are expected) belongs in a target that doesn't. Lines' `TimelineCore` is the shape to copy.

### How the other rules map

`rules/swift.md` says how each rule applies.

- **Kept as they are:** R1, R2, R4, R11–R15, R17, R18, R20, and the suggestions that read syntax.
- **R2:** `while true`, `repeat { } while true`, and `Timer`s and `AsyncStream`s with no bound or cancellation.
- **R5:** assertions are `precondition`, `assert`, `preconditionFailure` and `fatalError`, and `guard … else` ending in one of them. `-Ounchecked` removes preconditions, so it is R10.
- **R7:** `try!`, `as!`, force unwraps, implicitly unwrapped optionals, `try?` that drops an error nobody checks, and an empty `catch`.
- **R8:** user-defined macros and result builders, `@dynamicMemberLookup`, `@dynamicCallable` and Objective-C runtime calls (`perform`, `NSSelectorFromString`).
- **R9:** `Unsafe*Pointer` and `unsafeBitCast` outside an exception, through `-strict-memory-safety`; existentials (`any P`) where a generic would do are a suggestion.
- **R10:** Swift 6 language mode, `-strict-memory-safety` and `-warnings-as-errors`, `swift format lint` with guardian's rules, and the tests in debug and release.
- **R16:** data that is stored or sent uses sized integers (`Int32`, `UInt64`). `Int` stays for counts and indices, since it is the language's index type, so S8 and S19 are off.
- **R21–R23:** R21 is the unsafe code `-strict-memory-safety` marks; the language covers R22; R23 doesn't apply.
- **R24 and R25:** the compiler's ownership and Sendable checking, plus review for `[weak self]` and actors.

### Approach

- **Parse with tree-sitter-swift** (a new dependency, agreed). It recovers from errors as the other grammars do. Its 3 misparses on the apps (`[weak self] in … ?? ()`, a function declared without a body) go to Known gaps, and guardian drops findings in unparsed regions.
- **Exceptions:** `// <ID> exception: <reason>` comments, and `// swift-format-ignore: <Rule> -- <ID> exception: <reason>` for swift-format. A bare `swift-format-ignore` is R10.
- **Compiler checks** run in `check`: `swift build` with `-swift-version 6 -strict-memory-safety -warnings-as-errors` on the command line, over the project's own settings. Diagnostics map onto IDs through a registry table, as Clippy's do: concurrency to R25, unsafe to R9 and R21, unused results to R7.
- **Formatting and lint: `swift format`,** from the toolchain, so nothing is installed. guardian writes its config to `.guardian/` (tabs, 100 columns, its rule set from the registry) unless the project has a `.swift-format`, and passes the files by name.
- **Build roots:** the nearest `Package.swift`, or a folder with an Xcode project and no package (phase 7); Euca and Review keep their logic in a `…Kit` package, which is a Swift package.
- **Tests:** `swift test` (Swift Testing and XCTest), in debug and with `-c release`.
- **Call graph from the source,** as for Python and TypeScript: across files in a module, through types, extensions, `self.`, initialisers and protocol requirements with one conformance. A closure's calls belong to the function it is written in. The LLVM IR route Zig and Rust use stays an option if source resolution falls short.
- **Mutation testing:** the same mutants as the other languages, core files only. Worker copies clone `.build` copy-on-write, as Rust's `target` is, so each mutant is an incremental build. Compare with Muter, if its download is agreed then.
- **Fuzzing:** Swift Testing tests named `fuzz…`, with `FUZZ_RUNS`, through `swift test --filter`. Apple's toolchain has no libFuzzer for Swift.
- **Checks of correctness:** fixtures for every check, both layers; copies of Cycle, Lines, Rift and Euca as the crash and speed corpus; a larger one (such as swift-format's own source) needs a download, asked about then; a seeded fuzz test and a cargo-fuzz target.

### Phases

1. **Rules and plumbing:** `rules/swift.md` (both layers), the registry's `swift` column and the new UI rules' IDs, `Language::Swift`, detection (skipping `.build`, `DerivedData` and `.swiftpm`), build roots, the layer rule, and `docs/AGENTS.swift.md`. **Done.**
    - Most SwiftUI rules fit existing IDs: `@State` that isn't `private` and `.shared` in a view are R6, `AnyView` is R9, `onAppear` starting a `Task` is R24. New: R26 (describing a view changes nothing), S24 (a delay that waits for something it doesn't name) and S25 (logic in a UI file).
    - A rule some languages lack has a section in `core.md`, and `guardian agents` leaves it out of the others. R21 (undefined behavior) got its core section this way, for Swift's unsafe code and C.
    - `swift::layer` reads a file's imports: SwiftUI, AppKit, UIKit or WatchKit, however the import is written, puts it in the UI layer.
    - The nearest `Package.swift` is the build root; a package inside another builds alone. `Package.swift` itself isn't linted, as `build.zig` isn't.
    - `lint` checks only line length until phase 2, and every whole-project step is off until its phase. On a copy of Cycle, `check` passes with each step marked skipped.
2. **Per-file checks** on tree-sitter-swift, both layers, with exceptions, fixtures, the corpus run and fuzz targets. **Done.**
    - One walk of the tree per file, as for TypeScript, with what needs the whole file (lengths, assertion density, recursion, error cases nothing throws, timers nothing stops) judged at the end. Exceptions are `// <ID> exception:` comments; `swift-format-ignore` must name its rules and an exception (R10).
    - A view's `body` and a `ViewModifier`'s `body(content:)` are exempt from R5 and are R26's subject. A view builder can't hold a bare assignment, `Task { }` or `print()`, so inside a closure only `let _ = …` counts as describing the view, and a closure with statements is an event handler.
    - R1 within a file matches calls by name and argument labels, prefers a nested function, then a member of the same type (extensions included), then a free function. A closure that runs later (it captures, or is given to `Task` or a dispatch queue) is a callback, not recursion. Overloads that differ only by type aren't told apart: the call goes to the others.
    - A file with top-level statements is a script, like `main.swift`: its `var`s are locals, and it may print.
    - The corpus (copies of Cycle, Lines, Rift and Euca, 382 files) lints in 0.02 to 0.03 s per app. After the false positives the run found were fixed (callbacks as recursion, `Binding { } set: { }` and `RealityView { } update: { }` as describing, script locals as globals, subscripts as calls), what remains is real: tree walks by recursion, `AnyView`, unprivate `@State`, `.shared` in views, force unwraps. R9's stored closures in model types are the most frequent finding after R11 and R5 (24 in Cycle, 59 in Rift), as the rules intend.
    - The 1 s wall time seen in phase 1 was macOS checking a newly built binary on its first launch; later runs take 0.02 s.
3. **Check-time tools:** `swift build` with the strict flags and the diagnostic-to-ID map, `swift format lint`, and `swift test` in debug and release. **Done.**
    - The strict build runs in `.guardian/swift/`, so the project's `.build` keeps its own flags. It uses SwiftPM's native build system with `-continue-building-after-errors`: Swift Build stops a module at its first failing file, so most diagnostics never print. A warm build doesn't reliably print every diagnostic again (on Cycle, one of 83 came and went between runs), so after the build guardian also reads the `.dia` file the compiler keeps beside each compiled file, skipping any older than its source or about a file outside the project. A project moved since its last check has a Clang module cache that names the old path and fails every compile; guardian clears its own cache and builds once more.
    - Diagnostics map by the group Swift prints with `-print-diagnostic-groups`: `StrictMemorySafety` is R21, the concurrency groups R25, the rest R10. Some concurrency errors carry no group and count as R10.
    - `swift format lint` runs with a configuration in `.guardian/`: the project's `.swift-format` for the style, or the registry's (tabs, 100 columns), with guardian's rules forced on. The formatter's own findings are R11.
    - `swift test` runs in place, debug and `-c release`, when `Package.swift` has a test target.
    - On a copy of Cycle the check takes 8.7 s cold and 2.4 s warm: 83 build findings, 148 format findings. A copy of EucaKit passes its tests in both builds.
4. **Call graph** from the source. **Done.**
    - Every file of a package sees every other's declarations, so names resolve across the build with no imports to follow: a nested function, then a member of the enclosing type or its bases (extensions in any file included), then a free function; `self.`, `Self.`, `Type.`, `super.` and `Type(…)` as its initializer. Argument labels pick the overload, as in the per-file R1. The call-matching and callback rules live in `swift::syntax`, shared by both.
    - On copies of Cycle, Lines, Rift and EucaKit the graph takes 0.1 to 0.2 s. Its cycles are the per-file R1 findings, the tree walks; it finds no cross-file cycle, and reports the deepest chain (5 functions in EucaKit).
5. **Mutation testing and fuzzing.** **Done.**
    - Mutants come from tree-sitter-swift, as for TypeScript: comparisons, `&&`/`||`, `+`/`-`, shifts, `0`/`1`, `true`/`false`, strings compared with `==`, and whole bodies of functions returning `Bool` or nothing. Test files, UI-layer files, protocols, assertions and preconditions (`#expect`, `XCTAssert…` too), `main` and `description` aren't mutated. tree-sitter-swift misreads the precedence of `>=`, `<=` and `!=`, so a compared string is found by the operator beside it, not by its parent.
    - Each worker's copy clones `.build`, so each mutant is an incremental build; the tests run with `swift test` in debug. A mutant that fails to compile (`SwiftCompile … failed`, `Build failed`, or the native build system's `compile command failed`) is left out of the score.
    - On a copy of EucaKit, two files gave 30 mutants in 62 s with 8 workers; the 10 that survived are real gaps (no test with a zero-weight plate, or a target under the bar's weight).
    - Fuzz tests are Swift Testing tests named `fuzz…` or `XCTest`'s `testFuzz…`, run with `swift test --filter` and `FUZZ_RUNS`. Muter wasn't compared: it needs a download.
6. **Integration:** `guardian init swift` and fish `init --swift`. The template is a package with a core library target, a SwiftUI app target that depends on it, a heap test on the core, `.swift-format`, and the shared files. **Done.**
    - The package is named from the directory (`my-app` is `MyApp`), with `MyAppKit` as the core, `MyApp` as the app and `MyAppKitTests`. The heap test reads `mstats()`, which needs no unsafe code. `.swift-format` is the registry's style with guardian's rules on, so `swift format` and editors agree with `check`.
    - A new package passes its own `check` (strict build, format, tests in debug and release, call graph) in about 9 s cold, and a CLI test keeps it so. The pre-commit hook runs `swift format lint --strict` on the staged files and `guardian lint --changed`.
7. **Xcode projects:** build roots and `check` through `xcodebuild` for apps with no package. **Done, with gaps parked.**
    - A folder with a `.xcodeproj` or `.xcworkspace` and no `Package.swift` is a build root. A package inside it still builds alone, and each build's steps take only its own files.
    - The strict build runs through `xcodebuild` with the registry's flags in `OTHER_SWIFT_FLAGS`, into `.guardian/swift/xcode`, and reads the printed output and the `.dia` files. The Mac is preferred when the app supports it.
    - Tests run through a shared scheme with a test action, in Debug and in Release with testability on, and mutation testing uses them.
    - On a copy of Euca's app the warm check takes 5.2 s. A hand-written macOS project with a test target passes, catches a planted bug, and gives real mutation survivors.
    - The gaps (iOS tests unverified, multi-platform apps checked for the Mac only, strict flags reaching local packages, no fuzzing, cold mutation workers, automatic schemes, `.xcconfig` settings, no overrides) are in [docs/xcode-gaps.md](docs/xcode-gaps.md).

## Now: `guardian report`

`check` lists everything it found, in the order the steps ran: on Cycle, 83 build lines that come from about three causes. `report` reads what guardian already records and turns it into a ranked plan of work.

### Decisions

- **No slow step runs again.** Lint and the call graph run fresh (well under a second); the build, tests, mutation testing and fuzzing come from the last `check`, each labelled with its commit and how far behind HEAD it is. `--refresh` runs `check` first.
- **It informs; it never fails.** `check` is the gate, so `report` exits 0 whatever it finds, unless it can't run.
- **Counts per tier, no single score.** A score invites gaming the number instead of fixing the cause.
- **Deterministic.** Suggestions come from rules in guardian, never a model; an agent reads `report.md` and works through it.
- **A snapshot per run**, in `.guardian/history/`, so the trend compares this run with the last.

### What it does

- **Group by root cause:** findings with the same rule, compiler group or lint, and message pattern (names and numbers taken out) are one item, with its count, its files, and its first sites.
- **Tier by consequence**, from the registry: _breaks_ (failing tests, R7 unchecked errors, R21 undefined behaviour, R25 data races, surviving mutants), _structure_ (R1, R4, R5, R6, R9 and the like), _style_ (R11, naming).
- **Tag by effort**, from the registry per language: _auto_ (a tool fixes it: `swift format`, `cargo fmt`, `ruff format`), _mechanical_ (the same small edit at every site), _design_ (needs a decision).
- **Order:** breaks first, then by effort (auto, mechanical, design), then by count. The order is the work plan.
- **Hotspots:** files by finding density times git churn (commits in the last 90 days).
- **Suggestions:** survivors grouped by function, parsers with no `fuzz…` test, a missing or empty heap test, one pattern across many files told once with its hint, exceptions with weak or stale reasons, baseline progress.
- **Output:** a terminal summary of about 20 lines, `.guardian/report.md` in full, and `--json`.

### Phases

1. **Triage:** gather (fresh lint, the last `check`'s steps), group by root cause, the registry's tiers and effort tags, the terminal summary and `report.md`. Also: `guardian --help` lists Swift. **Done.**
    - The call graph isn't run again after all: for Zig and Rust it needs a build. It comes from the last check, with the other slow steps; how current that check is comes from its fingerprint, so `current` means the source is exactly what was checked.
    - Each entry has a `tier`; `effort` defaults to `design`, an entry can say `mechanical`, and a language can override per ID (Swift's R21: its compiler offers a fix-it). The formatter's layout findings (R11 from the format step) are `auto`, one item with the language's new `format` command as its fix; its other lints are mechanical, and those guardian maps to no rule are style.
    - A cause is the ID, the step, and the message with quoted text and numbers taken out. Messages that name things without quotes differ in one word, and a second pass merges those (`fn … takes an Allocator`).
    - On a copy of Cycle: 814 findings in 32 items, in 0.16 s. The first items are the build's 70 unmarked unsafe expressions (mechanical) and its concurrency errors; the formatter's 111 layout findings are one item, fixed by its command in 0.45 s. On guardian's own repo, the fixtures' deliberate findings make 163 items.
2. **Hotspots and audits:** git churn, mutation survivors by function, the exception audit and baseline progress. **Done.**
    - Hotspots: findings weighted by tier (breaks 3, structure 2, style 1, formatter fixes left out) times commits in the last 90 days; a file needs 2 or more commits to count, so a one-commit copy shows none. On guardian itself the top three are `languages/mod.rs`, `callgraph.rs` and `check.rs`.
    - Survivors are grouped by the function they are in, found through the language's own mutant finder, so each item is one function no test pins down. `check` now writes a `mutate: pass (N survivor(s))` line, so the report credits them to the mutate step.
    - The exception audit reads the comments the lint already extracts, so markers in strings and in backtick-quoted docs don't count. An exception is weak under 4 words or with a reason like "needed"; stale when it waives nothing the per-file rules find, unless it feeds a tool's ignore comment or sits in the comments before the first line of code, where it is policy for the whole file. `Exceptions::waiver` says which comment waived each finding. On guardian itself, 64 exceptions, of which the 9 stale ones are all in fixtures that test exceptions.
    - Baseline progress: what the baseline records, and how many of those are gone, with `guardian baseline` to lock them in.
    - The report lints and audits each file in one read, over all cores (`lint::map_files`), and still takes 0.16 to 0.18 s.
3. **Trend:** snapshots in `.guardian/history/`, new and fixed since the last report, and `--json`. **Done.**
    - Each run keeps a snapshot of causes and counts, not sites, so a finding that moves a line isn't new: about 4 KB for Cycle's 814 findings. A run that finds the same as the last writes nothing, so running twice still shows the last change. 200 are kept.
    - The report and summary show the tier totals then and now, and each cause that is fixed, better, new or worse, with the trend of totals over the last 8 reports. A cause the one-word merge rewords when a variant joins (`a static …` to `a … …`) is matched as one cause, so it shows as worse rather than as one fixed and one new.
    - `--json` prints the whole report (check steps, items with sites, lint and baseline, hotspots, exceptions, changes) for agents and CI.
4. **Suggestions:** fuzz tests for parsers, heap tests, repeated patterns.

## Next

- **Xcode gaps**, parked in [docs/xcode-gaps.md](docs/xcode-gaps.md).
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
