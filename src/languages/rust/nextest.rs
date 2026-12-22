//! cargo-nextest, for a project that is set up for it. It runs each test in a process of its own,
//! which `cargo test` doesn't: tests that count what their process does, or change its
//! environment, fail there beside each other. It also runs every package's tests side by side.
//!
//! R3 exception: a short-lived tool, which allocates what each command needs.

use super::cargo::Workspace;
use std::collections::BTreeSet;
use std::process::Command;

/// Where a project sets nextest up.
const CONFIG: &str = ".config/nextest.toml";
/// How its output starts the line of a test that failed, before the time it took. A test that
/// crashed has the signal's name.
const FAILURES: [&str; 3] = ["FAIL", "TIMEOUT", "SIG"];
/// More failures than this and all of the tests run again: the command would be too long.
const RERUN_MAX: usize = 500;

/// Whether the project's tests are to run with it: it has a configuration, and it is installed.
pub fn is_wanted(workspace: &Workspace) -> bool {
    assert!(workspace.root.is_absolute(), "cargo gives whole paths");
    assert!(!CONFIG.starts_with('/'), "it is inside the workspace");
    if !workspace.root.join(CONFIG).is_file() {
        return false;
    }
    let mut command = Command::new("cargo");
    command.args(["nextest", "--version"]);
    let is_installed =
        crate::process::output(&mut command).is_ok_and(|output| output.status.success());
    if !is_installed {
        eprintln!(
            "guardian: {CONFIG} is there, but cargo-nextest isn't installed: using cargo test"
        );
    }
    is_installed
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

#[cfg(test)]
mod tests {
    use super::*;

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
