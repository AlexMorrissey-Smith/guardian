//! `guardian check`'s steps for a Cargo build: the tests, doctests included, in `dev` and in
//! `release-safe`, then `cargo fmt --check` and Clippy. Each step's name starts `rust-`, so a
//! repository with both languages keeps Zig's names as they were.
//!
//! R3 exception: a short-lived tool, which allocates what each step needs.

use super::{run_command, step_name};
use crate::languages::rust::cargo::{Build, RELEASE_SAFE, TargetKind};
use crate::languages::rust::{clippy, nextest};
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};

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

/// `cargo fmt --check`, then Clippy. Clippy's rule findings fail the check wherever they are,
/// not only on changed lines; its suggestions are listed.
pub fn lints(
    registry: &Registry,
    project: &Project,
    build: &Build,
    label: &str,
    steps: &mut String,
) -> bool {
    let mut format = vec!["fmt", "--check"];
    if build.workspace.is_workspace {
        format.push("--all");
    }
    let formatted = cargo_step(project, build, label, "rust-fmt", &format, steps);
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

/// A cargo command as a step that passes when it exits with 0. The tests build where the
/// build's place says; formatting builds nothing.
fn cargo_step(
    project: &Project,
    build: &Build,
    label: &str,
    name: &str,
    arguments: &[&str],
    steps: &mut String,
) -> bool {
    let target = match arguments.first() {
        Some(&("test" | "nextest")) => build.place.test_target.as_deref(),
        _ => None,
    };
    let mut command = build.command(target, arguments);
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
