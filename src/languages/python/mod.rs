//! Python: every per-file check from tree-sitter-python's syntax tree, comments included.

mod checks;
mod signature;
pub(crate) mod syntax;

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
    findings.retain(|finding| {
        finding.whole_file || !unparsed.get(finding.line).copied().unwrap_or(false)
    });
    (checker.comments, findings)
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
