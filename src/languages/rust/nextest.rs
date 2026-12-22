//! cargo-nextest, wherever it is installed. It runs each test in a process of its own,
//! which `cargo test` doesn't: tests that count what their process does, or change its
//! environment, fail there beside each other. It also runs every package's tests side by side.
//!
//! R3 exception: a short-lived tool, which allocates what each command needs.

use super::cargo::Workspace;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// The first version whose `run` takes `--no-tests pass` and the filters guardian writes.
const VERSION_MIN: (u64, u64, u64) = (0, 9, 85);
/// Where a project sets nextest up.
pub const CONFIG: &str = ".config/nextest.toml";
/// How its output starts the line of a test that failed, before the time it took. A test that
/// crashed has the signal's name.
const FAILURES: [&str; 3] = ["FAIL", "TIMEOUT", "SIG"];
/// More failures than this and all of the tests run again: the command would be too long.
const RERUN_MAX: usize = 500;

/// Whether the project's tests are to run with it: it is installed, and the project doesn't say
/// otherwise. A test program with a harness of its own may not list its tests as nextest asks, so
/// a workspace with one has nextest only where it is set up for it.
pub fn is_wanted(workspace: &Workspace, build_root: &Path) -> Result<bool, String> {
    assert!(workspace.root.is_absolute(), "cargo gives whole paths");
    assert!(!CONFIG.starts_with('/'), "it is inside the workspace");
    let setting = crate::config::wants_nextest(build_root)?;
    let is_set_up = workspace.root.join(CONFIG).is_file();
    let has_own_harness = workspace.packages.iter().any(|one| one.has_own_harness);
    if !setting.unwrap_or(is_set_up || !has_own_harness) {
        return Ok(false);
    }
    let mut command = Command::new("cargo");
    command.args(["nextest", "--version"]);
    let output = crate::process::output(&mut command);
    let output = output.ok().filter(|output| output.status.success());
    let found = output.and_then(|output| version(&String::from_utf8_lossy(&output.stdout)));
    let is_usable = found.is_some_and(|found| found >= VERSION_MIN);
    if !is_usable && setting.unwrap_or(is_set_up) {
        let (major, minor, patch) = VERSION_MIN;
        eprintln!(
            "guardian: this project asks for cargo-nextest, but {major}.{minor}.{patch} or later \
             isn't installed: using cargo test"
        );
    }
    Ok(is_usable)
}

/// The version in `cargo-nextest 0.9.152 (26ebeda79 2026-11-13)`.
fn version(output: &str) -> Option<(u64, u64, u64)> {
    let word = output.split_whitespace().nth(1)?;
    assert!(!word.contains(' '), "it is one word");
    let mut numbers = word.split(['.', '-']).map(|part| part.parse().ok());
    let found = (numbers.next()??, numbers.next()??, numbers.next()??);
    assert!(word.contains('.'), "three numbers have dots between them");
    Some(found)
}

/// What selects the tests of these packages. The whole workspace is still built, so that no
/// dependency's features change with the choice.
pub fn packages(names: &[String]) -> String {
    assert!(!names.is_empty(), "with none there is nothing to run");
    let each: Vec<String> = names
        .iter()
        .map(|name| format!("package(={name})"))
        .collect();
    let filter = each.join(" | ");
    assert_eq!(filter.matches("package(=").count(), names.len());
    filter
}

/// The binary and the test that this line of its output says failed.
pub fn failed(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let (status, rest) = line.split_once(" [")?;
    if !FAILURES.iter().any(|failure| status.starts_with(failure)) {
        return None;
    }
    // `FAIL [   1.948s] (13/24) demo::it launch::starts`: the count can be left out.
    let (_, rest) = rest.split_once(']')?;
    let mut words = rest.split_whitespace().rev();
    let test = words.next()?;
    let binary = words.next()?;
    assert!(!test.contains(' '), "it is one word");
    assert_ne!(status, "PASS", "that one isn't a failure");
    (!binary.ends_with(')')).then_some((binary, test))
}

/// What selects only the tests that failed, from the output of a run. None when it names none,
/// as when the build failed, or more than are worth naming.
pub fn failures(output: &str) -> Option<String> {
    let found: BTreeSet<(&str, &str)> = output.lines().filter_map(failed).collect();
    if found.is_empty() || found.len() > RERUN_MAX {
        return None;
    }
    let each: Vec<String> = found
        .iter()
        .map(|(binary, test)| format!("(binary_id(={binary}) & test(={test}))"))
        .collect();
    assert_eq!(each.len(), found.len());
    let filter = each.join(" | ");
    assert!(filter.starts_with('('));
    Some(filter)
}

/// Whether the output of a passing `cargo nextest run` or `cargo test` shows that no test ran.
/// A target with `harness = false` prints no count, but cargo names it, so it counts as one.
pub fn ran_nothing(output: &str) -> bool {
    let mut count_named = 0;
    let mut count_counted = 0;
    for line in output.lines() {
        let line = line.trim();
        let words: Vec<&str> = line.split_whitespace().collect();
        // Nextest: `Summary [   0.000s] 0 tests run: 0 passed, 5 skipped`.
        if words.first() == Some(&"Summary") {
            let run = words.iter().position(|&word| word == "run:");
            let count = run.and_then(|at| words.get(at.checked_sub(2)?));
            return count == Some(&"0");
        }
        count_named += usize::from(words.len() > 1 && matches!(words[0], "Running" | "Doc-tests"));
        match words[..] {
            ["running", "0", "tests"] => count_counted += 1,
            ["running", _, "test" | "tests"] => return false,
            _ => {}
        }
    }
    let line_count = output.lines().count();
    assert!(count_named <= line_count);
    assert!(count_counted <= line_count);
    // Nextest without its summary says nothing either way.
    count_named <= count_counted && !output.contains("Nextest run ID")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zero tests are told from some in what cargo and nextest print, and a target with a harness
    /// of its own counts as one.
    #[test]
    fn no_tests_are_told_from_some() {
        let nextest = |count: &str| {
            format!(" Nextest run ID a\n  Summary [ 0.000s] {count} run: 0 passed, 5 skipped\n")
        };
        assert!(ran_nothing(&nextest("0 tests")));
        assert!(!ran_nothing(&nextest("1 test")));
        assert!(!ran_nothing(&nextest("10 tests")));
        assert!(!ran_nothing(" Nextest run ID a\n"), "it doesn't say");
        let none = "     Running unittests src/lib.rs (a)\n\nrunning 0 tests\n\n";
        let doctests = "   Doc-tests a\n\nrunning 0 tests\n\n";
        assert!(ran_nothing(&[none, doctests].concat()));
        assert!(!ran_nothing(
            &[none, "   Doc-tests a\n\nrunning 1 test\n"].concat()
        ));
        assert!(!ran_nothing(
            &[none, "     Running tests/own.rs (b)\n"].concat()
        ));
        assert!(
            ran_nothing("    Finished `test` profile\n"),
            "no target has any"
        );
    }

    #[test]
    fn versions_and_packages_are_written_as_nextest_does() {
        let output = "cargo-nextest 0.9.152 (26ebeda79 2026-11-13)\nrelease: 0.9.152\n";
        assert_eq!(version(output), Some((0, 9, 152)));
        assert_eq!(version("cargo-nextest 0.9.99-rc.1"), Some((0, 9, 99)));
        assert_eq!(version("error: no such command"), None);
        let names = ["a".to_owned(), "b-c".to_owned()];
        assert_eq!(packages(&names), "package(=a) | package(=b-c)");
    }

    #[test]
    fn failed_tests_are_read() {
        let output = "   Compiling demo v0.1.0\n\
            \x20       PASS [   0.016s] ( 1/24) demo jobs::moves\n\
            \x20       FAIL [  30.110s] (20/24) demo::it launch::starts\n\
            \x20       FAIL [  30.110s] (20/24) demo::it launch::starts\n\
            \x20    TIMEOUT [ 180.002s] demo region::whole\n\
            \x20    SIGABRT [   0.100s] ( 2/24) demo stops\n\
            \x20       SLOW [> 30.000s] (-----) demo::it launch::starts\n";
        let expected = "(binary_id(=demo) & test(=region::whole)) | \
                        (binary_id(=demo) & test(=stops)) | \
                        (binary_id(=demo::it) & test(=launch::starts))";
        assert_eq!(failures(output).as_deref(), Some(expected));
        assert_eq!(failures("error: could not compile `demo`"), None);
        assert_eq!(failed("FAIL [ 1.0s] (1/2) alone"), None);
    }
}
