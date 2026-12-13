//! The project's checks, run as `cargo xtask <command>` (an alias in .cargo/config.toml).
//!
//!   test             fmt, Clippy, tests in `dev` and `release-safe`, then tidy. All must pass.
//!   tidy [...]       Per-file rules; `--advice` adds suggestions, including Clippy's;
//!                    `--changed[=ref]` checks only lines changed since `ref`.
//!   mutate <file>    Mutation testing with cargo-mutants: finds behavior no test checks.
//!   check [...]      Everything before done: test, changed lines, mutate, fuzz; writes a
//!                    report to target/check-report.txt. `--stop` is the Claude Stop hook.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: command plumbing; each step's result is checked and reported.

mod changed;
mod check;
mod errors;
mod lint;
mod tidy;

#[cfg(test)]
mod template_tests;

use std::fmt;
use std::process::{Command, ExitCode};

/// Clippy lints that `tidy --advice` adds as suggestions, with the rule each protects.
const ADVICE_LINTS: [(&str, &str); 4] = [
    ("clippy::integer_division", "S5"),
    ("clippy::print_stdout", "S13"),
    ("clippy::print_stderr", "S13"),
    ("clippy::indexing_slicing", "S14"),
];

#[derive(Debug)]
pub enum Failure {
    Usage(String),
    Io(std::io::Error),
    Parse {
        path: String,
        line: usize,
        message: String,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Usage(message) => write!(formatter, "{message}"),
            Failure::Io(error) => write!(formatter, "{error}"),
            Failure::Parse {
                path,
                line,
                message,
            } => write!(formatter, "{path}:{line}: {message}"),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Failure::Io(error)
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.first().map(String::as_str) {
        Some("test") => run_test(),
        Some("tidy") => run_tidy(&arguments[1..]),
        Some("mutate") => run_mutate(&arguments[1..]),
        Some("check") => check::run(&arguments[1..]),
        _ => Err(Failure::Usage(
            "usage: cargo xtask test | tidy [--advice] | mutate <file> | check".into(),
        )),
    };
    match result {
        Ok(code) => code,
        Err(failure) => {
            eprintln!("xtask: {failure}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn cargo(arguments: &[&str]) -> Command {
    let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    command.args(arguments);
    command
}

/// R10: every check, every time. Runs them all, then fails if any failed.
pub(crate) fn run_test() -> Result<ExitCode, Failure> {
    let steps: [(&str, &[&str]); 4] = [
        ("fmt", &["fmt", "--all", "--check"]),
        (
            "clippy",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ),
        ("test dev", &["test", "--workspace"]),
        (
            "test release-safe",
            &["test", "--workspace", "--profile", "release-safe"],
        ),
    ];
    let mut failed: Vec<&str> = Vec::new();
    for (name, arguments) in steps {
        eprintln!("xtask: {name}");
        if !cargo(arguments).status()?.success() {
            failed.push(name);
        }
    }
    if std::path::Path::new(STARTER_DIRECTORY).is_dir() {
        eprintln!("xtask: fmt starter");
        if !check_starter_format()? {
            failed.push("fmt starter");
        }
    }
    eprintln!("xtask: tidy");
    if tidy::run(&[])? != ExitCode::SUCCESS {
        failed.push("tidy");
    }
    if failed.is_empty() {
        eprintln!("xtask: all checks passed");
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!("xtask: failed: {}", failed.join(", "));
    Ok(ExitCode::FAILURE)
}

/// The template `init --rust` copies, in the template repository only. It is outside the
/// workspace, so `cargo fmt --all` doesn't reach it.
const STARTER_DIRECTORY: &str = "starter";

fn check_starter_format() -> Result<bool, Failure> {
    let mut files = Vec::new();
    for directory in ["starter/src", "starter/tests"] {
        for entry in std::fs::read_dir(directory)? {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    let mut command = Command::new("rustfmt");
    command.args([
        "--edition",
        "2024",
        "--check",
        "--config-path",
        "rustfmt.toml",
    ]);
    Ok(command.args(&files).status()?.success())
}

fn run_tidy(arguments: &[String]) -> Result<ExitCode, Failure> {
    let code = tidy::run(arguments)?;
    if arguments.first().is_some_and(|flag| flag == "--advice") {
        eprintln!("xtask: Clippy suggestions ({}):", advice_ids());
        // The tools print by design, so they're left out.
        let mut command = cargo(&[
            "clippy",
            "--workspace",
            "--exclude",
            "xtask",
            "--all-targets",
        ]);
        command.arg("--");
        for (lint, _) in ADVICE_LINTS {
            command.args(["-W", lint]);
        }
        command.status()?; // Advice never fails the run.
    }
    Ok(code)
}

fn advice_ids() -> String {
    let pairs: Vec<String> = ADVICE_LINTS
        .iter()
        .map(|(lint, id)| format!("{id} {lint}"))
        .collect();
    pairs.join(", ")
}

/// S15: changes each operator and constant in turn; a change no test notices is reported.
fn run_mutate(arguments: &[String]) -> Result<ExitCode, Failure> {
    let [file, rest @ ..] = arguments else {
        return Err(Failure::Usage(
            "usage: cargo xtask mutate <file> [cargo-mutants args]".into(),
        ));
    };
    let installed = cargo(&["mutants", "--version"])
        .output()
        .is_ok_and(|out| out.status.success());
    if !installed {
        return Err(Failure::Usage(
            "needs cargo-mutants: cargo install --locked cargo-mutants".into(),
        ));
    }
    // cargo-mutants doesn't mutate inside macros, so assertions and tests are left alone.
    let mut command = cargo(&["mutants", "--file", file]);
    command.args(rest);
    let succeeded = command.status()?.success();
    Ok(if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
