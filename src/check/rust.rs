//! `guardian check`'s steps for a Cargo build: the tests in `dev` and in `release-safe`, the
//! doctests, `cargo fmt --check` and Clippy. Each step's name starts `rust-`, so a repository
//! with both languages keeps Zig's names as they were.
//!
//! R3 exception: a short-lived tool, which allocates what each step needs.

use super::{run_command, step_name};
use crate::languages::rust::cargo::{Build, RELEASE_SAFE};
use crate::languages::rust::clippy;
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{self, Show, append};

/// The tests, in `dev`, in `release-safe` if the project defines it, and the doctests, which
/// `--all-targets` leaves out. `--no-fail-fast` runs every package's tests, so one failing
/// package hides no other's results. `label` names a build other than the main one.
pub fn tests(project: &Project, build: &Build, label: &str, steps: &mut String) -> bool {
    let workspace = &build.workspace;
    let mut dev = vec!["test", "--all-targets", "--no-fail-fast"];
    dev.extend(workspace.scope());
    dev.extend(workspace.locking());
    let mut passed = cargo_step(project, build, label, "rust-test-dev", &dev, steps);
    let safe_name = step_name("rust-test-release-safe", label);
    if workspace.has_release_safe {
        let mut safe = dev.clone();
        safe.extend(["--profile", RELEASE_SAFE]);
        passed &= cargo_step(
            project,
            build,
            label,
            "rust-test-release-safe",
            &safe,
            steps,
        );
    } else {
        append(
            steps,
            format_args!("{safe_name}: skipped: Cargo.toml defines no {RELEASE_SAFE} profile\n"),
        );
    }
    if workspace.packages.iter().any(|package| package.has_library) {
        let mut doc = vec!["test", "--doc", "--no-fail-fast"];
        doc.extend(workspace.scope());
        doc.extend(workspace.locking());
        passed &= cargo_step(project, build, label, "rust-doctest", &doc, steps);
    } else {
        let name = step_name("rust-doctest", label);
        append(
            steps,
            format_args!("{name}: skipped: no package has a library\n"),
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
        Some(&"test") => build.place.test_target.as_deref(),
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
