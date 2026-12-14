//! TypeScript and JavaScript: every per-file check from tree-sitter-typescript's syntax tree,
//! comments included.

pub mod calls;
mod checks;
mod mutants;
pub use mutants::mutants;
mod signature;
pub(crate) mod syntax;
pub mod tools;

use super::Comment;
use crate::finding::Finding;
use crate::registry::Registry;

/// Test code by its path: under a `test/`, `tests/`, `__tests__/` or `__mocks__/` folder, or
/// a file named `*.test.*` or `*.spec.*`.
pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let in_folder = |folder: &str| {
        path.starts_with(&format!("{folder}/")) || path.contains(&format!("/{folder}/"))
    };
    ["test", "tests", "__tests__", "__mocks__"]
        .iter()
        .any(|folder| in_folder(folder))
        || name.contains(".test.")
        || name.contains(".spec.")
}

/// The comments and the syntax findings for one file. A finding on a line the parser
/// couldn't read is dropped: guardian doesn't guess at code it can't see.
pub fn check<'a>(
    registry: &Registry,
    path: &str,
    text: &'a str,
) -> (Vec<Comment<'a>>, Vec<Finding>) {
    let Some(tree) = syntax::parse(text, syntax::Dialect::of(path)) else {
        return (Vec::new(), Vec::new());
    };
    let root = tree.root_node();
    let source = syntax::Source::new(text);
    let imported = syntax::imported_names(root, &source);
    let mut checker = checks::Checker::new(
        &source,
        imported,
        &registry.limits,
        is_test_file(path),
        syntax::is_javascript(path),
    );
    checker.walk(root);
    checker.finish();
    let unparsed = syntax::unparsed_lines(root);
    let mut findings = checker.findings;
    check_directives(text, &checker.comments, &mut findings);
    findings.retain(|finding| {
        finding.whole_file || !unparsed.get(finding.line).copied().unwrap_or(false)
    });
    (checker.comments, findings)
}

/// R10: `@ts-ignore` and `@ts-nocheck` silence the type checker unseen; `@ts-expect-error`
/// and a lint directive must say which rule they are an exception to, and a lint directive
/// must name the lint rules it silences.
fn check_directives(text: &str, comments: &[Comment<'_>], findings: &mut Vec<Finding>) {
    let lines: Vec<&str> = text.lines().collect();
    for comment in comments {
        let line = lines.get(comment.line - 1).copied().unwrap_or("");
        let body = comment
            .text
            .trim_start_matches('/')
            .trim_start_matches('*')
            .trim_start();
        let message = if body.starts_with("@ts-ignore") || body.starts_with("@ts-nocheck") {
            let directive = body.split_whitespace().next().unwrap_or(body);
            Some(format!(
                "`{directive}` silences the type checker; fix the error, or `@ts-expect-error` with an exception"
            ))
        } else if body.starts_with("@ts-expect-error") {
            (!has_exception_marker(comment.text)).then(|| {
                "`@ts-expect-error` needs an `<ID> exception: <why>` in the same comment".to_owned()
            })
        } else if let Some((directive, rules)) = checks::lint_directive(comment.text) {
            if rules.is_empty() {
                Some(format!(
                    "`{directive}` names no rule; name the ones it silences"
                ))
            } else {
                (!has_exception_marker(line) && !has_exception_marker(comment.text))
                    .then(|| format!("`{directive}` needs an `<ID> exception: <why>` after `--`"))
            }
        } else {
            None
        };
        if let Some(message) = message {
            findings.push(Finding::at("R10", comment.line, comment.column, message));
        }
    }
}

/// Whether the text has `R<n> exception:` or `S<n> exception:`.
pub(crate) fn has_exception_marker(text: &str) -> bool {
    text.match_indices(" exception:").any(|(at, _)| {
        let id = text[..at]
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
        assert!(is_test_file("test/store.test.ts"));
        assert!(is_test_file("src/store.spec.tsx"));
        assert!(is_test_file("src/__tests__/store.ts"));
        assert!(is_test_file("packages/a/tests/helpers.js"));
        assert!(!is_test_file("src/store.ts"));
        assert!(!is_test_file("src/testing.ts"));
        assert!(!is_test_file("src/contest/a.ts"));
    }
}
