//! Python: every per-file check from tree-sitter-python's syntax tree, comments included.

pub mod calls;
mod mutants;
pub use mutants::mutants;
mod checks;
mod signature;
pub(crate) mod syntax;
pub mod tools;

use super::Comment;
use crate::finding::Finding;
use crate::registry::Registry;

/// Test code by its path: under a `tests/` folder, `test_*.py`, `*_test.py` or `conftest.py`.
/// Inside other files, `test_*` functions and `Test*` classes are test code too.
pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    path.starts_with("tests/")
        || path.contains("/tests/")
        || path.starts_with("test/")
        || path.contains("/test/")
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || name == "conftest.py"
}

/// The comments and the syntax findings for one file. A finding on a line the parser
/// couldn't read is dropped: guardian doesn't guess at code it can't see.
pub fn check<'a>(
    registry: &Registry,
    path: &str,
    text: &'a str,
) -> (Vec<Comment<'a>>, Vec<Finding>) {
    let Some(tree) = syntax::parse(text) else {
        return (Vec::new(), Vec::new());
    };
    let root = tree.root_node();
    let source = syntax::Source::new(text);
    let imports = syntax::imports(root, &source);
    let mut checker = checks::Checker::new(&source, imports, &registry.limits, is_test_file(path));
    checker.walk(root);
    checker.finish();
    let unparsed = syntax::unparsed_lines(root);
    let mut findings = checker.findings;
    check_suppressions(text, &checker.comments, &mut findings);
    findings.retain(|finding| {
        finding.whole_file || !unparsed.get(finding.line).copied().unwrap_or(false)
    });
    (checker.comments, findings)
}

/// R10: a `# noqa` or `# type: ignore` must name the code it silences, and say on its line
/// which rule it is an exception to and why. Ruff and mypy honour the suppression itself;
/// this keeps it from being a quiet way around them.
fn check_suppressions(text: &str, comments: &[Comment<'_>], findings: &mut Vec<Finding>) {
    let lines: Vec<&str> = text.lines().collect();
    for comment in comments {
        let Some((kind, names_code)) = suppression(comment.text) else {
            continue;
        };
        let line = lines.get(comment.line - 1).copied().unwrap_or("");
        let message = if !names_code {
            format!("`# {kind}` names no code; name the one it silences")
        } else if !has_exception_marker(line) {
            format!("`# {kind}` needs an `<ID> exception: <why>` comment on its line")
        } else {
            continue;
        };
        findings.push(Finding::at("R10", comment.line, comment.column, message));
    }
}

/// The suppression a comment holds, as Ruff and mypy read it: a `#` directly followed by
/// `noqa` (or `ruff: noqa`) or `type: ignore`. Returns its kind and whether it names a code.
fn suppression(comment: &str) -> Option<(&'static str, bool)> {
    comment.split('#').skip(1).find_map(|part| {
        let lower = part.trim_start().to_ascii_lowercase();
        let lower = lower
            .strip_prefix("ruff:")
            .or_else(|| lower.strip_prefix("flake8:"))
            .map_or(lower.as_str(), str::trim_start);
        if let Some(rest) = lower.strip_prefix("noqa") {
            Some(("noqa", rest.trim_start().starts_with(':')))
        } else {
            let rest = lower
                .strip_prefix("type:")?
                .trim_start()
                .strip_prefix("ignore")?;
            Some(("type: ignore", rest.starts_with('[')))
        }
    })
}

/// Whether the line has `R<n> exception:` or `S<n> exception:`.
fn has_exception_marker(line: &str) -> bool {
    line.match_indices(" exception:").any(|(at, _)| {
        let id = line[..at]
            .rsplit(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or("");
        let mut characters = id.chars();
        matches!(characters.next(), Some('R' | 'S'))
            && !characters.as_str().is_empty()
            && characters.all(|c| c.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_files_are_recognized() {
        assert!(is_test_file("tests/test_store.py"));
        assert!(is_test_file("src/pkg/test_store.py"));
        assert!(is_test_file("src/pkg/store_test.py"));
        assert!(is_test_file("conftest.py"));
        assert!(!is_test_file("src/pkg/store.py"));
        assert!(!is_test_file("src/pkg/contest.py"));
    }
}
