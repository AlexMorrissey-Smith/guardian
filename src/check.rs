//! `guardian check`: everything to run before calling work done, and a record that it ran.
//!
//! 1. The project's tests, in a debug build and in the safe release build that ships. For Rust,
//!    `cargo fmt --check` and Clippy too.
//! 2. Every rule on every line changed since the base, with no baseline.
//!
//! 3. The call graph, mutation testing of what changed, and fuzzing.
//!
//! These are for the build at the working directory. Another build that holds changed files in
//! a language the project wants gets its tests too, after the rest, and Rust's lints.
//!
//! It writes `REPORT`: the commit, a fingerprint of the working tree, and each step's result.
//! The base is the commit of the last check that passed, which a failed or stopped one passes
//! on; [`crate::base`] says what it is before any has. So each run covers what changed since
//! the last one that passed.
//! The Stop hook reads the report. A check that is stopped writes what it has, marked
//! `INCOMPLETE`, which is no pass.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

pub mod format;
mod kept;
mod mutants;
mod rust;
mod space;
mod zig;

use crate::base::Base;
use crate::fuzz::{Fuzzed, RUNS_DEFAULT};
use crate::git::{self, Fingerprint};
use crate::languages;
use crate::languages::rust::cargo;
use crate::lint;
use crate::mutate::unresolved;
use crate::progress::{self, Step};
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};
use crate::scope::BuildKeys;
use kept::Kept;
use mutants::Mutated;
use rust::Known;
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
    /// The commit of the last check that passed, this one's if it did.
    pub last_pass: Option<String>,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let options = parse(arguments)?;
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    if !project.git {
        return Err("check needs a git repository, to know what changed".to_owned());
    }
    let base = match options.base {
        Some(base) => base,
        None => default_base(&project.root).commit,
    };
    eprintln!("guardian: checking changes since {base}");
    let wanted = project.languages()?;
    let build_root = project.build_root(&cwd, &wanted);
    let last_pass = last_pass_or_scope(&project, &cwd)?;
    let started = std::time::Instant::now();
    let _watch = progress::Watch::begin(&project.root)?;
    let mut report = Report {
        commit: git::head(&project.root).unwrap_or_else(|| "none".to_owned()),
        fingerprint: fingerprint(&project.root, &wanted)?,
        passed: false,
        last_pass,
    };
    progress::report_to(&project.root.join(REPORT), report.header(&base));
    let checked = Checked {
        registry,
        project: &project,
        build_root: &build_root,
        base: &base,
        language: languages::language_of_build(&build_root, &wanted),
        rust: None,
        reruns_all: options.reruns_all,
    };
    // A check that was stopped may have left one.
    unresolved::settle(&project.root, false)?;
    let (main_passed, mut steps) = checked.with_rust().run()?;
    let others = other_builds(&checked, &wanted, &mut steps)?;

    let passed = main_passed && others && is_built(&project, &build_root, &wanted, &mut steps)?;
    space::keep_to_limit(&project.root, &build_root)?;
    report.passed = passed;
    unresolved::settle(&project.root, passed)?;
    // The commit and fingerprint stay those of the start: an edit made since isn't checked.
    if passed {
        report.last_pass = Some(report.commit.clone());
    }
    write_report(&project.root, &report, &base, &steps)?;
    eprintln!(
        "guardian: check {} in {}; report in {REPORT}",
        if passed { "passed" } else { "FAILED" },
        progress::shown(started.elapsed())
    );
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The commit of the last check that passed. Before the first check, says what it will cover, so
/// that a wrong setting is seen before the wait.
fn last_pass_or_scope(project: &Project, cwd: &Path) -> Result<Option<String>, String> {
    assert!(cwd.starts_with(&project.root), "check runs in the project");
    if let Some(previous) = read_report(&project.root) {
        return Ok(previous.last_pass);
    }
    let (scope, _) = crate::scope::describe(project, cwd, false)?;
    eprintln!("guardian: the first check here, so this is what it covers\n\n{scope}");
    Ok(None)
}

/// False when there is something that no build tests: then steps say they were skipped, which
/// must not look like a pass.
fn is_built(
    project: &Project,
    build_root: &Path,
    wanted: &[Language],
    steps: &mut String,
) -> Result<bool, String> {
    assert!(!steps.is_empty(), "every step said how it went");
    let Some(reason) = crate::scope::untested(project, build_root, wanted)? else {
        return Ok(true);
    };
    append(steps, format_args!("scope: fail: {reason}\n"));
    eprintln!("guardian: {reason}");
    Ok(false)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    base: Option<String>,
    /// Runs the tests of packages that are as they were when they passed, too.
    reruns_all: bool,
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    for argument in arguments {
        if argument == "--all" {
            options.reruns_all = true;
        } else if let Some(base) = argument.strip_prefix("--base=") {
            options.base = Some(base.to_owned());
        } else {
            return Err("usage: guardian check [--base=<ref>] [--all]".to_owned());
        }
    }
    assert!(options.base.is_none() || !arguments.is_empty());
    Ok(options)
}

/// What the steps of the main build are run on.
struct Checked<'a> {
    registry: &'a Registry,
    project: &'a Project,
    build_root: &'a Path,
    base: &'a str,
    language: Option<Language>,
    /// The Cargo build and what passed in it, or why there is none. None in another language.
    rust: Option<Result<(cargo::Build, Kept), String>>,
    reruns_all: bool,
}

/// The tests and the fuzzing, with their lines of the report.
struct Tested {
    passed: bool,
    fuzzed: Result<Fuzzed, String>,
    tests: String,
    fuzzing: String,
}

impl Checked<'_> {
    /// The same, with the Cargo build read, if that is what it is.
    fn with_rust(&self) -> Checked<'_> {
        let is_rust = self.language == Some(Language::Rust);
        let rust = is_rust.then(|| self.read_rust(self.build_root));
        assert_eq!(rust.is_some(), is_rust);
        Checked { rust, ..*self }
    }

    fn read_rust(&self, build_root: &Path) -> Result<(cargo::Build, Kept), String> {
        assert!(build_root.is_absolute(), "cargo runs in other folders");
        let build = cargo::prepare(&self.project.root, build_root)?;
        let kept = Kept::open(self.project, (&build, build_root), self.reruns_all);
        Ok((build, kept))
    }

    /// Runs every step, and gives whether all passed, and their lines of the report. Four lines
    /// of steps go on beside each other: each is mostly one wait after another. Clippy has one
    /// to itself, since it can build in the same folder as the tests, and then waits for cargo's
    /// lock on it until they are built; so has fuzzing, whose builds are the longest.
    fn run(&self) -> Result<(bool, String), String> {
        let _jobs = crate::jobs::Jobs::begin(self.build_root);
        let (mut tested, (linted, lints), changes, mutated) = std::thread::scope(|scope| {
            let testing = scope.spawn(|| self.test());
            let fuzzing = scope.spawn(|| self.fuzz());
            let linting = scope.spawn(|| self.lint_build());
            let changes = self.check_code();
            let mut mutated = self.mutate();
            let (passed, tests) = testing.join().expect("the test steps don't panic");
            let (fuzzed, fuzzing) = fuzzing.join().expect("the fuzz step doesn't panic");
            let tested = Tested {
                passed,
                fuzzed,
                tests,
                fuzzing,
            };
            let linted = linting.join().expect("the lint steps don't panic");
            if mutated.0 == Ok(Mutated::Failed) && tested.passed {
                // Its first test run is in the same folder as the others, and can get in their
                // way.
                eprintln!(
                    "guardian: the tests failed beside other steps; trying again by themselves"
                );
                mutated = self.mutate();
            }
            (tested, linted, changes, mutated)
        });
        let (code_passed, code) = changes?;
        let (mutated, mutants) = (mutated.0?, mutated.1);
        self.test_again(&mut tested)?;
        assert!(!code.is_empty(), "every step says how it went");
        let passed = tested.passed && tested.fuzzed == Ok(Fuzzed::Passed);
        let steps = tested.tests + &lints + &code + &mutants + &tested.fuzzing;
        Ok((
            passed && linted && code_passed && mutated == Mutated::Passed,
            steps,
        ))
    }

    fn test(&self) -> (bool, String) {
        let (project, root) = (self.project, self.build_root);
        let mut tests = String::new();
        let passed = run_tests(self.language, project, root, self.rust.as_ref(), &mut tests);
        assert!(!tests.is_empty(), "every step says how it went");
        progress::finished(0, &tests);
        (passed, tests)
    }

    fn fuzz(&self) -> (Result<Fuzzed, String>, String) {
        let mut fuzzing = String::new();
        let fuzzed = {
            let _step = Step::start("fuzz");
            self.run_fuzz(&mut fuzzing)
        };
        progress::finished(3, &fuzzing);
        (fuzzed, fuzzing)
    }

    fn run_fuzz(&self, report: &mut String) -> Result<Fuzzed, String> {
        let known = match &self.rust {
            Some(Ok((build, kept))) => Some((build, kept)),
            Some(Err(_)) | None => None,
        };
        let known = known.map(|(build, kept)| Known::of(build, kept));
        let (project, root) = (self.project, self.build_root);
        let left = known.as_ref().map(Known::left);
        let fuzzed = crate::fuzz::run(project, root, RUNS_DEFAULT, left.as_ref(), report)?;
        assert!(!report.is_empty(), "every step says how it went");
        if let (Fuzzed::Passed, Some(known), Some(left)) = (fuzzed, &known, &left) {
            known.passed(left, report);
        }
        Ok(fuzzed)
    }

    /// The language's own formatter and linter, where they are steps.
    fn lint_build(&self) -> (bool, String) {
        let mut lints = String::new();
        let passed = match &self.rust {
            Some(Ok((build, _))) => {
                let (registry, project) = (self.registry, self.project);
                rust::lints(registry, project, build, self.base, "", &mut lints)
            }
            // The tests said why there is no build.
            Some(Err(_)) | None => true,
        };
        let formatted = zig::format(self.project, self.base, &mut lints);
        let is_formatted = formatted.unwrap_or_else(|reason| {
            append(&mut lints, format_args!("zig-fmt: fail: {reason}\n"));
            false
        });
        progress::finished(1, &lints);
        (passed && is_formatted, lints)
    }

    /// guardian's rules on the changed lines, then the call graph.
    fn check_code(&self) -> Result<(bool, String), String> {
        let mut steps = String::new();
        let linted = {
            let _step = Step::start("lint-changed");
            lint_changed(self.registry, self.project, self.base, &mut steps)
        };
        progress::finished(2, &steps);
        let graphed = {
            let _step = Step::start("callgraph");
            callgraph(self.registry, self.project, self.build_root, &mut steps)
        };
        progress::finished(2, &steps);
        Ok((linted? && graphed, steps))
    }

    fn mutate(&self) -> (Result<Mutated, String>, String) {
        let _step = Step::start("mutate");
        let mut steps = String::new();
        let mutated = mutants::run(
            self.registry,
            self.project,
            self.build_root,
            self.base,
            &mut steps,
        );
        (mutated, steps)
    }

    /// A failure counts once nothing else runs that the tests could have got in the way of. An
    /// input that fails is a bug, even if another run doesn't come across it.
    fn test_again(&self, tested: &mut Tested) -> Result<(), String> {
        if !tested.passed {
            eprintln!("guardian: running the tests again by themselves");
            tested.tests.clear();
            let tests = &mut tested.tests;
            tested.passed = match &self.rust {
                Some(Ok((build, kept))) => rust::tests_again(self.project, build, kept, tests),
                rust => {
                    let (project, root) = (self.project, self.build_root);
                    run_tests(self.language, project, root, rust.as_ref(), tests)
                }
            };
        }
        if tested.fuzzed.clone()? == Fuzzed::Failed {
            eprintln!("guardian: fuzzing again by itself");
            tested.fuzzing.clear();
            let _step = Step::start("fuzz");
            tested.fuzzed = self.run_fuzz(&mut tested.fuzzing);
        }
        tested.fuzzed.clone().map(|_| ())
    }
}

/// The project's tests in both builds. A project guardian can't build is a failure, not a
/// skip, unless it has no build at all.
fn run_tests(
    language: Option<Language>,
    project: &Project,
    root: &Path,
    rust: Option<&Result<(cargo::Build, Kept), String>>,
    steps: &mut String,
) -> bool {
    match (language, rust) {
        (None, _) => {
            steps.push_str("test: skipped: no build.zig, src/root.zig or src/main.zig\n");
            true
        }
        (Some(Language::Zig), _) => {
            let passed = run_zig_tests(root, "", steps);
            passed && (zig::has_tests(project, root) || may_have_no_tests(project, "test", steps))
        }
        (Some(Language::Rust), Some(Ok((build, kept)))) => {
            rust::tests(project, build, kept, "", steps)
        }
        (Some(Language::Rust), Some(Err(reason))) => {
            append(steps, format_args!("rust-test-dev: fail: {reason}\n"));
            eprintln!("guardian: {reason}");
            false
        }
        (Some(Language::Rust), None) => {
            steps.push_str("rust-test-dev: fail: the Cargo build wasn't read\n");
            false
        }
    }
}

/// Whether a project where no test ran says that this is meant. If not, that is a step that fails:
/// a check that tested nothing is no pass.
fn may_have_no_tests(project: &Project, name: &str, steps: &mut String) -> bool {
    let is_meant = crate::config::expects_no_tests(&project.root);
    if is_meant == Ok(true) {
        return true;
    }
    let reason = is_meant.err().unwrap_or_else(|| {
        format!(
            "no test ran, so nothing was tested. A test for another target, such as wasm, doesn't \
             run here. Write one that does, or put `no_tests = true` in {}",
            crate::config::FILE
        )
    });
    eprintln!("guardian: {reason}");
    append(steps, format_args!("{name}: fail: {reason}\n"));
    assert!(steps.ends_with('\n'));
    false
}

fn run_zig_tests(root: &Path, label: &str, steps: &mut String) -> bool {
    let debug = step_name("test-debug", label);
    let mut passed = run_step(
        Language::Zig,
        root,
        &debug,
        &["zig", "build", "test"],
        steps,
    );
    let safe = step_name("test-safe", label);
    if offers_optimize(root) {
        let argv = ["zig", "build", "test", "-Doptimize=ReleaseSafe"];
        passed &= run_step(Language::Zig, root, &safe, &argv, steps);
    } else {
        // A build without `-Doptimize` picks its own modes; its test step runs whichever it
        // ships, as guardian's template runs both Debug and ReleaseSafe.
        append(
            steps,
            format_args!(
                "{safe}: skipped: the build has no -Doptimize option; its test step chooses \
                 its own modes\n"
            ),
        );
    }
    passed
}

/// A step's name, with the build it is for when that isn't the main one.
fn step_name(name: &str, label: &str) -> String {
    if label.is_empty() {
        name.to_owned()
    } else {
        format!("{name} ({label})")
    }
}

/// The name of a step's log file: its name, with what a path can't hold changed to `_`.
fn log_name(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// The builds other than `main` that hold files changed since `base`, in the project's languages.
fn changed_builds(
    project: &Project,
    base: &str,
    wanted: &[Language],
    main: Option<(&Path, Language)>,
) -> Result<Vec<(std::path::PathBuf, Language)>, String> {
    let changed = git::changed(&project.root, base, &[".".to_owned()])?;
    let mut keys = BuildKeys::default();
    let main = main.map(|(root, language)| keys.of(root, language));
    let mut builds: Vec<(std::path::PathBuf, Language)> = Vec::new();
    for path in changed.keys() {
        let Some(language) = languages::detect(path).filter(|found| wanted.contains(found)) else {
            continue;
        };
        if project.is_ignored(path)? {
            continue;
        }
        let absolute = project.root.join(path);
        let Some(folder) = absolute.parent() else {
            continue;
        };
        let root = project.build_root(folder, &[language]);
        if languages::language_of_build(&root, &[language]) != Some(language) {
            continue;
        }
        let key = keys.of(&root, language);
        if main.as_ref() != Some(&key) && !builds.contains(&key) {
            builds.push(key);
        }
    }
    assert!(builds.len() <= changed.len(), "each holds a changed file");
    assert!(main.is_none_or(|main| !builds.contains(&main)));
    Ok(builds)
}

/// Each build other than the main one that holds changed files, one after another. Each gets
/// its tests, and Rust's its lints too; the call graph, mutation testing and fuzzing are for the
/// main build only. Passes when all do.
fn other_builds(
    checked: &Checked<'_>,
    wanted: &[Language],
    steps: &mut String,
) -> Result<bool, String> {
    let project = checked.project;
    let main = checked.language;
    let main = main.map(|language| (checked.build_root, language));
    let builds = changed_builds(project, checked.base, wanted, main)?;
    let mut passed = true;
    for (root, language) in builds {
        let label = project
            .relative(&root)
            .unwrap_or_else(|| root.display().to_string());
        passed &= match language {
            Language::Zig => run_zig_tests(&root, &label, steps),
            Language::Rust => match checked.read_rust(&root) {
                Ok((build, kept)) => {
                    let tested = rust::tests(project, &build, &kept, &label, steps);
                    let (registry, base) = (checked.registry, checked.base);
                    rust::lints(registry, project, &build, base, &label, steps) && tested
                }
                Err(reason) => {
                    append(
                        steps,
                        format_args!("rust-test-dev ({label}): fail: {reason}\n"),
                    );
                    false
                }
            },
        };
    }
    Ok(passed)
}

/// True when the build takes `-Doptimize`, as `b.standardOptimizeOption` with no preferred
/// mode gives it.
fn offers_optimize(root: &Path) -> bool {
    let mut help = Command::new("zig");
    let help = crate::process::output(help.args(["build", "-h"]).current_dir(root));
    help.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("-Doptimize="))
}

fn run_step(
    language: Language,
    root: &Path,
    name: &str,
    argv: &[&str],
    steps: &mut String,
) -> bool {
    run_checked(
        language,
        root,
        name,
        argv,
        |status| status == Some(0),
        steps,
    )
}

/// Runs `argv` as a step that passes when `passes` accepts its exit status.
fn run_checked<S: AsRef<std::ffi::OsStr> + AsRef<str>>(
    language: Language,
    root: &Path,
    name: &str,
    argv: &[S],
    passes: impl Fn(Option<i32>) -> bool,
    steps: &mut String,
) -> bool {
    let shown: Vec<&str> = argv.iter().map(AsRef::as_ref).collect();
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).current_dir(root);
    let project_root = Project::containing(root).root;
    let shown = shown.join(" ");
    run_command(
        language,
        &project_root,
        name,
        &shown,
        &mut command,
        passes,
        steps,
    )
}

/// Where the whole output of the step `name` goes.
fn step_log(project_root: &Path, name: &str) -> std::path::PathBuf {
    assert!(!name.is_empty(), "every step has a name");
    let log = project_root
        .join(STEP_LOGS)
        .join(format!("{}.log", log_name(name)));
    assert!(log.starts_with(project_root));
    log
}

/// Runs a command as a step named `name`, shown as `shown`, with its output in the project's
/// step logs.
fn run_command(
    language: Language,
    project_root: &Path,
    name: &str,
    shown: &str,
    command: &mut Command,
    passes: impl Fn(Option<i32>) -> bool,
    steps: &mut String,
) -> bool {
    let _step = Step::start(&format!("{name} (`{shown}`)"));
    let log = step_log(project_root, name);
    let ended = crate::process::run_logged(command, &log, crate::process::idle_limit());
    let program = shown.split(' ').next().unwrap_or(shown);
    let (ok, detail) = match ended {
        crate::process::Ended::Exited(status) if passes(status.code()) => (true, String::new()),
        crate::process::Ended::Exited(_) => (false, failure_detail(language, &log, None)),
        crate::process::Ended::Silent(idle) => (false, failure_detail(language, &log, Some(idle))),
        crate::process::Ended::NotRun(error) => (false, format!("    {program}: {error}\n")),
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
    let new = new_file_wide(project, base)?;
    steps.push_str(&new);
    eprint!("{}{new}", rendered.text);
    Ok(passed)
}

/// A line for each file-wide exception written since `base`: one waives a rule for all the code
/// that the file will ever have, so whoever reads the report should see it.
fn new_file_wide(project: &Project, base: &str) -> Result<String, String> {
    let mut lines = String::new();
    for (path, changed) in git::changed(&project.root, base, &[".".to_owned()])? {
        if languages::detect(&path).is_none() || project.is_ignored(&path)? {
            continue;
        }
        let text = std::fs::read_to_string(project.root.join(&path))
            .map_err(|error| format!("{path}: {error}"))?;
        let header = text.lines().take(crate::finding::header_len(&text));
        for (index, line) in header.enumerate() {
            let number = index + 1;
            let in_range = |&(first, last): &(usize, usize)| (first..=last).contains(&number);
            let is_new = changed.new_file || changed.ranges.iter().any(in_range);
            let comment = line.trim_start().strip_prefix("//!").map(str::trim);
            let comment = comment.filter(|comment| is_new && names_an_exception(comment));
            if let Some(comment) = comment {
                append(
                    &mut lines,
                    format_args!("new file-wide exception: {path}:{number}: {comment}\n"),
                );
            }
        }
    }
    assert!(lines.is_empty() || lines.ends_with('\n'));
    Ok(lines)
}

/// Whether a comment starts with `<ID> exception:`.
fn names_an_exception(comment: &str) -> bool {
    assert!(!comment.contains('\n'), "it is one line");
    let id = comment.split_once(" exception:").map(|(id, _)| id);
    id.is_some_and(|id| crate::registry::id_kind(id).is_some())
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
    let outcome = match crate::callgraph::run(
        registry,
        project,
        build_root,
        crate::callgraph::StackBounds::AsConfigured,
    ) {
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

/// Why no tests can be run against these mutants, if that is so.
fn why_no_tests(
    language: Language,
    build_root: &Path,
    targets: &[crate::mutate::Target],
) -> Result<Option<&'static str>, String> {
    let files: Vec<String> = targets.iter().map(|target| target.path.clone()).collect();
    assert!(!files.is_empty(), "there is something to mutate");
    if crate::mutate::configured_command(language, build_root)?.is_some()
        || !crate::languages::test_commands(language, build_root, &files).is_empty()
    {
        return Ok(None);
    }
    Ok(Some(match language {
        Language::Zig => "no src/root.zig, src/main.zig or build.zig, so there are no tests to run",
        Language::Rust => "there are no tests to run",
    }))
}

/// The last lines of a step's output.
/// Why a step failed: the tests it names as failed, the end of its output, and where the
/// whole output is. A step stopped for silence says so, and names the tests still running.
pub fn failure_detail(
    language: Language,
    log: &Path,
    silent: Option<std::time::Duration>,
) -> String {
    let output = crate::read::log(log);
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
    text.push_str(&failure_text(language, &output));
    append(
        &mut text,
        format_args!("    full output: {}\n", log.display()),
    );
    text
}

/// The tests a run's output names as failed or hung, then the end of the output.
pub fn failure_text(language: Language, output: &str) -> String {
    let mut text = String::new();
    let failed = languages::failed_tests(language, output);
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

/// What to compare with when no base is given ([`crate::base::choose`]).
pub fn default_base(root: &Path) -> Base {
    let last_pass = read_report(root).and_then(|report| report.last_pass);
    let text = crate::read::kept(&root.join(REPORT));
    let compared = text.lines().find_map(|line| line.strip_prefix("base: "));
    crate::base::choose(root, last_pass, compared.map(str::to_owned))
}

impl Report {
    /// The lines above the result.
    fn header(&self, base: &str) -> String {
        let mut text = format!(
            "# guardian check: what ran, and what it found. Regenerate with `guardian check`.\n\
             commit: {}\nfingerprint: {}\nbase: {base}\n",
            self.commit, self.fingerprint,
        );
        if let Some(commit) = &self.last_pass {
            append(&mut text, format_args!("last pass: {commit}\n"));
        }
        text
    }
}

fn write_report(root: &Path, report: &Report, base: &str, steps: &str) -> Result<(), String> {
    let result = if report.passed { "pass" } else { "fail" };
    let text = format!("{}result: {result}\n{steps}", report.header(base));
    let path = root.join(REPORT);
    crate::mutate::replace(&path, &text).map_err(|error| format!("{}: {error}", path.display()))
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
    let commit = field("commit: ")?;
    let passed = field("result: ")? == "pass";
    Some(Report {
        fingerprint: field("fingerprint: ")?,
        passed,
        // Reports from before this field: a pass speaks for itself.
        last_pass: field("last pass: ").or_else(|| passed.then(|| commit.clone())),
        commit,
    })
}

/// A hash of every source file in these languages that git tracks or would: equal fingerprints
/// mean the source is exactly what was checked. Committing it changes nothing.
pub fn fingerprint(root: &Path, wanted: &[Language]) -> Result<String, String> {
    let mut fingerprint = Fingerprint::new();
    let listing = ["--cached", "--others", "--exclude-standard"];
    let mut paths = listed_sources(root, wanted, &listing)?;
    paths.sort();
    paths.dedup(); // One with a conflict is listed for each side.
    for (path, hash) in paths.iter().zip(git::hash_files(root, &paths)) {
        // A file that is deleted is still listed until that is committed.
        if let Some(hash) = hash {
            fingerprint.update(path.as_bytes());
            fingerprint.update(hash.as_bytes());
        }
    }
    Ok(fingerprint.hex())
}

/// Source files in these languages changed since `since`, including untracked ones.
pub fn changed_sources(
    root: &Path,
    since: &str,
    wanted: &[Language],
) -> Result<Vec<String>, String> {
    let mut arguments = vec!["diff", "--name-only", "--no-renames", since, "--"];
    arguments.extend(languages::pathspecs(wanted));
    let diff = git::run(root, &arguments)?;
    let mut paths: Vec<String> = diff.lines().map(str::to_owned).collect();
    paths.extend(listed_sources(
        root,
        wanted,
        &["--others", "--exclude-standard"],
    )?);
    paths.retain(|path| languages::detect(path).is_some() && root.join(path).is_file());
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The source files in these languages that `git ls-files` lists with these flags.
fn listed_sources(root: &Path, wanted: &[Language], flags: &[&str]) -> Result<Vec<String>, String> {
    assert!(!flags.is_empty(), "or it lists what is tracked alone");
    let mut arguments = vec!["ls-files", "-z"];
    arguments.extend(flags);
    arguments.push("--");
    arguments.extend(languages::pathspecs(wanted));
    let listed = git::run(root, &arguments)?;
    let paths = listed.split('\0').filter(|path| !path.is_empty());
    Ok(paths.map(str::to_owned).collect())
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
                passed: true,
                last_pass: Some("abc123".to_owned()),
            }
        );
        assert!(
            !parse_report("commit: a\nfingerprint: b\nresult: fail\n")
                .expect("parses")
                .passed
        );
        assert!(parse_report("result: pass\n").is_none());
        // A stopped check is no pass, and keeps the last commit that had one.
        let stopped = "commit: b\nfingerprint: c\nlast pass: a\nresult: INCOMPLETE\n\
                       test-debug: pass\n";
        let stopped = parse_report(stopped).expect("parses");
        assert!(!stopped.passed);
        assert_eq!(stopped.last_pass.as_deref(), Some("a"));
    }

    #[test]
    fn options_are_read() {
        let read = |arguments: &[&str]| {
            let arguments: Vec<String> = arguments.iter().map(|&one| one.to_owned()).collect();
            parse(&arguments)
        };
        assert_eq!(read(&[]), Ok(Options::default()));
        let both = read(&["--all", "--base=main"]).expect("both are options");
        assert!(both.reruns_all);
        assert_eq!(both.base.as_deref(), Some("main"));
        assert!(read(&["main"]).is_err());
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
        let clean = fingerprint(dir.path(), &[Language::Zig]).expect("listed");
        dir.write("notes.md", "unrelated\n");
        assert_eq!(
            fingerprint(dir.path(), &[Language::Zig]).expect("listed"),
            clean
        );
        dir.write("a.zig", "const a = 2;\n");
        let edited = fingerprint(dir.path(), &[Language::Zig]).expect("listed");
        assert_ne!(edited, clean);
        dir.git(&["commit", "-qam", "same source"]);
        assert_eq!(
            fingerprint(dir.path(), &[Language::Zig]).expect("listed"),
            edited
        );
        dir.git(&["reset", "-q", "--soft", "HEAD~1"]);
        dir.write("b.zig", "const b = 1;\n");
        assert_ne!(
            fingerprint(dir.path(), &[Language::Zig]).expect("listed"),
            edited
        );
        assert_eq!(
            changed_sources(dir.path(), "HEAD", &[Language::Zig]).expect("compared"),
            ["a.zig", "b.zig"]
        );
        // What git can't say isn't that nothing changed.
        assert!(changed_sources(dir.path(), "gone", &[Language::Zig]).is_err());
        let outside = TempDir::new("no-git");
        assert!(fingerprint(outside.path(), &[Language::Zig]).is_err());
    }
}
