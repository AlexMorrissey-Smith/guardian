//! Fuzzing: runs the project's fuzz tests for many inputs, when it has any. Plain test runs
//! try only a few, so `check` runs them here for longer.

use crate::languages;
use crate::project::Project;
use crate::report::append;
use std::path::Path;
use std::process::{Command, ExitCode};

/// Inputs per fuzz test, in `check` and by default.
pub const RUNS_DEFAULT: u64 = 100_000;
/// The last lines of a failing run's output that are kept.
const FAILURE_LINES_MAX: usize = 40;

pub fn command(arguments: &[String]) -> Result<ExitCode, String> {
    let runs = match arguments {
        [] => RUNS_DEFAULT,
        [flag, count] if flag == "--runs" => {
            count.parse().map_err(|error| format!("--runs: {error}"))?
        }
        _ => return Err("usage: guardian fuzz [--runs <n>]".to_owned()),
    };
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    let mut report = String::new();
    let passed = run(&project, &project.build_root(&cwd), runs, &mut report)?;
    print!("{report}");
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Runs the fuzz tests under `build_root`, if there are any, and records the outcome.
pub fn run(
    project: &Project,
    build_root: &Path,
    runs: u64,
    report: &mut String,
) -> Result<bool, String> {
    let language = match languages::language_for(build_root, languages::Step::Fuzzing) {
        Ok(language) => language,
        Err(reason) => {
            append(report, format_args!("fuzz: skipped: {reason}\n"));
            return Ok(true);
        }
    };
    let prefix = project
        .relative(build_root)
        .unwrap_or_else(|| ".".to_owned());
    let texts: Vec<String> = project
        .sources(&[prefix])?
        .iter()
        .filter_map(|path| std::fs::read_to_string(project.root.join(path)).ok())
        .collect();
    let commands = languages::fuzz_commands(language, build_root, &texts, runs);
    if commands.is_empty() {
        report.push_str("fuzz: none (no fuzz tests)\n");
        return Ok(true);
    }
    let mut passed = true;
    for command in &commands {
        passed &= run_one(build_root, &command.name, &command.argv, runs, report)?;
    }
    Ok(passed)
}

/// Runs one fuzz command and records it as `fuzz [<name>] <runs> runs: pass` or `fail`, with
/// the end of its output on failure. `FUZZ_RUNS` tells seeded fuzz tests how many inputs to
/// try; commands that take the count as a flag ignore it.
fn run_one(
    build_root: &Path,
    name: &str,
    argv: &[String],
    runs: u64,
    report: &mut String,
) -> Result<bool, String> {
    eprintln!("guardian: {}", argv.join(" "));
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .env("FUZZ_RUNS", runs.to_string())
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("{}: {error}", argv[0]))?;
    let passed = output.status.success();
    let label = if name.is_empty() {
        String::new()
    } else {
        format!("{name} ")
    };
    let outcome = if passed { "pass" } else { "fail" };
    append(report, format_args!("fuzz {label}{runs} runs: {outcome}\n"));
    if !passed {
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        let lines: Vec<&str> = text.lines().collect();
        for line in &lines[lines.len().saturating_sub(FAILURE_LINES_MAX)..] {
            append(report, format_args!("    {line}\n"));
        }
    }
    Ok(passed)
}
