//! `guardian check`: everything to run before calling work done, and a record that it ran.
//!
//! 1. The project's tests, in a debug build and in the safe release build that ships.
//! 2. Every rule on every line changed since the base, with no baseline.
//!
//! The call graph, mutation testing and fuzzing join in later phases (see PLAN.md).
//!
//! It writes `REPORT`: the commit, a fingerprint of the working tree, and each step's result.
//! The base is the commit of the last passing report, else the first commit, so each run
//! covers what changed since the last one that passed. The Stop hook reads the report.

use crate::git::{self, Fingerprint};
use crate::languages;
use crate::lint;
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};
use std::path::Path;
use std::process::{Command, ExitCode};

pub const REPORT: &str = ".guardian/check-report.txt";
/// The last lines of a failing step's output that go in the report and on screen.
const FAILURE_LINES_MAX: usize = 40;
/// Failed tests named in the report; the step's log has them all.
const FAILED_TESTS_SHOWN_MAX: usize = 100;
/// Where each step's whole output is kept, inside the project.
pub const STEP_LOGS: &str = ".guardian/steps";

/// What a report says, as far as the Stop hook and the next check need it.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub commit: String,
    pub fingerprint: String,
    pub passed: bool,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let base_option = match arguments {
        [] => None,
        [flag] if flag.starts_with("--base=") => Some(flag["--base=".len()..].to_owned()),
        _ => return Err("usage: guardian check [--base=<ref>]".to_owned()),
    };
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    if !project.git {
        return Err("check needs a git repository, to know what changed".to_owned());
    }
    let base = match base_option {
        Some(base) => base,
        None => default_base(&project.root),
    };
    eprintln!("guardian: checking changes since {base}");
    let build_root = project.build_root(&cwd);
    let mut steps = String::new();
    let language = crate::languages::language_of_build(&build_root);
    let (tested, compiler_clean) = match language {
        Some(Language::Python) => python_steps(registry, &project, &build_root, &mut steps),
        Some(Language::Rust) => (
            run_tests(language, &build_root, &mut steps),
            rust_lints(registry, &project, &build_root, &mut steps),
        ),
        Some(Language::TypeScript) => typescript_steps(registry, &project, &build_root, &mut steps),
        Some(Language::Swift) => swift_steps(registry, &project, &build_root, &mut steps),
        Some(Language::Zig) | None => (run_tests(language, &build_root, &mut steps), true),
    };
    let linted = lint_changed(registry, &project, &base, &mut steps)?;
    let graphed = callgraph(registry, &project, &build_root, &mut steps);
    let mutated = mutate_changed(registry, &project, &build_root, &base, &mut steps)?;
    let fuzzed = crate::fuzz::run(&project, &build_root, crate::fuzz::RUNS_DEFAULT, &mut steps)?;

    let passed = tested && compiler_clean && linted && graphed && mutated && fuzzed;
    let report = Report {
        commit: git::head(&project.root).unwrap_or_else(|| "none".to_owned()),
        fingerprint: fingerprint(&project.root),
        passed,
    };
    write_report(&project.root, &report, &base, &steps)?;
    eprintln!(
        "guardian: check {}; report in {REPORT}",
        if passed { "passed" } else { "FAILED" }
    );
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The project's tests in both builds. A project guardian can't build is a failure, not a
/// skip, unless it has no build at all.
fn run_tests(language: Option<Language>, root: &Path, steps: &mut String) -> bool {
    match language {
        None => {
            steps.push_str(
                "test: skipped: no build.zig, Cargo.toml, pyproject.toml, package.json or \
                 Package.swift\n",
            );
            true
        }
        // Python's, TypeScript's and Swift's tests run with their other tools.
        Some(Language::Python | Language::TypeScript | Language::Swift) => true,
        Some(Language::Zig) => run_zig_tests(root, steps),
        Some(Language::Rust) => run_rust_tests(root, steps),
    }
}

fn run_zig_tests(root: &Path, steps: &mut String) -> bool {
    let mut passed = run_step(root, "test-debug", &["zig", "build", "test"], steps);
    if offers_optimize(root) {
        let argv = ["zig", "build", "test", "-Doptimize=ReleaseSafe"];
        passed &= run_step(root, "test-safe", &argv, steps);
    } else {
        // A build without `-Doptimize` picks its own modes; its test step runs whichever it
        // ships, as guardian's template runs both Debug and ReleaseSafe.
        steps.push_str(
            "test-safe: skipped: the build has no -Doptimize option; its test step chooses its own modes\n",
        );
    }
    passed
}

/// `cargo test` in `dev`, and in `release-safe` (what ships) when the project defines it.
/// `--no-fail-fast` runs every crate's tests, so one failing crate hides no other's results.
fn run_rust_tests(root: &Path, steps: &mut String) -> bool {
    let argv = ["cargo", "test", "--all-targets", "--no-fail-fast"];
    let mut passed = run_step(root, "test-dev", &argv, steps);
    if languages::rust::has_release_safe(root) {
        let safe = [
            "cargo",
            "test",
            "--all-targets",
            "--no-fail-fast",
            "--profile",
            "release-safe",
        ];
        passed &= run_step(root, "test-release-safe", &safe, steps);
    } else {
        steps.push_str("test-release-safe: skipped: Cargo.toml defines no release-safe profile\n");
    }
    passed
}

/// True when the build takes `-Doptimize`, as `b.standardOptimizeOption` with no preferred
/// mode gives it.
fn offers_optimize(root: &Path) -> bool {
    let help = Command::new("zig")
        .args(["build", "-h"])
        .current_dir(root)
        .output();
    help.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("-Doptimize="))
}

fn run_step(root: &Path, name: &str, argv: &[&str], steps: &mut String) -> bool {
    run_checked(root, name, argv, |status| status == Some(0), steps)
}

fn run_checked<S: AsRef<std::ffi::OsStr> + AsRef<str>>(
    root: &Path,
    name: &str,
    argv: &[S],
    passes: impl Fn(Option<i32>) -> bool,
    steps: &mut String,
) -> bool {
    run_in(root, name, argv, &[], passes, steps)
}

/// Runs `argv` as a step, with `environment` set, that passes when `passes` accepts its exit
/// status. `PYTHONOPTIMIZE` is cleared: it would strip the assertions the tests rely on.
fn run_in<S: AsRef<std::ffi::OsStr> + AsRef<str>>(
    root: &Path,
    name: &str,
    argv: &[S],
    environment: &[(String, String)],
    passes: impl Fn(Option<i32>) -> bool,
    steps: &mut String,
) -> bool {
    let shown: Vec<&str> = argv.iter().map(AsRef::as_ref).collect();
    eprintln!("guardian: {}", shown.join(" "));
    let log = Project::containing(root)
        .root
        .join(STEP_LOGS)
        .join(format!("{name}.log"));
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env_remove("PYTHONOPTIMIZE")
        .envs(environment.iter().map(|(key, value)| (key, value)))
        .current_dir(root);
    let ended = crate::process::run_logged(&mut command, &log, crate::process::idle_limit());
    let (ok, detail) = match ended {
        crate::process::Ended::Exited(status) if passes(status.code()) => (true, String::new()),
        crate::process::Ended::Exited(_) => (false, failure_detail(&log, None)),
        crate::process::Ended::Silent(idle) => (false, failure_detail(&log, Some(idle))),
        crate::process::Ended::NotRun(error) => (false, format!("    {}: {error}\n", shown[0])),
    };
    append(
        steps,
        format_args!("{name}: {}\n", if ok { "pass" } else { "fail" }),
    );
    steps.push_str(&detail);
    eprint!("{detail}");
    ok
}

fn lint_changed(
    registry: &Registry,
    project: &Project,
    base: &str,
    steps: &mut String,
) -> Result<bool, String> {
    let files = lint::changed(registry, project, base, &[".".to_owned()])?;
    let rendered = report::render(registry, &files, Show::Rules, None);
    let passed = rendered.rules == 0;
    append(
        steps,
        format_args!(
            "lint-changed: {} ({} rule violation(s))\n",
            if passed { "pass" } else { "fail" },
            rendered.rules
        ),
    );
    steps.push_str(&rendered.text);
    eprint!("{}", rendered.text);
    Ok(passed)
}

/// `cargo fmt --check`, then Clippy with guardian's lint set. Clippy's rule findings fail the
/// check, wherever they are, as `-D warnings` did; its suggestions are listed.
fn rust_lints(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    steps: &mut String,
) -> bool {
    let formatted = run_step(build_root, "fmt", &["cargo", "fmt", "--check"], steps);
    eprintln!("guardian: cargo clippy");
    let files = crate::languages::rust::clippy::run(registry, project, build_root);
    let clean = tool_findings(registry, steps, "clippy", files);
    formatted && clean
}

/// Python's tools, in the project's environment: the tests under `-X dev -W error`, then
/// `ruff format --check`, Ruff and mypy. Returns whether the tests passed, and whether the
/// rest was clean. Ruff's and mypy's rule findings fail the check wherever they are, as
/// Clippy's do; Ruff's suggestions are listed.
fn python_steps(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    steps: &mut String,
) -> (bool, bool) {
    use crate::languages::python::tools;
    let environment = match tools::Environment::find(build_root) {
        Ok(environment) => environment,
        Err(reason) => {
            append(steps, format_args!("python: fail: {reason}\n"));
            eprintln!("guardian: {reason}");
            return (false, false);
        }
    };
    let test_argv = environment.test_command();
    let tested = run_checked(build_root, "test", &test_argv, tools::tests_passed, steps);
    let formatted = match tools::format_command(registry, &environment, build_root) {
        Ok(argv) => run_checked(
            build_root,
            "format",
            &argv,
            |status| status == Some(0),
            steps,
        ),
        Err(reason) => failed_step(steps, "format", &reason),
    };
    eprintln!("guardian: ruff check");
    let ruff = tools::ruff(registry, &environment, project, build_root);
    let ruff_clean = tool_findings(registry, steps, "ruff", ruff);
    eprintln!("guardian: mypy");
    let mypy = tools::mypy(registry, &environment, project, build_root);
    let mypy_clean = tool_findings(registry, steps, "mypy", mypy);
    (tested, formatted && ruff_clean && mypy_clean)
}

/// TypeScript's tools, from the project's `node_modules`: its `test` script with deprecations
/// thrown, then `oxfmt --check`, oxlint with `--type-aware`, and `tsc --noEmit` when there is
/// a `tsconfig.json`. Returns whether the tests passed, and whether the rest was clean.
fn typescript_steps(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    steps: &mut String,
) -> (bool, bool) {
    use crate::languages::typescript::tools;
    let environment = tools::Environment::find(project, build_root);
    let files = match tools::sources(project, build_root) {
        Ok(files) => files,
        Err(reason) => {
            failed_step(steps, "typescript", &reason);
            return (false, false);
        }
    };
    let tested = match environment.test_command(build_root) {
        Ok(argv) => run_in(
            build_root,
            "test",
            &argv,
            &tools::test_environment(),
            |status| status == Some(0),
            steps,
        ),
        Err(reason) => failed_step(steps, "test", &reason),
    };
    let formatted = match tools::format_command(registry, &environment, project, build_root, &files)
    {
        Ok(argv) => run_checked(
            build_root,
            "format",
            &argv,
            |status| status == Some(0),
            steps,
        ),
        Err(reason) => failed_step(steps, "format", &reason),
    };
    eprintln!("guardian: oxlint --type-aware");
    let oxlint = tools::oxlint(registry, &environment, project, build_root, &files);
    let oxlint_clean = tool_findings(registry, steps, "oxlint", oxlint);
    let typed = if tools::has_tsconfig(build_root) {
        eprintln!("guardian: tsc --noEmit");
        let tsc = tools::tsc(registry, &environment, project, build_root);
        tool_findings(registry, steps, "tsc", tsc)
    } else if files.iter().any(|path| is_typescript(path)) {
        failed_step(
            steps,
            "tsc",
            "TypeScript sources and no tsconfig.json: add one",
        )
    } else {
        steps.push_str("tsc: skipped: JavaScript only, no tsconfig.json\n");
        true
    };
    (tested, formatted && oxlint_clean && typed)
}

/// Swift's steps: the strict build, `swift format lint`, and the tests in debug and release.
/// Returns whether the tests passed, and whether the build and the formatter are clean.
fn swift_steps(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    steps: &mut String,
) -> (bool, bool) {
    use crate::languages::swift::tools;
    eprintln!("guardian: strict build");
    let built = tool_findings(
        registry,
        steps,
        "build",
        tools::build(registry, project, build_root),
    );
    eprintln!("guardian: swift format lint");
    let formatted = match crate::languages::build_sources(project, build_root, Language::Swift) {
        Ok(files) => tool_findings(
            registry,
            steps,
            "format",
            tools::format_lint(registry, project, build_root, &files),
        ),
        Err(reason) => failed_step(steps, "format", &reason),
    };
    let tested = match tools::test_commands(build_root) {
        Ok([debug, release]) => {
            let passed = run_checked(
                build_root,
                "test-debug",
                &debug,
                |status| status == Some(0),
                steps,
            );
            passed
                & run_checked(
                    build_root,
                    "test-release",
                    &release,
                    |status| status == Some(0),
                    steps,
                )
        }
        Err(reason) => {
            append(steps, format_args!("test: skipped: {reason}\n"));
            true
        }
    };
    (tested, built && formatted)
}

/// Whether a file is TypeScript, as opposed to JavaScript. Declaration files (`.d.ts`) don't
/// count: a JavaScript package ships them for its users.
fn is_typescript(path: &str) -> bool {
    let is_declaration = [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|extension| path.ends_with(extension));
    !is_declaration
        && [".ts", ".tsx", ".mts", ".cts"]
            .iter()
            .any(|extension| path.ends_with(extension))
}

fn failed_step(steps: &mut String, name: &str, reason: &str) -> bool {
    append(steps, format_args!("{name}: fail: {reason}\n"));
    eprintln!("guardian: {reason}");
    false
}

/// Reports a linter's findings as a step: it passes with no rule findings.
fn tool_findings(
    registry: &Registry,
    steps: &mut String,
    name: &str,
    files: Result<Vec<crate::report::FileFindings>, String>,
) -> bool {
    let files = match files {
        Ok(files) => files,
        Err(reason) => return failed_step(steps, name, &reason),
    };
    let rendered = report::render(registry, &files, Show::Both, None);
    let clean = rendered.rules == 0;
    let result = if clean { "pass" } else { "fail" };
    append(
        steps,
        format_args!("{name}: {result} ({} rule violation(s))\n", rendered.rules),
    );
    steps.push_str(&rendered.text);
    eprint!("{}", rendered.text);
    clean
}

/// Recursion across files and stack arrays, from the IR of the test build. Every finding in
/// the program counts, not just changed lines: a new call can close a cycle anywhere. A
/// project guardian can't build the IR for is skipped, loudly, rather than failed.
fn callgraph(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    steps: &mut String,
) -> bool {
    eprintln!("guardian: callgraph");
    let outcome = match crate::callgraph::run(registry, project, build_root) {
        Ok(outcome) => outcome,
        Err(reason) => {
            append(steps, format_args!("callgraph: skipped: {reason}\n"));
            eprintln!("guardian: callgraph skipped: {reason}");
            return true;
        }
    };
    let rendered = report::render(registry, &outcome.files, Show::Both, None);
    let passed = rendered.rules == 0;
    let result = if passed { "pass" } else { "fail" };
    append(
        steps,
        format_args!(
            "callgraph: {result} ({} rule violation(s))\n",
            rendered.rules
        ),
    );
    steps.push_str(&rendered.text);
    steps.push_str(&outcome.chain);
    eprint!("{}{}", rendered.text, outcome.chain);
    passed
}

/// Mutation-tests the functions changed since `base`. Survivors don't fail the check: some
/// are equivalent mutants. They go in the report, for the summary to account for. Tests that
/// fail before any change do fail it.
fn mutate_changed(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    base: &str,
    steps: &mut String,
) -> Result<bool, String> {
    let language =
        match crate::languages::language_for(build_root, crate::languages::Step::Mutation) {
            Ok(language) => language,
            Err(reason) => {
                append(steps, format_args!("mutate: skipped: {reason}\n"));
                eprintln!("guardian: mutate skipped: {reason}");
                return Ok(true);
            }
        };
    let changed = crate::git::changed(&project.root, base, &[".".to_owned()])?;
    let paths: Vec<String> = changed.keys().cloned().collect();
    let targets = crate::mutate::targets(project, build_root, language, &paths, Some(&changed));
    if targets.iter().all(|target| target.mutants.is_empty()) {
        steps.push_str("mutate: nothing changed to mutate\n");
        return Ok(true);
    }
    if crate::languages::test_commands(language, build_root).is_empty() {
        let reason = match language {
            Language::Swift => crate::languages::swift::tools::test_commands(build_root)
                .err()
                .unwrap_or_else(|| "there are no tests to run".to_owned()),
            Language::Zig => {
                "no src/root.zig or src/main.zig, so there are no tests to run".to_owned()
            }
            Language::Rust | Language::Python | Language::TypeScript => {
                "there are no tests to run".to_owned()
            }
        };
        append(steps, format_args!("mutate: skipped: {reason}\n"));
        eprintln!("guardian: mutate skipped: {reason}");
        return Ok(true);
    }
    let workers = crate::mutate::default_workers();
    let tallies = match crate::mutate::run(language, build_root, &targets, workers) {
        Ok(tallies) => tallies,
        Err(reason) => {
            append(steps, format_args!("mutate: fail: {reason}\n"));
            eprintln!("guardian: mutate: {reason}");
            return Ok(false);
        }
    };
    let (summary, files) = crate::mutate::summarize(project, build_root, &tallies);
    let rendered = report::render(registry, &files, Show::Suggestions, None);
    // Survivors are suggestions: they inform, and the step passes.
    append(
        steps,
        format_args!("mutate: pass ({} survivor(s))\n", rendered.suggestions),
    );
    steps.push_str(&summary);
    steps.push_str(&rendered.text);
    eprint!("{summary}{}", rendered.text);
    Ok(true)
}

/// The last lines of a step's output.
/// Why a step failed: the tests it names as failed, the end of its output, and where the
/// whole output is. A step stopped for silence says so, and names the tests still running.
pub fn failure_detail(log: &Path, silent: Option<std::time::Duration>) -> String {
    let output = std::fs::read_to_string(log).unwrap_or_default();
    let mut text = String::new();
    if let Some(idle) = silent {
        append(
            &mut text,
            format_args!(
                "    stopped: no output for {} minute(s); a test is probably hung \
                 (GUARDIAN_IDLE_MINUTES sets the limit)\n",
                idle.as_secs() / 60
            ),
        );
    }
    text.push_str(&failure_text(&output));
    append(
        &mut text,
        format_args!("    full output: {}\n", log.display()),
    );
    text
}

/// The tests a run's output names as failed or hung, then the end of the output.
pub fn failure_text(output: &str) -> String {
    let mut text = String::new();
    let failed: Vec<&str> = output
        .lines()
        .filter(|line| crate::languages::is_failure_line(line))
        .collect();
    if !failed.is_empty() {
        append(
            &mut text,
            format_args!("    failed tests ({}):\n", failed.len()),
        );
        for line in failed.iter().take(FAILED_TESTS_SHOWN_MAX) {
            append(&mut text, format_args!("      {}\n", line.trim()));
        }
        if failed.len() > FAILED_TESTS_SHOWN_MAX {
            append(
                &mut text,
                format_args!(
                    "      ... and {} more\n",
                    failed.len() - FAILED_TESTS_SHOWN_MAX
                ),
            );
        }
    }
    text.push_str(&tail(output));
    text
}

fn tail(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.len().saturating_sub(FAILURE_LINES_MAX);
    let mut text = String::new();
    for line in &lines[start..] {
        append(
            &mut text,
            format_args!(
                "    {line}
"
            ),
        );
    }
    text
}

/// The commit of the last passing report, else the first commit, else the empty tree.
pub fn default_base(root: &Path) -> String {
    if let Some(report) = read_report(root) {
        let exists = git::run(
            root,
            &["cat-file", "-e", &format!("{}^{{commit}}", report.commit)],
        )
        .is_ok();
        if report.passed && exists {
            return report.commit;
        }
    }
    let roots = git::run(root, &["rev-list", "--max-parents=0", "HEAD"]).unwrap_or_default();
    roots
        .lines()
        .next()
        .map_or_else(|| git::EMPTY_TREE.to_owned(), str::to_owned)
}

fn write_report(root: &Path, report: &Report, base: &str, steps: &str) -> Result<(), String> {
    let text = format!(
        "# guardian check: what ran, and what it found. Regenerate with `guardian check`.\n\
         commit: {}\nfingerprint: {}\nbase: {base}\nresult: {}\n{steps}",
        report.commit,
        report.fingerprint,
        if report.passed { "pass" } else { "fail" },
    );
    let path = root.join(REPORT);
    let parent = path.parent().expect("the report is inside .guardian");
    std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn read_report(root: &Path) -> Option<Report> {
    parse_report(&std::fs::read_to_string(root.join(REPORT)).ok()?)
}

fn parse_report(text: &str) -> Option<Report> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::to_owned)
    };
    Some(Report {
        commit: field("commit: ")?,
        fingerprint: field("fingerprint: ")?,
        passed: text.lines().any(|line| line == "result: pass"),
    })
}

/// A hash of the commit, the diff from it, and every untracked source file: equal
/// fingerprints mean the source is exactly what was checked.
pub fn fingerprint(root: &Path) -> String {
    let mut fingerprint = Fingerprint::new();
    let head = git::head(root);
    fingerprint.update(head.as_deref().unwrap_or("none").as_bytes());
    let pathspecs = languages::PATHSPECS;
    if head.is_some() {
        let mut arguments = vec![
            "diff",
            "HEAD",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--",
        ];
        arguments.extend(pathspecs);
        fingerprint.update(git::run(root, &arguments).unwrap_or_default().as_bytes());
    }
    for path in untracked_sources(root) {
        fingerprint.update(path.as_bytes());
        fingerprint.update(&std::fs::read(root.join(&path)).unwrap_or_default());
    }
    fingerprint.hex()
}

/// Source files changed since `since`, including untracked ones.
pub fn changed_sources(root: &Path, since: &str) -> Vec<String> {
    let mut arguments = vec!["diff", "--name-only", "--no-renames", since, "--"];
    arguments.extend(languages::PATHSPECS);
    let diff = git::run(root, &arguments).unwrap_or_default();
    let mut paths: Vec<String> = diff.lines().map(str::to_owned).collect();
    paths.extend(untracked_sources(root));
    paths.retain(|path| languages::detect(path).is_some() && root.join(path).is_file());
    paths.sort();
    paths.dedup();
    paths
}

fn untracked_sources(root: &Path) -> Vec<String> {
    let mut arguments = vec!["ls-files", "-z", "--others", "--exclude-standard", "--"];
    arguments.extend(languages::PATHSPECS);
    let listed = git::run(root, &arguments).unwrap_or_default();
    listed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn reports_round_trip_through_text() {
        let text =
            "# comment\ncommit: abc123\nfingerprint: f00d\nbase: 0000\nresult: pass\ntest: pass\n";
        let report = parse_report(text).expect("a full report parses");
        assert_eq!(
            report,
            Report {
                commit: "abc123".to_owned(),
                fingerprint: "f00d".to_owned(),
                passed: true
            }
        );
        assert!(
            !parse_report("commit: a\nfingerprint: b\nresult: fail\n")
                .expect("parses")
                .passed
        );
        assert!(parse_report("result: pass\n").is_none());
    }

    /// The fingerprint changes when a source file changes, tracked or not, and not when
    /// another file does.
    #[test]
    fn fingerprints_follow_source_changes() {
        let dir = TempDir::new("fingerprint");
        dir.git(&["init", "-q"]);
        dir.write("a.zig", "const a = 1;\n");
        dir.git(&["add", "."]);
        dir.git(&["commit", "-qm", "start"]);
        let clean = fingerprint(dir.path());
        dir.write("notes.md", "unrelated\n");
        assert_eq!(fingerprint(dir.path()), clean);
        dir.write("a.zig", "const a = 2;\n");
        let edited = fingerprint(dir.path());
        assert_ne!(edited, clean);
        dir.write("b.zig", "const b = 1;\n");
        assert_ne!(fingerprint(dir.path()), edited);
        assert_eq!(changed_sources(dir.path(), "HEAD"), ["a.zig", "b.zig"]);
    }
}
