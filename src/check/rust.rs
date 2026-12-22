//! `guardian check`'s steps for a Cargo build: the tests, doctests included, in `dev` and in
//! `release-safe`, then `cargo fmt --check` and Clippy. Each step's name starts `rust-`, so a
//! repository with both languages keeps Zig's names as they were.
//!
//! R3 exception: a short-lived tool, which allocates what each step needs.

use super::kept::Kept;
use super::{run_command, step_name};
use crate::languages::FuzzLeft;
use crate::languages::rust::cargo::{Build, RELEASE_SAFE, TargetKind};
use crate::languages::rust::{clippy, nextest};
use crate::process::{Ended, idle_limit, run_logged};
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};
use std::path::Path;

/// What a pass of the seeded fuzz tests is kept under.
const FUZZ_STEP: &str = "fuzz tests";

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
        let mut passed = true;
        for (name, profile) in [Some(("rust-test-dev", None)), safe].into_iter().flatten() {
            passed &= if has_nextest {
                self.nextest(name, profile, steps)
            } else {
                self.cargo_test(name, profile, steps)
            };
        }
        if has_nextest {
            passed &= self.doctests(steps);
        }
        if !workspace.has_release_safe {
            let name = step_name("rust-test-release-safe", self.label);
            append(
                steps,
                format_args!("{name}: skipped: Cargo.toml defines no {RELEASE_SAFE} profile\n"),
            );
        }
        assert!(!steps.is_empty(), "every step says how it went");
        passed
    }

    fn nextest(&self, name: &str, profile: Option<&str>, steps: &mut String) -> bool {
        // What passed under one runner is run again under the other.
        let step = format!("{} nextest", step_name(name, self.label));
        let left = self.kept.left(&step);
        if self.is_kept(name, left.as_deref(), steps) {
            return true;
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
            nextest::failures(&std::fs::read_to_string(log).unwrap_or_default())
        });
        let failed = failed.flatten();
        let chosen = failed
            .clone()
            .or_else(|| left.as_deref().map(nextest::packages));
        arguments.extend(chosen.iter().flat_map(|chosen| ["-E", chosen]));
        assert!(arguments.contains(&"--no-fail-fast"));
        let passed = self.step(name, &arguments, steps);
        if passed && failed.is_some() {
            steps.push_str("  some failed beside the other steps, and passed by themselves\n");
        }
        self.finish(&step, passed, left.as_deref(), steps)
    }

    fn cargo_test(&self, name: &str, profile: Option<&str>, steps: &mut String) -> bool {
        let step = step_name(name, self.label);
        let left = self.kept.left(&step);
        if self.is_kept(name, left.as_deref(), steps) {
            return true;
        }
        let mut arguments = vec!["test", "--no-fail-fast"];
        // Fewer packages can turn on fewer features, so a failure is tried in the whole build.
        let chosen = left.as_deref().filter(|_| !self.is_again);
        arguments.extend(self.scope(chosen));
        arguments.extend(self.build.workspace.locking());
        arguments.extend(profile.iter().flat_map(|profile| ["--profile", profile]));
        assert!(arguments.contains(&"--no-fail-fast"));
        let passed = self.step(name, &arguments, steps);
        self.finish(&step, passed, left.as_deref(), steps)
    }

    /// The doctests of the packages with a library: the others have none.
    fn doctests(&self, steps: &mut String) -> bool {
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
            return true;
        }
        let step = step_name(NAME, self.label);
        let left = self.kept.left(&step).map(|mut left| {
            left.retain(|name| libraries.contains(&name.as_str()));
            left
        });
        if self.is_kept(NAME, left.as_deref(), steps) {
            return true;
        }
        let mut arguments = vec!["test", "--doc", "--no-fail-fast"];
        arguments.extend(self.scope(left.as_deref()));
        arguments.extend(workspace.locking());
        assert!(libraries.len() <= workspace.packages.len());
        let passed = self.step(NAME, &arguments, steps);
        self.finish(&step, passed, left.as_deref(), steps)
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

    /// Keeps a pass, and says how much of the workspace it was for.
    fn finish(
        &self,
        step: &str,
        passed: bool,
        left: Option<&[String]>,
        steps: &mut String,
    ) -> bool {
        assert!(!step.is_empty(), "every step has a name");
        if passed {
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
        passed
    }

    /// A cargo command that runs tests, as a step that passes when it exits with 0. It builds
    /// where the build's place says.
    fn step(&self, name: &str, arguments: &[&str], steps: &mut String) -> bool {
        assert!(matches!(arguments.first(), Some(&("test" | "nextest"))));
        let place = &self.build.place;
        let mut command = self.build.command(place.test_target.as_deref(), arguments);
        assert!(!name.is_empty(), "every step has a name");
        run_command(
            Language::Rust,
            &self.project.root,
            &step_name(name, self.label),
            &format!("cargo {}", arguments.join(" ")),
            &mut command,
            |status| status == Some(0),
            steps,
        )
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

/// `cargo fmt --check` as a step. It covers whole packages, so what it says of files in the
/// folders in `ignore` is left out here, and fails nothing.
fn format(project: &Project, build: &Build, label: &str, steps: &mut String) -> bool {
    let mut arguments = vec!["fmt", "--check"];
    if build.workspace.is_workspace {
        arguments.push("--all");
    }
    let name = step_name("rust-fmt", label);
    let shown = format!("cargo {}", arguments.join(" "));
    let _step = crate::progress::Step::start(&format!("{name} (`{shown}`)"));
    let log = super::step_log(&project.root, &name);
    let mut command = build.command(None, &arguments);
    let failure = match run_logged(&mut command, &log, idle_limit()) {
        Ended::Exited(status) if status.success() => None,
        Ended::Exited(_) => {
            let output = std::fs::read_to_string(&log).unwrap_or_default();
            match crate::config::ignored(&project.root) {
                Ok(ignored) => unformatted(&output, |file| {
                    let path = project_path(project, build, file);
                    path.is_some_and(|path| crate::config::is_in(&ignored, &path))
                })
                .map(|kept| {
                    let text = super::failure_text(Language::Rust, &kept);
                    format!("{text}    full output: {}\n", log.display())
                }),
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
    failure.is_none()
}

/// The project-relative path of a file that a command in the build's place names in full. The
/// place can be a copy of the workspace, and a temporary folder can have two names.
fn project_path(project: &Project, build: &Build, file: &str) -> Option<String> {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let file = real(Path::new(file));
    let inside = file.strip_prefix(real(&build.place.directory)).ok()?;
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

/// `cargo fmt --check`, then Clippy. Clippy's rule findings fail the check wherever they are,
/// not only on changed lines; its suggestions are listed.
pub fn lints(
    registry: &Registry,
    project: &Project,
    build: &Build,
    label: &str,
    steps: &mut String,
) -> bool {
    let formatted = format(project, build, label, steps);
    let name = step_name("rust-clippy", label);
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
    let linted = match clippy::run(registry, project, build, log) {
        Ok(linted) => linted,
        Err(reason) => {
            append(steps, format_args!("{name}: fail: {reason}\n"));
            eprintln!("guardian: {name}: {reason}");
            return false;
        }
    };
    let rendered = report::render(registry, &linted.files, Show::Both, None);
    let clean = rendered.rules == 0;
    append(
        steps,
        format_args!(
            "{name}: {} ({} rule violation(s); {})\n",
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
