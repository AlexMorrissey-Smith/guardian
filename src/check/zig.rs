//! `zig fmt --check` as a step of `check`.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::run_checked;
use crate::languages;
use crate::project::Project;
use crate::registry::Language;
use crate::report::append;
use std::path::Path;

const NAME: &str = "zig-fmt";

/// Whether any Zig source under `root` declares a test: `zig build test` succeeds in silence with
/// none. Sources that can't be listed or read are taken to have one.
pub fn has_tests(project: &Project, root: &Path) -> bool {
    assert!(root.is_absolute(), "a build's root is a whole path");
    let folder = project.relative(root).unwrap_or_else(|| ".".to_owned());
    let Ok(sources) = project.sources(&[folder]) else {
        return true;
    };
    assert!(sources.iter().all(|path| !path.starts_with('/')));
    let mut sources = sources.iter();
    sources.any(|path| {
        if languages::detect(path) != Some(Language::Zig) {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(project.root.join(path)) else {
            return true;
        };
        text.lines().any(declares_test)
    })
}

/// Whether a line starts a declaration such as `test "name" {`, `test name {` or `test {`.
fn declares_test(line: &str) -> bool {
    assert!(!line.contains('\n'), "it is one line");
    let rest = line.trim_start().strip_prefix("test");
    let is_declared = rest.is_some_and(|rest| rest.starts_with([' ', '{', '"']));
    assert!(!is_declared || line.contains("test"));
    is_declared
}

/// Whether `zig fmt` would leave the Zig files changed since `base` as they are. Like the
/// rules, it is asked only of what changed: a project that never ran it isn't held to it at
/// once. A project with no such file has no such step.
pub fn format(project: &Project, base: &str, steps: &mut String) -> Result<bool, String> {
    if !project.languages()?.contains(&Language::Zig) {
        return Ok(true);
    }
    let mut files = Vec::new();
    for path in crate::git::changed(&project.root, base, &[".".to_owned()])?.into_keys() {
        let is_zig = languages::detect(&path) == Some(Language::Zig);
        if is_zig && project.root.join(&path).is_file() && !project.is_ignored(&path)? {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Ok(true);
    }
    files.sort();
    let mut argv = vec!["zig".to_owned(), "fmt".to_owned(), "--check".to_owned()];
    argv.extend(files.iter().cloned());
    assert!(argv.len() > 3, "without a file, it would read stdin");
    let is_clean = |status| status == Some(0);
    let passed = run_checked(Language::Zig, &project.root, NAME, &argv, is_clean, steps);
    if !passed {
        let shown = files.join(" ");
        append(steps, format_args!("    `zig fmt {shown}` fixes layout\n"));
    }
    assert!(steps.ends_with('\n'), "each step says how it went");
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_declaration_is_known() {
        for line in ["test \"a\" {", "test a {", "    test {", "test{"] {
            assert!(declares_test(line), "{line}");
        }
        for line in ["// test a", "testing(a);", "const test_a = 1;", ""] {
            assert!(!declares_test(line), "{line}");
        }
    }
}
