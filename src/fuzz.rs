//! Fuzzing: runs the project's fuzz tests for many inputs, when it has any. Plain test runs
//! try only a few, so `check` runs them here for longer.

use crate::languages;
use crate::project::Project;
use crate::report::append;
use std::path::Path;
use std::process::{Command, ExitCode};

/// Inputs per fuzz test, in `check` and by default.
pub const RUNS_DEFAULT: u64 = 100_000;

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
    let _watch = crate::progress::Watch::begin(&project.root)?;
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
    let files: Vec<(std::path::PathBuf, String)> = project
        .sources(&[prefix])?
        .iter()
        .map(|path| project.root.join(path))
        .filter_map(|path| std::fs::read_to_string(&path).ok().map(|text| (path, text)))
        .collect();
    let configured = crate::config::test_command(build_root, "fuzz")?;
    let commands = languages::fuzz_commands(language, configured, &files, runs);
    if commands.is_empty() {
        report.push_str("fuzz: none (no fuzz tests)\n");
        return Ok(true);
    }
    let mut passed = true;
    for command in &commands {
        passed &= run_one(build_root, &command.argv, runs, report)?;
    }
    Ok(passed)
}

/// Runs one fuzz command and records it as `fuzz <runs> runs: pass` or `fail`, with the end
/// of its output on failure. `FUZZ_RUNS` tells seeded fuzz tests how many inputs to try;
/// `zig build test --fuzz` takes the count as a flag and ignores it.
fn run_one(
    build_root: &Path,
    argv: &[String],
    runs: u64,
    report: &mut String,
) -> Result<bool, String> {
    eprintln!("guardian: {}", argv.join(" "));
    let log = crate::project::Project::containing(build_root)
        .root
        .join(crate::check::STEP_LOGS)
        .join("fuzz.log");
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env("FUZZ_RUNS", runs.to_string())
        .current_dir(build_root);
    let ended = crate::process::run_logged(&mut command, &log, crate::process::idle_limit());
    let (passed, detail) = match ended {
        crate::process::Ended::Exited(status) if status.success() => (true, String::new()),
        crate::process::Ended::Exited(_) => (false, crate::check::failure_detail(&log, None)),
        crate::process::Ended::Silent(idle) => {
            (false, crate::check::failure_detail(&log, Some(idle)))
        }
        crate::process::Ended::NotRun(error) => return Err(format!("{}: {error}", argv[0])),
    };
    let outcome = if passed { "pass" } else { "fail" };
    append(report, format_args!("fuzz {runs} runs: {outcome}\n"));
    report.push_str(&detail);
    Ok(passed)
}
