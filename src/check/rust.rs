//! `guardian check`'s steps for a Cargo build: the tests, doctests included, in `dev` and in
//! `release-safe`, then `cargo fmt --check` and Clippy. Each step's name starts `rust-`, so a
//! repository with both languages keeps Zig's names as they were.
//!
//! R3 exception: a short-lived tool, which allocates what each step needs.

use super::kept::Kept;
use super::{run_command, step_name};
use crate::git::{self, ChangedLines};
use crate::languages::FuzzLeft;
use crate::languages::rust::cargo::{Build, RELEASE_SAFE, TargetKind};
use crate::languages::rust::{clippy, nextest};
use crate::process::{Ended, idle_limit, run_logged};
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What a pass of the seeded fuzz tests is kept under.
const FUZZ_STEP: &str = "fuzz tests";
/// The files that say how a project is formatted.
const FORMAT_SETTINGS: [&str; 2] = ["rustfmt.toml", ".rustfmt.toml"];
/// Makes rustfmt use its defaults and no settings file.
const DEFAULT_FORMAT: [&str; 3] = ["--", "--config-path", "/dev/null"];

/// The tests, in `dev` and in `release-safe` if the project defines it: `cargo test` with no
/// target named, which runs the doctests too, and keeps out targets marked `test = false`.
/// `--all-targets` would run those, as it did cargo-fuzz's targets, each a fuzzer that never
/// ends. `--no-fail-fast` runs every package's tests, so one failing package hides no other's
/// results. Where cargo-nextest is installed it runs the tests, and `cargo test` only the
/// doctests, which nextest doesn't. Packages that are as they were when their tests passed are
/// left out. `label` names a build other than the main one.
pub fn tests(
    project: &Project,
    build: &Build,
    kept: &Kept,
    label: &str,
    steps: &mut String,
) -> bool {
    let is_again = false;
    Tests::of(project, build, kept, label, is_again).run(steps)
}

/// The main build's tests, when some failed beside the other steps: with nextest, only those.
pub fn tests_again(project: &Project, build: &Build, kept: &Kept, steps: &mut String) -> bool {
    let is_again = true;
    Tests::of(project, build, kept, "", is_again).run(steps)
}

/// How a step that runs tests ended.
#[derive(Debug, PartialEq, Eq)]
enum Ran {
    Failed,
    /// It passed, now or when its packages were last as they are.
    Tests,
    /// It ended well, but there was no test for it to run. The step, as its pass would be kept.
    Nothing(String),
}

/// How a build's tests are run.
struct Tests<'a> {
    project: &'a Project,
    build: &'a Build,
    kept: &'a Kept,
    label: &'a str,
    is_again: bool,
}

impl<'a> Tests<'a> {
    fn of(
        project: &'a Project,
        build: &'a Build,
        kept: &'a Kept,
        label: &'a str,
        is_again: bool,
    ) -> Tests<'a> {
        Tests {
            project,
            build,
            kept,
            label,
            is_again,
        }
    }

    fn run(&self, steps: &mut String) -> bool {
        let workspace = &self.build.workspace;
        let has_nextest = match nextest::is_wanted(workspace, &workspace.root) {
            Ok(is_wanted) => is_wanted,
            Err(reason) => {
                append(steps, format_args!("rust-test-dev: fail: {reason}\n"));
                eprintln!("guardian: {reason}");
                return false;
            }
        };
        let safe = workspace.has_release_safe.then_some(RELEASE_SAFE);
        let safe = safe.map(|profile| ("rust-test-release-safe", Some(profile)));
        let mut ended = Vec::new();
        for (name, profile) in [Some(("rust-test-dev", None)), safe].into_iter().flatten() {
            ended.push(if has_nextest {
                self.nextest(name, profile, steps)
            } else {
                self.cargo_test(name, profile, steps)
            });
        }
        if has_nextest {
            ended.extend(self.doctests(steps));
        }
        if !workspace.has_release_safe {
            let name = step_name("rust-test-release-safe", self.label);
            append(
                steps,
                format_args!("{name}: skipped: Cargo.toml defines no {RELEASE_SAFE} profile\n"),
            );
        }
        assert!(!steps.is_empty(), "every step says how it went");
        self.is_tested(&ended, steps)
    }

    /// Whether the steps passed, and one of them ran a test. Tests that all wait for another
    /// target would otherwise pass for good without one having run. A build other than the main
    /// one may have none.
    fn is_tested(&self, ended: &[Ran], steps: &mut String) -> bool {
        assert!(!ended.is_empty(), "the tests are always a step");
        if ended.contains(&Ran::Failed) {
            return false;
        }
        let has_tests = ended.contains(&Ran::Tests) || !self.label.is_empty();
        if !has_tests && !super::may_have_no_tests(self.project, "rust-test", steps) {
            return false;
        }
        for step in ended {
            if let Ran::Nothing(step) = step {
                assert!(!step.is_empty(), "every step has a name");
                self.kept.passed(self.build, step, None);
            }
        }
        true
    }

    fn nextest(&self, name: &str, profile: Option<&str>, steps: &mut String) -> Ran {
        // What passed under one runner is run again under the other.
        let step = format!("{} nextest", step_name(name, self.label));
        let left = self.kept.left(&step);
        if self.is_kept(name, left.as_deref(), steps) {
            return Ran::Tests;
        }
        let workspace = &self.build.workspace;
        let mut arguments = vec!["nextest", "run", "--no-tests", "pass", "--no-fail-fast"];
        arguments.extend(workspace.scope());
        arguments.extend(workspace.locking());
        arguments.extend(
            profile
                .iter()
                .flat_map(|profile| ["--cargo-profile", profile]),
        );
        let failed = self.is_again.then(|| {
            let log = super::step_log(&self.project.root, &step_name(name, self.label));
            nextest::failures(&crate::read::log(&log))
        });
        let failed = failed.flatten();
        let chosen = failed
            .clone()
            .or_else(|| left.as_deref().map(nextest::packages));
        arguments.extend(chosen.iter().flat_map(|chosen| ["-E", chosen]));
        assert!(arguments.contains(&"--no-fail-fast"));
        let ran = self.step(name, &arguments, steps);
        if ran == Ran::Tests && failed.is_some() {
            steps.push_str("  some failed beside the other steps, and passed by themselves\n");
        }
        self.finish(&step, ran, left.as_deref(), steps)
    }

    fn cargo_test(&self, name: &str, profile: Option<&str>, steps: &mut String) -> Ran {
        let step = step_name(name, self.label);
        let left = self.kept.left(&step);
        if self.is_kept(name, left.as_deref(), steps) {
            return Ran::Tests;
        }
        let mut arguments = vec!["test", "--no-fail-fast"];
        // Fewer packages can turn on fewer features, so a failure is tried in the whole build.
        let chosen = left.as_deref().filter(|_| !self.is_again);
        arguments.extend(self.scope(chosen));
        arguments.extend(self.build.workspace.locking());
        arguments.extend(profile.iter().flat_map(|profile| ["--profile", profile]));
        assert!(arguments.contains(&"--no-fail-fast"));
        let ran = self.step(name, &arguments, steps);
        self.finish(&step, ran, left.as_deref(), steps)
    }

    /// The doctests of the packages with a library: the others have none. None without one.
    fn doctests(&self, steps: &mut String) -> Option<Ran> {
        const NAME: &str = "rust-doctest";
        let workspace = &self.build.workspace;
        let packages = workspace.packages.iter();
        let libraries: Vec<&str> = packages
            .filter(|package| {
                let mut targets = package.targets.iter();
                targets.any(|target| target.kind == TargetKind::Library)
            })
            .map(|package| package.name.as_str())
            .collect();
        if libraries.is_empty() {
            return None;
        }
        let step = step_name(NAME, self.label);
        let left = self.kept.left(&step).map(|mut left| {
            left.retain(|name| libraries.contains(&name.as_str()));
            left
        });
        if self.is_kept(NAME, left.as_deref(), steps) {
            return Some(Ran::Tests);
        }
        let mut arguments = vec!["test", "--doc", "--no-fail-fast"];
        arguments.extend(self.scope(left.as_deref()));
        arguments.extend(workspace.locking());
        assert!(libraries.len() <= workspace.packages.len());
        let ran = self.step(NAME, &arguments, steps);
        Some(self.finish(&step, ran, left.as_deref(), steps))
    }

    /// What selects these packages for cargo, or the whole workspace.
    fn scope<'b>(&self, chosen: Option<&'b [String]>) -> Vec<&'b str> {
        let workspace = &self.build.workspace;
        match chosen {
            Some(packages) if workspace.is_workspace => {
                assert!(!packages.is_empty(), "with none, cargo tests the default");
                let each = packages.iter();
                let words: Vec<&str> = each.flat_map(|name| ["-p", name.as_str()]).collect();
                assert_eq!(words.len(), packages.len() * 2);
                words
            }
            Some(_) | None => workspace.scope().to_vec(),
        }
    }

    /// Says so when no package is left to run for.
    fn is_kept(&self, name: &str, left: Option<&[String]>, steps: &mut String) -> bool {
        assert!(!name.is_empty(), "every step has a name");
        if left.is_none_or(|left| !left.is_empty()) {
            return false;
        }
        let name = step_name(name, self.label);
        let line = format!("{name}: pass (kept: nothing it runs changed since it passed)\n");
        steps.push_str(&line);
        assert!(steps.ends_with('\n'));
        true
    }

    /// Keeps a pass, and says how much of the workspace it was for. With no test in the whole
    /// of it, whether that is a pass depends on the other steps. When only some packages were
    /// left, the rest were kept, so a test did run.
    fn finish(&self, step: &str, ran: Ran, left: Option<&[String]>, steps: &mut String) -> Ran {
        assert!(!step.is_empty(), "every step has a name");
        let ran = match ran {
            Ran::Nothing(_) if left.is_some() => Ran::Tests,
            Ran::Nothing(_) => return Ran::Nothing(step.to_owned()),
            Ran::Tests | Ran::Failed => ran,
        };
        if ran == Ran::Tests {
            self.kept.passed(self.build, step, left);
        }
        if let Some(left) = left {
            let all = self.build.workspace.packages.len();
            assert!(left.len() < all, "or it would have run for all");
            append(
                steps,
                format_args!(
                    "  for {} of {all} packages; the others are as they were when they passed\n",
                    left.len()
                ),
            );
        }
        ran
    }

    /// A cargo command that runs tests, as a step that passes when it exits with 0. It builds
    /// where the build's place says.
    fn step(&self, name: &str, arguments: &[&str], steps: &mut String) -> Ran {
        assert!(matches!(arguments.first(), Some(&("test" | "nextest"))));
        let place = &self.build.place;
        let mut command = self.build.command(place.test_target.as_deref(), arguments);
        assert!(!name.is_empty(), "every step has a name");
        let step = step_name(name, self.label);
        let length_before = steps.len();
        let passed = run_command(
            Language::Rust,
            &self.project.root,
            &step,
            &format!("cargo {}", arguments.join(" ")),
            &mut command,
            |status| status == Some(0),
            steps,
        );
        if !passed {
            return Ran::Failed;
        }
        let log = super::step_log(&self.project.root, &step);
        if !nextest::ran_nothing(&crate::read::log(&log)) {
            return Ran::Tests;
        }
        steps.truncate(length_before);
        append(
            steps,
            format_args!("{step}: none (there was no test to run)\n"),
        );
        Ran::Nothing(step)
    }
}

/// What is known of a build's fuzz tests and targets.
pub struct Known<'a> {
    build: &'a Build,
    kept: &'a Kept,
}

impl<'a> Known<'a> {
    pub fn of(build: &'a Build, kept: &'a Kept) -> Known<'a> {
        Known { build, kept }
    }

    /// What there is to fuzz that changed since it passed.
    pub fn left(&self) -> FuzzLeft {
        FuzzLeft {
            packages: self.kept.left(FUZZ_STEP),
            has_targets: self.kept.has_targets_left(),
        }
    }

    /// Keeps a pass of what was `left`, unless some of it couldn't be run.
    pub fn passed(&self, left: &FuzzLeft, report: &str) {
        assert!(!report.is_empty(), "every step says how it went");
        assert!(
            !FUZZ_STEP.is_empty(),
            "a pass is kept under its step's name"
        );
        if report.contains("skipped") {
            return;
        }
        self.kept
            .passed(self.build, FUZZ_STEP, left.packages.as_deref());
        if left.has_targets {
            self.kept.targets_passed(self.build);
        }
    }
}

/// `cargo fmt --check` as a step, asked only of what changed, as `zig fmt` is: a project that
/// never ran it isn't held to it at once. It covers whole packages, so what it says of other
/// files, and of those in the folders in `ignore`, is left out here.
pub fn format(
    project: &Project,
    build: &Build,
    changed: &BTreeMap<String, ChangedLines>,
    label: &str,
    steps: &mut String,
) -> Result<bool, String> {
    let mut arguments = vec!["fmt", "--check"];
    if build.workspace.is_workspace {
        arguments.push("--all");
    }
    let has_settings = has_format_settings(project)?;
    if !has_settings {
        // rustfmt would take the user's own from their home folder, and each user has others.
        arguments.extend(DEFAULT_FORMAT);
    }
    let name = step_name("rust-fmt", label);
    let shown = format!("cargo {}", arguments.join(" "));
    let _step = crate::progress::Step::start(&format!("{name} (`{shown}`)"));
    let log = super::step_log(&project.root, &name);
    let mut command = build.command(None, &arguments);
    let failure = match run_logged(&mut command, &log, idle_limit()) {
        Ended::Exited(status) if status.success() => None,
        Ended::Exited(_) => {
            let output = crate::read::log(&log);
            let path_of = |file: &str| project_path(project, build, file);
            match crate::config::ignored(&project.root) {
                Ok(ignored) => unformatted(&output, |file| {
                    path_of(file).is_some_and(|path| {
                        !changed.contains_key(&path) || crate::config::is_in(&ignored, &path)
                    })
                })
                .map(|kept| unformatted_text(&kept, path_of, has_settings, &log)),
                Err(error) => Some(format!("    {error}\n")),
            }
        }
        Ended::Silent(idle) => Some(super::failure_detail(Language::Rust, &log, Some(idle))),
        Ended::NotRun(error) => Some(format!("    cargo: {error}\n")),
    };
    let result = if failure.is_none() { "pass" } else { "fail" };
    append(steps, format_args!("{name}: {result}\n"));
    let detail = failure.as_deref().unwrap_or_default();
    steps.push_str(detail);
    eprint!("{detail}");
    Ok(failure.is_none())
}

/// The same, where what stops it from running fails the step.
fn is_formatted(
    project: &Project,
    build: &Build,
    changed: &BTreeMap<String, ChangedLines>,
    label: &str,
    steps: &mut String,
) -> bool {
    let formatted = format(project, build, changed, label, steps);
    formatted.unwrap_or_else(|reason| {
        let name = step_name("rust-fmt", label);
        append(steps, format_args!("{name}: fail: {reason}\n"));
        false
    })
}

/// Whether the project says how it is formatted.
fn has_format_settings(project: &Project) -> Result<bool, String> {
    let files = project.files()?;
    let is_settings = |path: &str| {
        let name = Path::new(path).file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| FORMAT_SETTINGS.contains(&name))
    };
    assert!(is_settings(FORMAT_SETTINGS[0]));
    // Git may ignore one at the root.
    let mut at_root = FORMAT_SETTINGS
        .map(|name| project.root.join(name))
        .into_iter();
    Ok(files.iter().any(|path| is_settings(path)) || at_root.any(|path| path.is_file()))
}

/// What the step says of `output`, which is only of files that count: which they are and what
/// fixes them, then the start of the differences.
fn unformatted_text(
    output: &str,
    path_of: impl Fn(&str) -> Option<String>,
    has_settings: bool,
    log: &Path,
) -> String {
    let files = output.lines().filter_map(unformatted_file);
    let files: BTreeSet<String> = files
        .map(|file| path_of(file).unwrap_or_else(|| file.to_owned()))
        .collect();
    let mut text = String::new();
    if files.is_empty() {
        text = super::failure_text(Language::Rust, output); // It is an error, not a difference.
    } else {
        let files: Vec<String> = files.into_iter().collect();
        let count = files.len();
        let named = files.join(" ");
        append(
            &mut text,
            format_args!("    {count} changed file(s) to format: {named}\n"),
        );
        text.push_str(if has_settings {
            "    `cargo fmt` fixes layout\n"
        } else {
            "    `cargo fmt -- --config-path /dev/null` fixes layout. The project has no \
             `rustfmt.toml`, so\n    rustfmt's defaults count, not your own settings; with an \
             empty one, plain `cargo fmt` agrees\n"
        });
        for line in output.lines().take(super::failures::TAIL_LINES_MAX) {
            append(&mut text, format_args!("    {line}\n"));
        }
    }
    append(
        &mut text,
        format_args!("    full output: {}\n", log.display()),
    );
    assert!(text.lines().count() > 1, "it says more than where to look");
    text
}

/// The project-relative path of a file that a command in the build's place names in full. The
/// place can be a copy of the workspace, and a temporary folder can have two names.
fn project_path(project: &Project, build: &Build, file: &str) -> Option<String> {
    let file = crate::read::canonical(Path::new(file));
    let place = crate::read::canonical(&build.place.directory);
    let inside = file.strip_prefix(place).ok()?;
    project.relative(&build.workspace.root.join(inside))
}

/// What a failed `cargo fmt --check` printed, without the files that are left out. None when
/// those are all it failed for. Each difference starts with a line that names its file, and
/// goes on with lines that start with a space, `+` or `-`; anything else is about no such file.
fn unformatted(output: &str, is_left_out: impl Fn(&str) -> bool) -> Option<String> {
    let mut kept = String::new();
    let mut has_left_out = false;
    let mut is_in_left_out = false;
    for line in output.lines() {
        if let Some(file) = unformatted_file(line) {
            is_in_left_out = is_left_out(file);
            has_left_out |= is_in_left_out;
        } else if !line.is_empty() && !line.starts_with([' ', '+', '-']) {
            is_in_left_out = false;
        }
        if !is_in_left_out {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    assert!(has_left_out || kept.lines().eq(output.lines()));
    // rustfmt warns of settings it doesn't know, and goes on.
    let is_explained = kept.lines().all(|line| {
        line.trim().is_empty() || line.starts_with("Warning:") || line.starts_with("warning:")
    });
    (!has_left_out || !is_explained).then_some(kept)
}

/// The file in a line of rustfmt's that starts what it says of one: `Diff in <file>:<line>:`, or
/// `Incorrect newline style in <file>`.
fn unformatted_file(line: &str) -> Option<&str> {
    if let Some(file) = line.strip_prefix("Incorrect newline style in ") {
        return Some(file);
    }
    let place = line.strip_prefix("Diff in ")?.strip_suffix(':')?;
    let (file, number) = place.rsplit_once(':')?;
    number.parse::<u32>().is_ok().then_some(file)
}

/// `cargo fmt --check`, then Clippy. At guardian's levels, Clippy's rule findings fail the check
/// on lines changed since `base`; at the project's own, wherever they are. Its suggestions are
/// listed.
pub fn lints(
    registry: &Registry,
    project: &Project,
    build: &Build,
    base: &str,
    label: &str,
    steps: &mut String,
) -> bool {
    let name = step_name("rust-clippy", label);
    let changed = match git::changed(&project.root, base, &[".".to_owned()]) {
        Ok(changed) => changed,
        Err(reason) => {
            append(steps, format_args!("{name}: fail: {reason}\n"));
            return false;
        }
    };
    let formatted = is_formatted(project, build, &changed, label, steps);
    let _step = crate::progress::Step::start(&name);
    let log = |number: usize| {
        let suffix = if number == 0 {
            String::new()
        } else {
            format!("-{}", number + 1)
        };
        project
            .root
            .join(super::STEP_LOGS)
            .join(format!("{}{suffix}.log", super::log_name(&name)))
    };
    let linted = match clippy::run(registry, project, build, &changed, log) {
        Ok(linted) => linted,
        Err(reason) => {
            append(steps, format_args!("{name}: fail: {reason}\n"));
            eprintln!("guardian: {name}: {reason}");
            return false;
        }
    };
    let rendered = report::render(registry, &linted.files, Show::Both, None);
    let clean = rendered.rules == 0;
    let older = match linted.unchanged {
        0 => String::new(),
        count => format!("; {count} more on lines that didn't change don't count"),
    };
    append(
        steps,
        format_args!(
            "{name}: {} ({} rule violation(s); {}{older})\n",
            if clean { "pass" } else { "fail" },
            rendered.rules,
            linted.levels
        ),
    );
    steps.push_str(&rendered.text);
    eprint!("{}", rendered.text);
    formatted && clean
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Differences in a file that is left out go, with their lines, and an error after one stays.
    #[test]
    fn formatting_leaves_files_out() {
        let made = "Diff in /p/made/a.rs:1:\n-x\n+y\n \n\n";
        let own = "Diff in /p/src/a.rs:20:\n-x\n+y\n\n";
        let newline = "Incorrect newline style in /p/made/b.rs\n";
        let warning = "Warning: can't set `a = b`\n";
        let error = "error: expected item\n --> /p/src/b.rs:1:1\n";
        let kept =
            |parts: &[&str]| unformatted(&parts.concat(), |file| file.starts_with("/p/made/"));
        assert_eq!(kept(&[warning, made, newline, made]), None);
        assert_eq!(kept(&[made, own, made]).as_deref(), Some(own));
        assert_eq!(kept(&[made, error]).as_deref(), Some(error));
        // It failed, and says nothing of why.
        assert_eq!(kept(&[warning]).as_deref(), Some(warning));
        assert_eq!(kept(&[]).as_deref(), Some(""));
    }
}
