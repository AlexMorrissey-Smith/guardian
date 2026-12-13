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
    let Some(command) = languages::fuzz_command(language, &texts, runs) else {
        report.push_str("fuzz: none (no fuzz tests)\n");
        return Ok(true);
    };
    eprintln!("guardian: {}", command.join(" "));
    let output = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("{}: {error}", command[0]))?;
    let passed = output.status.success();
    append(
        report,
        format_args!(
            "fuzz {runs} runs: {}\n",
            if passed { "pass" } else { "fail" }
        ),
    );
    if !passed {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        for line in &lines[lines.len().saturating_sub(FAILURE_LINES_MAX)..] {
            append(report, format_args!("    {line}\n"));
        }
    }
    Ok(passed)
}
