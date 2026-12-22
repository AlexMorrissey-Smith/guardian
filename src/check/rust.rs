//! `guardian check`'s steps for a Cargo build: the tests, doctests included, in `dev` and in
//! `release-safe`, then `cargo fmt --check` and Clippy. Each step's name starts `rust-`, so a
//! repository with both languages keeps Zig's names as they were.
//!
//! R3 exception: a short-lived tool, which allocates what each step needs.

use super::{run_command, step_name};
use crate::languages::rust::cargo::{Build, RELEASE_SAFE, TargetKind};
use crate::languages::rust::{clippy, nextest};
use crate::process::{Ended, idle_limit, run_logged};
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};
use std::path::Path;

/// The tests, in `dev` and in `release-safe` if the project defines it: `cargo test` with no
/// target named, which runs the doctests too, and keeps out targets marked `test = false`.
/// `--all-targets` would run those, as it did cargo-fuzz's targets, each a fuzzer that never
/// ends. `--no-fail-fast` runs every package's tests, so one failing package hides no other's
/// results. A project set up for cargo-nextest has it run the tests, and `cargo test` only the
/// doctests, which nextest doesn't. `label` names a build other than the main one.
pub fn tests(project: &Project, build: &Build, label: &str, steps: &mut String) -> bool {
    run_tests(project, build, label, false, steps)
}

/// The main build's tests, when some failed beside the other steps: with nextest, only those.
pub fn tests_again(project: &Project, build: &Build, steps: &mut String) -> bool {
    run_tests(project, build, "", true, steps)
}

fn run_tests(
    project: &Project,
    build: &Build,
    label: &str,
    is_again: bool,
    steps: &mut String,
) -> bool {
    let workspace = &build.workspace;
    let has_nextest = nextest::is_wanted(workspace);
    let mut shared = vec!["--no-fail-fast"];
    shared.extend(workspace.scope());
    shared.extend(workspace.locking());
    let mut run = |name: &str, profile: Option<&str>| {
        let mut arguments = if has_nextest {
            vec!["nextest", "run", "--no-tests", "pass"]
        } else {
            vec!["test"]
        };
        arguments.extend(&shared);
        let option = if has_nextest {
            "--cargo-profile"
        } else {
            "--profile"
        };
        arguments.extend(profile.into_iter().flat_map(|profile| [option, profile]));
        let failed = if is_again && has_nextest {
            let log = super::step_log(&project.root, &step_name(name, label));
            nextest::failures(&std::fs::read_to_string(log).unwrap_or_default())
        } else {
            None
        };
        arguments.extend(failed.iter().flat_map(|failed| ["-E", failed]));
        let passed = cargo_step(project, build, label, name, &arguments, steps);
        if passed && failed.is_some() {
            steps.push_str("  some failed beside the other steps, and passed by themselves\n");
        }
        passed
    };
    let mut passed = run("rust-test-dev", None);
    if workspace.has_release_safe {
        passed &= run("rust-test-release-safe", Some(RELEASE_SAFE));
    }
    let mut targets = workspace.packages.iter().flat_map(|one| &one.targets);
    if has_nextest && targets.any(|target| target.kind == TargetKind::Library) {
        let mut doctests = vec!["test", "--doc"];
        doctests.extend(&shared);
        passed &= cargo_step(project, build, label, "rust-doctest", &doctests, steps);
    }
    if !workspace.has_release_safe {
        let safe_name = step_name("rust-test-release-safe", label);
        append(
            steps,
            format_args!("{safe_name}: skipped: Cargo.toml defines no {RELEASE_SAFE} profile\n"),
        );
    }
    passed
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

/// A cargo command that runs tests, as a step that passes when it exits with 0. It builds where
/// the build's place says.
fn cargo_step(
    project: &Project,
    build: &Build,
    label: &str,
    name: &str,
    arguments: &[&str],
    steps: &mut String,
) -> bool {
    assert!(matches!(arguments.first(), Some(&("test" | "nextest"))));
    let mut command = build.command(build.place.test_target.as_deref(), arguments);
    let shown = format!("cargo {}", arguments.join(" "));
    run_command(
        Language::Rust,
        &project.root,
        &step_name(name, label),
        &shown,
        &mut command,
        |status| status == Some(0),
        steps,
    )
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
