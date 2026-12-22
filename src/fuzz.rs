//! Fuzzing: runs the project's fuzz tests for many inputs, when it has any. Plain test runs
//! try only a few, so `check` runs them here for longer.
//!
//! Rust's are seeded tests and cargo-fuzz's targets: `languages::rust::fuzz` says how each runs.
//!
//! `zig build test --fuzz` ends with success even when an input fails, so the output decides.
//! Zig saves one failing input in its cache, where the next overwrites it. Each is copied to
//! `.guardian/fuzz/` under a name of its own, and mentioned until it is removed. Zig can't be
//! told to try an input first, but a fuzz test's `corpus` option can hold it, and then every
//! plain test run tries it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::languages;
use crate::project::Project;
use crate::registry::Language;
use crate::report::append;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Inputs per fuzz test, in `check` and by default.
pub const RUNS_DEFAULT: u64 = 100_000;
/// Failing inputs, kept under the project's root.
const KEPT: &str = ".guardian/fuzz";

/// How the fuzz tests ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fuzzed {
    Passed,
    /// The step failed with no failing input, such as by not compiling.
    Failed,
    /// Some input fails. Another run may not find it again, which doesn't mend it.
    Found,
}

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
    let ended = run(
        &project,
        &project.build_root(&cwd, &project.languages()?),
        runs,
        None,
        &mut report,
    )?;
    print!("{report}");
    Ok(if ended == Fuzzed::Passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Runs the fuzz tests under `build_root`, if there are any, and records the outcome. With
/// `left`, only those that changed since they passed.
pub fn run(
    project: &Project,
    build_root: &Path,
    runs: u64,
    left: Option<&languages::FuzzLeft>,
    report: &mut String,
) -> Result<Fuzzed, String> {
    let language = match languages::language_for(project, build_root, languages::Step::Fuzzing) {
        Ok(language) => language,
        Err(reason) => {
            append(report, format_args!("fuzz: skipped: {reason}\n"));
            return Ok(Fuzzed::Passed);
        }
    };
    let prefix = project
        .relative(build_root)
        .unwrap_or_else(|| ".".to_owned());
    let files: Vec<(std::path::PathBuf, String)> = project
        .sources(&[prefix])?
        .iter()
        .filter(|path| languages::detect(path) == Some(language))
        .map(|path| project.root.join(path))
        .filter_map(|path| std::fs::read_to_string(&path).ok().map(|text| (path, text)))
        .collect();
    let configured = crate::config::test_command(language, build_root, "fuzz")?;
    let roots = (project.root.as_path(), build_root);
    let fuzzing = languages::fuzzing(language, roots, configured, &files, runs, left)?;
    for name in &fuzzing.kept {
        append(
            report,
            format_args!("fuzz {name}: pass (kept: nothing it runs changed since it passed)\n"),
        );
    }
    for reason in &fuzzing.skipped {
        append(report, format_args!("fuzz: skipped: {reason}\n"));
        eprintln!("guardian: fuzz skipped: {reason}");
    }
    if fuzzing.commands.is_empty() {
        if fuzzing.skipped.is_empty() && fuzzing.kept.is_empty() {
            report.push_str("fuzz: none (no fuzz tests)\n");
        }
        return Ok(Fuzzed::Passed);
    }
    let worst = run_all(language, &project.root, &fuzzing.commands, runs, report)?;
    let kept = kept(&project.root);
    if !kept.is_empty() {
        append(
            report,
            format_args!(
                "    {} failing input(s) in {KEPT}: {}. {}; then delete it there\n",
                kept.len(),
                kept.join(", "),
                languages::keep_input_hint(language)
            ),
        );
    }
    Ok(worst)
}

/// Runs the commands before the first build beside it and what follows it: each of those
/// builds what it runs. The worst end of both.
fn run_all(
    language: Language,
    root: &Path,
    commands: &[languages::FuzzCommand],
    runs: u64,
    report: &mut String,
) -> Result<Fuzzed, String> {
    assert!(!commands.is_empty(), "there is something to run");
    let first = commands.iter().position(|command| command.is_build);
    let (alone, built) = commands.split_at(first.unwrap_or(commands.len()));
    assert_eq!(alone.len() + built.len(), commands.len());
    let run = |some: &[languages::FuzzCommand]| {
        let mut own = String::new();
        let ended = run_groups(language, root, some, runs, &mut own)?;
        Ok::<_, String>((ended, own))
    };
    let both = std::thread::scope(|scope| {
        let beside = scope.spawn(|| run(alone));
        let after = run(built);
        [beside.join().expect("a fuzz run doesn't panic"), after]
    });
    let mut worst = Fuzzed::Passed;
    for ran in both {
        let (ended, own) = ran?;
        report.push_str(&own);
        worst = worst.max(ended);
    }
    Ok(worst)
}

/// Runs the commands in order, but those between two builds side by side: each fuzzer uses
/// one core, and before its time starts it tries every input it found before, which takes
/// minutes once there are thousands. A build that fails stops the rest. Returns the worst end.
fn run_groups(
    language: Language,
    root: &Path,
    commands: &[languages::FuzzCommand],
    runs: u64,
    report: &mut String,
) -> Result<Fuzzed, String> {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let mut worst = Fuzzed::Passed;
    for group in commands.chunk_by(|a, b| !a.is_build && !b.is_build) {
        let mut group_worst = Fuzzed::Passed;
        for batch in group.chunks(cores.max(1)) {
            let ran: Vec<Result<(Fuzzed, String), String>> = std::thread::scope(|scope| {
                let handles: Vec<_> = batch
                    .iter()
                    .map(|command| {
                        scope.spawn(move || {
                            let mut own = String::new();
                            let ended = run_one(language, root, command, runs, &mut own)?;
                            Ok((ended, own))
                        })
                    })
                    .collect();
                let handles = handles.into_iter();
                handles
                    .map(|handle| handle.join().expect("a fuzz run doesn't panic"))
                    .collect()
            });
            for result in ran {
                let (ended, own) = result?;
                report.push_str(&own);
                group_worst = group_worst.max(ended);
            }
        }
        worst = worst.max(group_worst);
        let is_build = group.iter().any(|command| command.is_build);
        if is_build && group_worst != Fuzzed::Passed {
            break; // There is nothing new to run.
        }
    }
    assert!(
        worst == Fuzzed::Passed || !report.is_empty(),
        "a failure is reported"
    );
    Ok(worst)
}

/// Runs one fuzz command and records it as `fuzz <runs> runs: pass` or `fail`, with the end
/// of its output on failure. One of several carries its name, and a build is only recorded when
/// it fails. `FUZZ_RUNS` tells seeded fuzz tests how many inputs to try; the fuzzers take the
/// count as a flag and ignore it.
fn run_one(
    language: Language,
    root: &Path,
    run: &languages::FuzzCommand,
    runs: u64,
    report: &mut String,
) -> Result<Fuzzed, String> {
    let argv = &run.argv;
    assert!(!argv.is_empty(), "a command names a program");
    eprintln!("guardian: {}", argv.join(" "));
    let (label, log) = match (run.name.as_str(), run.is_build) {
        ("", _) => (format!("fuzz {runs} runs"), "fuzz.log".to_owned()),
        (name, true) => (format!("fuzz {name}"), format!("fuzz-{name}.log")),
        (name, false) => (
            format!("fuzz {name}, {runs} runs"),
            format!("fuzz-{name}.log"),
        ),
    };
    let limit = run.seconds_max;
    let label = label + &limit.map_or_else(String::new, |seconds| format!(" or {seconds} s"));
    let log = root.join(crate::check::STEP_LOGS).join(log);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env("FUZZ_RUNS", runs.to_string())
        .envs(run.environment.iter().map(|(name, value)| (name, value)))
        .current_dir(&run.directory);
    let ended = crate::process::run_logged(&mut command, &log, crate::process::idle_limit());
    let output = std::fs::read_to_string(&log).unwrap_or_default();
    let found = saved_inputs(language, &output);
    for path in &found {
        keep(root, &run.directory.join(path));
    }
    let (passed, detail) = match ended {
        crate::process::Ended::Exited(_) if !found.is_empty() => {
            (false, crate::check::failure_detail(language, &log, None))
        }
        crate::process::Ended::Exited(status) if status.success() => (true, String::new()),
        crate::process::Ended::Exited(_) => {
            (false, crate::check::failure_detail(language, &log, None))
        }
        crate::process::Ended::Silent(idle) => (
            false,
            crate::check::failure_detail(language, &log, Some(idle)),
        ),
        crate::process::Ended::NotRun(error) => return Err(format!("{}: {error}", argv[0])),
    };
    let outcome = if passed { "pass" } else { "fail" };
    if !passed || !run.is_build {
        append(report, format_args!("{label}: {outcome}\n"));
    }
    report.push_str(&detail);
    let mut lines = output.lines();
    let has_failed = !found.is_empty() || lines.any(|l| languages::is_failed_input(language, l));
    Ok(match (passed, has_failed) {
        (true, _) => Fuzzed::Passed,
        (false, false) => Fuzzed::Failed,
        (false, true) => Fuzzed::Found,
    })
}

/// The failing inputs that the output says were saved, by path from the build root.
fn saved_inputs(language: Language, output: &str) -> Vec<&str> {
    output
        .lines()
        .filter_map(|line| languages::saved_input(language, line))
        .collect()
}

/// Copies a failing input to `KEPT`, named by a hash of its bytes, so the same one is kept once.
fn keep(root: &Path, saved: &Path) {
    let copied = std::fs::read(saved).and_then(|bytes| {
        let mut fingerprint = crate::git::Fingerprint::new();
        fingerprint.update(&bytes);
        std::fs::create_dir_all(root.join(KEPT))?;
        let name: PathBuf = format!("{}.bin", fingerprint.hex()).into();
        std::fs::write(root.join(KEPT).join(name), bytes)
    });
    if let Err(error) = copied {
        eprintln!("guardian: couldn't keep {}: {error}", saved.display());
    }
}

/// The names of the inputs kept so far.
fn kept(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join(KEPT)) else {
        return Vec::new(); // None yet.
    };
    let names = entries.flatten().map(|entry| entry.file_name());
    let mut names: Vec<String> = names.map(|n| n.to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zig's line for a failing input gives its path, and the input is kept once.
    #[test]
    fn failing_inputs_are_kept() {
        let output =
            "ok\nerror: test 'a' exited with code 1; input saved to '.zig-cache/f/crash'\n";
        assert_eq!(saved_inputs(Language::Zig, output), [".zig-cache/f/crash"]);
        assert_eq!(
            saved_inputs(Language::Zig, "Runs: 608 -> 690\n"),
            Vec::<&str>::new()
        );
        let dir = crate::testing::TempDir::new("fuzz-kept");
        assert_eq!(kept(dir.path()), Vec::<String>::new());
        for input in ["one", "two", "one"] {
            dir.write("crash", input);
            keep(dir.path(), &dir.path().join("crash"));
        }
        assert_eq!(kept(dir.path()).len(), 2);
    }
}
