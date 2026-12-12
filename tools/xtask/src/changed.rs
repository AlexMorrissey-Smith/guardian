//! `tidy --changed[=ref]`: which lines changed since `ref` (default `HEAD`), from git. New code
//! must meet every rule even in an old file, so this mode ignores the baseline.
//!
//! A finding counts when its line changed. A finding about a whole function (R1, R4, S1, S2)
//! counts when any of the function's lines changed. R5's file-wide average counts only for new
//! files. Untracked files are new.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: process plumbing; failures come back as `Failure` values.

use crate::Failure;
use crate::lint::{Check, Finding};
use std::collections::BTreeMap;
use std::process::Command;

/// Git's empty tree: comparing with it makes every line new, for a repository with no commits.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, Default)]
pub struct ChangedFile {
    is_new: bool,
    /// Inclusive ranges of changed lines, 1-based, in the file as it is now.
    lines: Vec<(u32, u32)>,
}

/// Changed files by path, relative to the current directory.
pub type Changes = BTreeMap<String, ChangedFile>;

pub fn read_changes(base: &str) -> Result<Changes, Failure> {
    let has_base = git(&["rev-parse", "--verify", "--quiet", base]).is_ok();
    let compare_with = match (has_base, base) {
        (true, _) => base,
        (false, "HEAD") => EMPTY_TREE, // No commits yet: everything is new.
        (false, _) => return Err(Failure::Usage(format!("--changed: no commit `{base}`"))),
    };
    let diff = git(&[
        "diff",
        "--unified=0",
        "--no-color",
        "--no-prefix",
        "--relative",
        compare_with,
    ])?;
    let mut changes = parse_diff(&diff);
    for path in git(&["ls-files", "--others", "--exclude-standard"])?.lines() {
        changes.insert(
            path.to_owned(),
            ChangedFile {
                is_new: true,
                lines: Vec::new(),
            },
        );
    }
    Ok(changes)
}

fn git(arguments: &[&str]) -> Result<String, Failure> {
    let output = Command::new("git").args(arguments).output()?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(Failure::Usage(format!(
            "git {}: {message}",
            arguments.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Reads `git diff --unified=0 --no-prefix`: `--- /dev/null` marks a new file, `+++ path`
/// names it, and each `@@ -a,b +c,d @@` adds lines c through c+d-1.
pub fn parse_diff(diff: &str) -> Changes {
    let mut changes = Changes::new();
    let mut current: Option<String> = None;
    let mut is_new = false;
    for line in diff.lines() {
        if line == "--- /dev/null" {
            is_new = true;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            current = (path != "/dev/null").then(|| path.to_owned());
            if let Some(current_path) = &current {
                changes.entry(current_path.clone()).or_default().is_new = is_new;
            }
            is_new = false;
        } else if let (Some(hunk), Some(path)) = (line.strip_prefix("@@ "), &current)
            && let Some(range) = hunk_range(hunk)
        {
            changes.entry(path.clone()).or_default().lines.push(range);
        }
    }
    changes
}

/// The new-side range of a hunk header, `-a,b +c,d @@`. `None` for a pure deletion.
fn hunk_range(hunk: &str) -> Option<(u32, u32)> {
    let added = hunk.split(' ').find_map(|part| part.strip_prefix('+'))?;
    let (start, count) = match added.split_once(',') {
        Some((start, count)) => (start.parse::<u32>().ok()?, count.parse::<u32>().ok()?),
        None => (added.parse::<u32>().ok()?, 1),
    };
    let last = start.checked_add(count)?.checked_sub(1)?;
    (count > 0).then_some((start, last))
}

/// Keeps the findings on changed lines, or on functions with a changed line.
pub fn keep_changed(
    findings: Vec<Finding>,
    function_lines: &[(u32, u32)],
    file: Option<&ChangedFile>,
) -> Vec<Finding> {
    let Some(file) = file else {
        return Vec::new();
    };
    if file.is_new {
        return findings;
    }
    let overlaps = |(first, last): (u32, u32)| {
        file.lines
            .iter()
            .any(|&(start, end)| start <= last && first <= end)
    };
    findings
        .into_iter()
        .filter(|finding| finding.check != Check::R5)
        .filter(|finding| {
            let function = function_lines
                .iter()
                .find(|(first, _)| *first == finding.line);
            overlaps((finding.line, finding.line)) || function.is_some_and(|&range| overlaps(range))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_gives_new_files_and_added_ranges() {
        let diff = "diff --git src/a.rs src/a.rs\n--- src/a.rs\n+++ src/a.rs\n\
                    @@ -3,0 +4,2 @@ fn f() {\n+x\n+y\n@@ -9 +11 @@\n-a\n+b\n@@ -20,2 +21,0 @@\n\
                    diff --git src/b.rs src/b.rs\nnew file mode 100644\n--- /dev/null\n\
                    +++ src/b.rs\n@@ -0,0 +1,3 @@\n";
        let changes = parse_diff(diff);
        let a = &changes["src/a.rs"];
        assert!(!a.is_new);
        assert_eq!(a.lines, vec![(4, 5), (11, 11)]);
        assert!(changes["src/b.rs"].is_new);
    }

    #[test]
    fn findings_count_on_changed_lines_and_changed_functions() {
        let make = |line, check| Finding {
            line,
            check,
            message: String::new(),
        };
        let findings = vec![
            make(1, Check::R5),
            make(4, Check::R2),
            make(10, Check::R4),
            make(30, Check::R2),
        ];
        let file = ChangedFile {
            is_new: false,
            lines: vec![(4, 4), (12, 12)],
        };
        let kept = keep_changed(findings.clone(), &[(10, 20)], Some(&file));
        let lines: Vec<u32> = kept.iter().map(|finding| finding.line).collect();
        assert_eq!(lines, vec![4, 10]);
        let new_file = ChangedFile {
            is_new: true,
            lines: Vec::new(),
        };
        assert_eq!(
            keep_changed(findings.clone(), &[], Some(&new_file)).len(),
            4
        );
        assert!(keep_changed(findings, &[], None).is_empty());
    }
}
