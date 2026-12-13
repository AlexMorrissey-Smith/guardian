//! Everything to run before calling work done, and a record that it ran. `cargo xtask check`:
//!
//!   1. `cargo xtask test`: fmt, Clippy, the tests in dev and release-safe, and tidy.
//!   2. `tidy --changed=<base>`: every rule on every line changed since `base`.
//!   3. cargo-mutants on every `src/` file changed since `base`, with no cap.
//!   4. The fuzz tests (`#[test] fn fuzz_*`) in release-safe with `FUZZ_RUNS=<runs>`, when any
//!      exist.
//!
//! It writes `REPORT_PATH`: the commit, a fingerprint of the working tree, the result of each
//! step, each file's mutation score and every surviving mutant. `base` is the commit of the
//! last passing report, else the repository's first commit, so each run covers what changed
//! since the last one that passed. `--base=<ref>` overrides it.
//!
//! `check --stop` is the Claude Code Stop hook. When code under `src/` changed since the last
//! passing report, it blocks the agent from stopping, once, and tells it to run the check.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: a driver around git and cargo; the tests below pin its parsing.

use crate::{Failure, cargo, run_test, tidy};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

const REPORT_PATH: &str = "target/check-report.txt";
/// Where cargo-mutants writes `mutants.out/`.
const MUTANTS_OUTPUT_DIRECTORY: &str = "target";
const MUTANTS_RESULTS_DIRECTORY: &str = "target/mutants.out";
const FUZZ_RUNS_DEFAULT: u32 = 100_000;
const HOOK_INPUT_BYTES_MAX: u64 = 4 * 1024 * 1024;
/// Bounds the walk for fuzz tests (R2): more files than any project here will have.
const FILES_MAX: usize = 100_000;
/// Git's hash for a tree with no files: the base before the first commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// What the fingerprint covers: the code, and the configuration that checks it.
const FINGERPRINT_PATHS: [&str; 8] = [
    "src",
    "tests",
    "tools",
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    "rustfmt.toml",
    ".cargo",
];

#[derive(Debug)]
struct Options {
    is_stop: bool,
    base: Option<String>,
    fuzz_runs: u32,
}

/// What a report says, as far as the Stop hook and the next check need it.
#[derive(Debug, PartialEq, Eq)]
struct Report {
    commit: String,
    fingerprint: String,
    is_passed: bool,
}

/// One file's mutants, by outcome.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct MutantCounts {
    caught: u32,
    missed: u32,
    timeout: u32,
    unviable: u32,
}

pub fn run(arguments: &[String]) -> Result<ExitCode, Failure> {
    let options = parse_options(arguments).ok_or_else(|| {
        Failure::Usage("usage: cargo xtask check [--base=<ref>] [--fuzz-runs=<n>] | --stop".into())
    })?;
    if options.is_stop {
        return run_stop_hook();
    }
    let is_passed = run_check(&options)?;
    Ok(if is_passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn parse_options(arguments: &[String]) -> Option<Options> {
    let mut options = Options {
        is_stop: false,
        base: None,
        fuzz_runs: FUZZ_RUNS_DEFAULT,
    };
    for argument in arguments {
        match argument.split_once('=') {
            None if argument == "--stop" => options.is_stop = true,
            Some(("--base", base)) => options.base = Some(base.to_owned()),
            Some(("--fuzz-runs", runs)) => {
                options.fuzz_runs = runs.parse().ok().filter(|runs| *runs > 0)?;
            }
            None | Some(_) => return None,
        }
    }
    Some(options)
}

fn run_check(options: &Options) -> Result<bool, Failure> {
    if git(&["rev-parse", "--is-inside-work-tree"]).is_none() {
        return Err(Failure::Usage(
            "check needs a git repository, to know what changed".into(),
        ));
    }
    let base = options.base.clone().unwrap_or_else(default_base);
    eprintln!("check: covering changes since {base}");
    let mut steps = String::new();

    let is_tested = run_test()? == ExitCode::SUCCESS;
    record_step(&mut steps, "test", is_tested);
    eprintln!("check: tidy --changed={base}");
    let is_tidy = tidy::run(&[format!("--changed={base}")])? == ExitCode::SUCCESS;
    record_step(&mut steps, "tidy-changed", is_tidy);
    let is_mutated = mutate_changed(&mut steps, &base)?;
    let is_fuzzed = fuzz(&mut steps, options.fuzz_runs)?;

    let is_passed = is_tested && is_tidy && is_mutated && is_fuzzed;
    let report = Report {
        commit: head_commit().unwrap_or_else(|| "none".to_owned()),
        fingerprint: fingerprint()?,
        is_passed,
    };
    write_report(&report, &base, &steps)?;
    let result = if is_passed { "passed" } else { "FAILED" };
    eprintln!("check: {result}; report in {REPORT_PATH}");
    Ok(is_passed)
}

/// The commit of the last passing report, else the first commit, else the empty tree.
fn default_base() -> String {
    if let Some(report) = read_report()
        && report.is_passed
        && git(&["cat-file", "-e", &format!("{}^{{commit}}", report.commit)]).is_some()
    {
        return report.commit;
    }
    let roots = git(&["rev-list", "--max-parents=0", "HEAD"]).unwrap_or_default();
    roots
        .lines()
        .next()
        .map_or_else(|| EMPTY_TREE.to_owned(), str::to_owned)
}

fn record_step(steps: &mut String, name: &str, is_passed: bool) {
    let result = if is_passed { "pass" } else { "FAIL" };
    writeln!(steps, "{name}: {result}").expect("writing to a String never fails");
}

/// Mutation-tests every `src/` file changed since `base`. Missed mutants don't fail the check:
/// some are equivalent. They go in the report, for the summary to account for.
fn mutate_changed(steps: &mut String, base: &str) -> Result<bool, Failure> {
    let files = changed_sources(base);
    if files.is_empty() {
        steps.push_str("mutate: no changed source files\n");
        return Ok(true);
    }
    let is_installed = cargo(&["mutants", "--version"])
        .output()
        .is_ok_and(|out| out.status.success());
    if !is_installed {
        eprintln!(
            "check: mutation testing needs cargo-mutants: cargo install --locked cargo-mutants"
        );
        steps.push_str("mutate: FAIL (cargo-mutants is not installed)\n");
        return Ok(false);
    }
    eprintln!(
        "check: mutate {} (each change rebuilds and reruns the tests)",
        files.join(" ")
    );
    let mut command = cargo(&["mutants", "--output", MUTANTS_OUTPUT_DIRECTORY]);
    for file in &files {
        command.args(["--file", file]);
    }
    // cargo-mutants exits 0 when every mutant was caught, 2 when some were missed and 3 when
    // some timed out. Anything else means it couldn't test them, such as failing tests.
    let status = command.status()?;
    let is_ran = matches!(status.code(), Some(0 | 2 | 3));
    if !is_ran {
        steps.push_str("mutate: FAIL (cargo-mutants did not run; see its output)\n");
        return Ok(false);
    }
    write_mutants(steps, &files);
    Ok(true)
}

fn write_mutants(steps: &mut String, files: &[String]) {
    let read = |name: &str| {
        std::fs::read_to_string(Path::new(MUTANTS_RESULTS_DIRECTORY).join(name)).unwrap_or_default()
    };
    let caught_text = read("caught.txt");
    let missed_text = read("missed.txt");
    let timeout_text = read("timeout.txt");
    let unviable_text = read("unviable.txt");
    let counts = mutant_counts(&caught_text, &missed_text, &timeout_text, &unviable_text);
    for file in files {
        let count = counts.get(file.as_str()).copied().unwrap_or_default();
        let compiled = count.caught + count.missed + count.timeout;
        writeln!(
            steps,
            "mutate {file}: {} of {compiled} caught ({} by timeout); {} did not compile",
            count.caught + count.timeout,
            count.timeout,
            count.unviable,
        )
        .expect("writing to a String never fails");
        for line in missed_text.lines().filter(|line| source_of(line) == file) {
            writeln!(steps, "  MISSED {line}").expect("writing to a String never fails");
        }
    }
}

/// The file a cargo-mutants outcome line is about: `src/lib.rs:12:5: replace ...`.
fn source_of(line: &str) -> &str {
    line.split(':').next().unwrap_or_default()
}

/// Counts cargo-mutants' outcome files per source file. A timeout counts as caught: the
/// change made the tests hang, which they noticed.
fn mutant_counts<'a>(
    caught: &'a str,
    missed: &'a str,
    timeout: &'a str,
    unviable: &'a str,
) -> BTreeMap<&'a str, MutantCounts> {
    let mut counts: BTreeMap<&str, MutantCounts> = BTreeMap::new();
    for line in caught.lines() {
        counts.entry(source_of(line)).or_default().caught += 1;
    }
    for line in missed.lines() {
        counts.entry(source_of(line)).or_default().missed += 1;
    }
    for line in timeout.lines() {
        counts.entry(source_of(line)).or_default().timeout += 1;
    }
    for line in unviable.lines() {
        counts.entry(source_of(line)).or_default().unviable += 1;
    }
    counts
}

/// The `.rs` files under `src/` that differ from `base`, or are new and untracked.
fn changed_sources(base: &str) -> Vec<String> {
    let diff = git(&["diff", "--name-only", "--relative", base, "--", "src"]).unwrap_or_default();
    let untracked =
        git(&["ls-files", "--others", "--exclude-standard", "--", "src"]).unwrap_or_default();
    let mut paths: Vec<String> = diff
        .lines()
        .chain(untracked.lines())
        .filter(|path| {
            let path = Path::new(path);
            path.extension().is_some_and(|extension| extension == "rs") && path.exists()
        })
        .map(str::to_owned)
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// Runs the fuzz tests when there are any, and records the outcome.
fn fuzz(steps: &mut String, runs: u32) -> Result<bool, Failure> {
    assert!(runs > 0);
    if !has_fuzz_tests()? {
        steps.push_str("fuzz: none (no `fn fuzz_*` tests under src/ or tests/)\n");
        return Ok(true);
    }
    eprintln!("check: fuzz tests, {runs} runs each, in release-safe");
    let mut command = cargo(&["test", "--workspace", "--profile", "release-safe", "fuzz_"]);
    let is_passed = command
        .env("FUZZ_RUNS", runs.to_string())
        .status()?
        .success();
    record_step(steps, &format!("fuzz {runs} runs"), is_passed);
    Ok(is_passed)
}

/// Whether any `.rs` file under `src/` or `tests/` declares a `fn fuzz_` test.
fn has_fuzz_tests() -> Result<bool, Failure> {
    let mut stack: Vec<std::path::PathBuf> = ["src", "tests"]
        .iter()
        .map(Into::into)
        .filter(|path: &std::path::PathBuf| path.exists())
        .collect();
    for _ in 0..FILES_MAX {
        let Some(path) = stack.pop() else {
            return Ok(false);
        };
        if path.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                stack.push(entry?.path());
            }
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && std::fs::read_to_string(&path)?.contains("fn fuzz_")
        {
            return Ok(true);
        }
    }
    Err(Failure::Usage(format!(
        "more than {FILES_MAX} paths under src/ and tests/"
    )))
}

fn write_report(report: &Report, base: &str, steps: &str) -> Result<(), Failure> {
    let result = if report.is_passed { "pass" } else { "fail" };
    let text = format!(
        "# cargo xtask check: what ran, and what it found. Regenerate with `cargo xtask check`.\n\
         commit: {}\nfingerprint: {}\nbase: {base}\nresult: {result}\n{steps}",
        report.commit, report.fingerprint,
    );
    if let Some(directory) = Path::new(REPORT_PATH).parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::write(REPORT_PATH, text)?;
    Ok(())
}

fn read_report() -> Option<Report> {
    parse_report(&std::fs::read_to_string(REPORT_PATH).ok()?)
}

fn parse_report(text: &str) -> Option<Report> {
    let field = |name: &str| text.lines().find_map(|line| line.strip_prefix(name));
    Some(Report {
        commit: field("commit: ")?.to_owned(),
        fingerprint: field("fingerprint: ")?.to_owned(),
        is_passed: text.lines().any(|line| line == "result: pass"),
    })
}

/// A hash of the commit, the diff from it, and every untracked file under `FINGERPRINT_PATHS`:
/// equal fingerprints mean the code is exactly what was checked.
fn fingerprint() -> Result<String, Failure> {
    let mut contents: Vec<u8> = Vec::new();
    let head = head_commit();
    contents.extend_from_slice(head.as_deref().unwrap_or("none").as_bytes());
    if head.is_some() {
        let mut arguments = vec![
            "diff",
            "HEAD",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--",
        ];
        arguments.extend(FINGERPRINT_PATHS);
        contents.extend_from_slice(git(&arguments).unwrap_or_default().as_bytes());
    }
    let mut arguments = vec!["ls-files", "--others", "--exclude-standard", "--"];
    arguments.extend(FINGERPRINT_PATHS);
    for path in git(&arguments).unwrap_or_default().lines() {
        contents.extend_from_slice(path.as_bytes());
        contents.extend(std::fs::read(path).unwrap_or_default());
    }
    let mut child = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("stdin was set to piped above")
        .write_all(&contents)?;
    let output = child.wait_with_output()?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn head_commit() -> Option<String> {
    let output = git(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
    Some(output.trim().to_owned())
}

/// Runs git, and returns its standard output, or `None` when it fails or isn't installed.
fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Claude Code Stop hook. When code under `src/` changed since the last passing check, it
/// blocks the stop once, telling the agent to run `cargo xtask check`. A second stop in a row
/// (`stop_hook_active`) is let through, so an agent that must ask the user something can.
fn run_stop_hook() -> Result<ExitCode, Failure> {
    let mut input = String::new();
    std::io::stdin()
        .take(HOOK_INPUT_BYTES_MAX)
        .read_to_string(&mut input)?;
    let event: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    if event["stop_hook_active"].as_bool() == Some(true) {
        return Ok(ExitCode::SUCCESS);
    }
    if git(&["rev-parse", "--is-inside-work-tree"]).is_none() {
        return Ok(ExitCode::SUCCESS);
    }
    let report = read_report();
    if let Some(found) = &report
        && found.is_passed
        && found.fingerprint == fingerprint()?
    {
        return Ok(ExitCode::SUCCESS);
    }
    let since = report
        .as_ref()
        .map_or_else(default_base, |found| found.commit.clone());
    let changed = changed_sources(&since);
    let is_failed = report.as_ref().is_some_and(|found| !found.is_passed);
    if changed.is_empty() && !is_failed {
        return Ok(ExitCode::SUCCESS);
    }
    let output =
        serde_json::json!({ "decision": "block", "reason": stop_reason(&changed, is_failed) });
    writeln!(std::io::stdout(), "{output}")?;
    Ok(ExitCode::SUCCESS)
}

fn stop_reason(changed: &[String], is_failed: bool) -> String {
    let mut text = if is_failed {
        format!("The last `cargo xtask check` failed (see {REPORT_PATH}). ")
    } else {
        format!(
            "Source changed since the last passing `cargo xtask check`: {}. ",
            changed.join(" ")
        )
    };
    text.push_str(
        "Before you call the work done, run `cargo xtask check` (it mutation-tests every changed \
         file, so it takes a while), deal with what it reports, and quote ",
    );
    text.push_str(REPORT_PATH);
    text.push_str(
        " in your summary. If you are stopping to ask the user something instead, say so and \
         stop again.",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_round_trip_through_their_text_form() {
        let text = "# comment\ncommit: abc123\nfingerprint: f00d\nbase: 0000\nresult: pass\n";
        let report = parse_report(text).unwrap();
        assert_eq!(report.commit, "abc123");
        assert_eq!(report.fingerprint, "f00d");
        assert!(report.is_passed);
        assert!(parse_report("result: pass\n").is_none());
        assert!(
            !parse_report("commit: a\nfingerprint: b\nresult: fail\n")
                .unwrap()
                .is_passed
        );
    }

    #[test]
    fn mutants_are_counted_per_file_and_timeouts_count_as_caught() {
        let caught = "src/a.rs:1:1: replace f -> u32 with 0\nsrc/b.rs:2:1: replace g with ()\n";
        let missed = "src/a.rs:3:5: replace == with != in f\n";
        let timeout = "src/a.rs:9:9: replace < with <= in h\n";
        let unviable = "src/a.rs:4:1: replace f -> Thing with Default::default()\n";
        let counts = mutant_counts(caught, missed, timeout, unviable);
        let a = MutantCounts {
            caught: 1,
            missed: 1,
            timeout: 1,
            unviable: 1,
        };
        assert_eq!(counts["src/a.rs"], a);
        assert_eq!(counts["src/b.rs"].caught, 1);
        assert_eq!(source_of("src/lib.rs:12:5: replace x"), "src/lib.rs");
    }

    #[test]
    fn options_parse_and_reject_unknown_flags() {
        let arguments = ["--base=abc".to_owned(), "--fuzz-runs=5".to_owned()];
        let options = parse_options(&arguments).unwrap();
        assert_eq!(options.base.as_deref(), Some("abc"));
        assert_eq!(options.fuzz_runs, 5);
        assert!(parse_options(&["--fuzz-runs=0".to_owned()]).is_none());
        assert!(parse_options(&["--nope".to_owned()]).is_none());
        assert!(parse_options(&["--stop".to_owned()]).unwrap().is_stop);
    }
}
