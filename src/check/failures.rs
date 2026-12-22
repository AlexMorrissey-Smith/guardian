//! Why a step failed, for the report: the tests that failed, what each of them printed, the end
//! of the output, and where all of it is.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::languages;
use crate::languages::rust::nextest;
use crate::registry::Language;
use crate::report::append;
use crate::stall;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The last lines of a failing step's output that go in the report and on screen.
pub const TAIL_LINES_MAX: usize = 40;
/// The same, where the failed tests' own errors are shown.
const SHORT_TAIL_LINES_MAX: usize = 10;
/// Failed tests named in the report; the step's log has them all.
const NAMED_MAX: usize = 100;
/// Failed tests whose errors are shown, and the lines of each.
const ERRORS_MAX: usize = 25;
const ERROR_LINES_MAX: usize = 15;
/// What the line that names a step's log starts with.
const FULL_OUTPUT: &str = "    full output: ";

/// What one failed test printed.
#[derive(Debug, PartialEq, Eq)]
struct TestError<'a> {
    name: &'a str,
    lines: Vec<&'a str>,
}

/// Why a step failed. A step stopped for silence says what it was at, and what was running.
pub fn detail(language: Language, log: &Path, silent: Option<Duration>) -> String {
    assert!(log.file_name().is_some(), "a log is a file");
    let output = crate::read::log(log);
    let mut text = String::new();
    if let Some(quiet) = silent {
        text.push_str(&stopped_text(log, quiet));
    }
    text.push_str(&self::text(language, &output));
    append(&mut text, format_args!("{FULL_OUTPUT}{}\n", log.display()));
    assert!(text.ends_with('\n'));
    text
}

/// That a step was stopped for silence, what it was at, and what was running.
pub fn stopped_text(log: &Path, quiet: Duration) -> String {
    assert!(log.file_name().is_some(), "a log is a file");
    let text = format!(
        "    stopped: no output for {}; {} (GUARDIAN_IDLE_MINUTES sets the limit)\n{}",
        crate::progress::shown(quiet),
        stall::doing(&stall::tail(log)).words().1,
        stall::recorded(log)
    );
    assert!(text.ends_with('\n'), "{text}");
    text
}

/// The tests a run's output names as failed or hung, what each printed, then the output's end.
pub fn text(language: Language, output: &str) -> String {
    let mut text = String::new();
    let failed = languages::failed_tests(language, output);
    if !failed.is_empty() {
        append(
            &mut text,
            format_args!("    failed tests ({}):\n", failed.len()),
        );
        for line in failed.iter().take(NAMED_MAX) {
            append(&mut text, format_args!("      {}\n", line.trim()));
        }
        if failed.len() > NAMED_MAX {
            let left = failed.len() - NAMED_MAX;
            append(&mut text, format_args!("      ... and {left} more\n"));
        }
    }
    let errors = errors(language, output);
    let tail_length = if errors.is_empty() {
        TAIL_LINES_MAX
    } else {
        SHORT_TAIL_LINES_MAX
    };
    text.push_str(&shown(&errors));
    text.push_str(&tail(output, tail_length));
    assert!(text.is_empty() || text.ends_with('\n'));
    text
}

fn shown(errors: &[TestError<'_>]) -> String {
    assert!(errors.iter().all(|error| !error.name.is_empty()));
    let mut text = String::new();
    for error in errors.iter().take(ERRORS_MAX) {
        assert!(!error.lines.is_empty(), "a test with none is left out");
        append(&mut text, format_args!("    {} printed:\n", error.name));
        for line in error.lines.iter().take(ERROR_LINES_MAX) {
            append(&mut text, format_args!("      {line}\n"));
        }
        if error.lines.len() > ERROR_LINES_MAX {
            let left = error.lines.len() - ERROR_LINES_MAX;
            append(
                &mut text,
                format_args!("      ... and {left} more line(s)\n"),
            );
        }
    }
    if errors.len() > ERRORS_MAX {
        let left = errors.len() - ERRORS_MAX;
        let line = format_args!("    ... and {left} more test(s), in the full output\n");
        append(&mut text, line);
    }
    assert_eq!(errors.is_empty(), text.is_empty());
    text
}

/// The last lines of a step's output.
fn tail(output: &str, count: usize) -> String {
    assert!(count > 0, "a tail has lines");
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.len().saturating_sub(count);
    assert!(lines.len() - start <= count);
    let mut text = String::new();
    for line in &lines[start..] {
        append(&mut text, format_args!("    {line}\n"));
    }
    assert_eq!(lines.is_empty(), text.is_empty());
    text
}

/// What each failed test printed, in the order of the output. A test that printed nothing is
/// left out, as is the line that names it again at the end.
fn errors(language: Language, output: &str) -> Vec<TestError<'_>> {
    let has_nextest =
        language == Language::Rust && output.lines().any(|line| nextest::failed(line).is_some());
    let mut errors: Vec<TestError<'_>> = Vec::new();
    let mut is_inside = false;
    assert!(!has_nextest || language == Language::Rust, "Zig has none");
    let is_summary = |line: &str| has_nextest && line.trim_start().starts_with("Summary [");
    // nextest names each failure again after its summary, with no output.
    for line in output.lines().take_while(|line| !is_summary(line)) {
        if let Some(name) = starts(language, has_nextest, line) {
            let lines = Vec::new();
            errors.push(TestError { name, lines });
            is_inside = true;
        } else if ends(language, has_nextest, line) {
            is_inside = false;
        } else if is_inside
            && let Some(error) = errors.last_mut()
            && !is_noise(line, error.name)
        {
            error.lines.push(line);
        }
    }
    errors.retain(|error| !error.lines.is_empty());
    assert!(errors.iter().all(|error| !error.name.is_empty()));
    assert!(errors.len() <= output.lines().count());
    errors
}

/// The test whose output comes after this line. nextest shows a test's output after the line
/// that says it failed, and `cargo test` under a heading of its own.
fn starts(language: Language, has_nextest: bool, line: &str) -> Option<&str> {
    let line = line.trim();
    let name = match language {
        Language::Rust if has_nextest => {
            nextest::failed(line)?;
            line.split_once("] ")?.1.trim_start()
        }
        Language::Rust => {
            let inside = line.strip_prefix("---- ")?.strip_suffix(" ----")?;
            inside.strip_suffix(" stdout").unwrap_or(inside)
        }
        Language::Zig if languages::is_failure_line(language, line) => line,
        Language::Zig => return None,
    };
    assert!(!name.contains('\n'), "it is one line");
    assert!(name.len() <= line.len(), "it is part of the line");
    (!name.is_empty()).then_some(name)
}

/// Whether this line is the runner's again, after a test's output.
fn ends(language: Language, has_nextest: bool, line: &str) -> bool {
    assert!(!line.contains('\n'), "it is one line");
    let trimmed = line.trim_start();
    match language {
        Language::Rust if has_nextest => {
            // `        PASS [   0.007s] (1/5) a::it launch`, or a rule across the screen.
            let status = trimmed.split_once(" [").map(|(before, _)| before);
            let is_status = |word: &str| {
                let mut characters = word.chars();
                !word.is_empty()
                    && characters.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ')
            };
            line.starts_with('─') || status.is_some_and(is_status)
        }
        Language::Rust => line == "failures:" || line.starts_with("test result:"),
        Language::Zig => {
            let count = trimmed.split_once('/').map(|(before, _)| before);
            let is_count = |word: &str| word.parse::<u32>().is_ok();
            count.is_some_and(is_count) || line.starts_with("Build Summary:")
        }
    }
}

/// What the test harness prints around a test's own output.
fn is_noise(line: &str, name: &str) -> bool {
    assert!(!name.is_empty(), "every test has a name");
    assert!(!line.contains('\n'), "it is one line");
    let line = line.trim();
    let is_header = line.ends_with('─') || line == "failures:" || line == "running 1 test";
    let is_result = line.starts_with("test result:")
        || (line.starts_with("test ") && line.ends_with("... FAILED"));
    let is_name = !line.contains(' ') && name.split_whitespace().next_back() == Some(line);
    let is_hint = line.starts_with("note: run with `RUST_BACKTRACE");
    line.is_empty() || is_header || is_result || is_name || is_hint
}

/// Copies the logs that failed steps name, before those steps run again and write over them.
/// Returns a line of the report for each.
pub fn keep_first(steps: &str) -> String {
    let mut lines = String::new();
    for log in steps
        .lines()
        .filter_map(|line| line.strip_prefix(FULL_OUTPUT))
    {
        let log = Path::new(log);
        let kept = first_log(log);
        assert_ne!(kept, log, "the last run writes over the log alone");
        if let Err(error) = std::fs::copy(log, &kept) {
            eprintln!("guardian: {}: {error}", kept.display());
            continue;
        }
        let line = format_args!(
            "  the first run failed, beside other steps; its output: {}\n",
            kept.display()
        );
        append(&mut lines, line);
    }
    assert!(lines.is_empty() || lines.ends_with('\n'));
    lines
}

fn first_log(log: &Path) -> PathBuf {
    let first = log.with_extension("first.log");
    assert_ne!(
        first, log,
        "the first run's output is kept beside the last's"
    );
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    const NEXTEST: &str = "        PASS [   0.007s] (1/3) a::it launch\n\
        \x20       FAIL [   0.007s] (2/3) b tests::plain\n  stdout ───\n\n    running 1 test\n\
        \x20   test tests::plain ... FAILED\n\n    failures:\n\n    failures:\n\
        \x20       tests::plain\n\n    test result: FAILED. 0 passed; 1 failed\n\n\
        \x20 stderr ───\n\n    thread 'tests::plain' (1) panicked at b/src/lib.rs:8:13:\n\
        \x20   boom 1\n    note: run with `RUST_BACKTRACE=1` environment variable\n\n\
        \x20       FAIL [   0.008s] (3/3) a tests::other\n  stderr ───\n\n    left: 2\n\n\
        ────────────\n     Summary [   0.008s] 3 tests run: 1 passed, 2 failed\n\
        \x20       FAIL [   0.007s] (2/3) b tests::plain\nerror: test run failed\n";

    /// Each failed test's own words are shown, without the harness's around them, and once.
    #[test]
    fn each_failed_test_shows_its_error() {
        let found = errors(Language::Rust, NEXTEST);
        let names: Vec<&str> = found.iter().map(|error| error.name).collect();
        assert_eq!(names, ["(2/3) b tests::plain", "(3/3) a tests::other"]);
        let panicked = "    thread 'tests::plain' (1) panicked at b/src/lib.rs:8:13:";
        assert_eq!(found[0].lines, [panicked, "    boom 1"]);
        assert_eq!(found[1].lines, ["    left: 2"]);
        let text = text(Language::Rust, NEXTEST);
        assert!(text.contains("failed tests (2):"), "{text}");
        assert!(
            text.contains("a tests::other printed:\n          left: 2\n"),
            "{text}"
        );
    }

    /// The same from `cargo test` and from Zig's runner.
    #[test]
    fn other_runners_errors_are_found_too() {
        let cargo = "test tests::plain ... FAILED\n\nfailures:\n\n---- tests::plain stdout ----\n\
                     \nboom 1\n\n\nfailures:\n    tests::plain\n\ntest result: FAILED.\n";
        let found = errors(Language::Rust, cargo);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].lines, ["boom 1"]);
        let zig = "1/2 a.test.b...FAIL (Wrong)\n/p/a.zig:3:5: 0x1 in b\n2/2 a.test.c...OK\nx\n";
        let found_zig = errors(Language::Zig, zig);
        assert_eq!(found_zig.len(), 1);
        assert_eq!(found_zig[0].lines, ["/p/a.zig:3:5: 0x1 in b"]);
        assert_eq!(errors(Language::Rust, "error: could not compile\n"), []);
    }

    /// Many failures, or long ones, are cut, and the text says how much is missing.
    #[test]
    fn long_errors_are_cut() {
        let lines = vec!["x"; ERROR_LINES_MAX + 2];
        let many: Vec<TestError<'_>> = (0..ERRORS_MAX + 3)
            .map(|_| TestError {
                name: "a",
                lines: lines.clone(),
            })
            .collect();
        let text = shown(&many);
        assert!(text.contains("... and 2 more line(s)"), "{text}");
        assert!(text.ends_with("... and 3 more test(s), in the full output\n"));
    }

    /// The first run's output is still there after the step has run again.
    #[test]
    fn the_first_output_is_kept() {
        let dir = TempDir::new("failures-first");
        dir.write("a.log", "first\n");
        let steps = format!(
            "a: fail\n{FULL_OUTPUT}{}\n",
            dir.path().join("a.log").display()
        );
        let note = keep_first(&steps);
        dir.write("a.log", "second\n");
        assert!(note.contains("a.first.log"), "{note}");
        let kept = std::fs::read_to_string(dir.path().join("a.first.log"));
        assert_eq!(kept.expect("it is kept"), "first\n");
        assert_eq!(keep_first("a: pass\n"), "");
    }

    /// A step that waited for another cargo isn't said to have a hung test.
    #[test]
    fn silence_is_explained() {
        let dir = TempDir::new("failures-silent");
        dir.write(
            "a.log",
            "    Blocking waiting for file lock on build directory\n",
        );
        let log = dir.path().join("a.log");
        let text = detail(Language::Rust, &log, Some(Duration::from_mins(15)));
        assert!(
            text.contains("no output for 15m00s; it was waiting for cargo's lock"),
            "{text}"
        );
        assert!(!text.contains("hung"), "{text}");
        dir.write("a.stuck.txt", "PID\n  21 20 04:00 0:00.00 a --exact b\n");
        let recorded = detail(Language::Rust, &log, Some(Duration::from_mins(15)));
        assert!(
            recorded.contains("      21 20 04:00 0:00.00 a --exact b\n"),
            "{recorded}"
        );
    }
}
