//! Swift's per-file checks, on tree-sitter-swift, and which layer a file is in.
//!
//! A file that imports a UI framework is in the UI layer, where the rules a declarative UI
//! can't keep are relaxed (R3, R5 in a view's `body`, S8, S19) and `SwiftUI`'s own (R26) are
//! added. Every other file is core, under every rule. The layer is per file, so the edit
//! hook needs no project model, and it is the same in a package and an Xcode project.

pub mod calls;
mod checks;
mod dia;
mod mutants;
pub use mutants::mutants;
mod syntax;
pub mod tools;
pub mod xcode;

use crate::finding::Finding;
use crate::languages::Comment;
use crate::registry::Registry;

/// Every comment and finding in one Swift file. Findings in regions the parser couldn't read
/// are dropped: guardian doesn't guess at code it can't see.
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
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut checker = checks::Checker::new(
        &source,
        &registry.limits,
        layer(text),
        is_test_file(path),
        name == "main.swift" || is_script(root),
    );
    checker.walk(root);
    checker.finish();
    let unparsed = syntax::unparsed_lines(root);
    let mut findings = checker.findings;
    check_directives(&checker.comments, &mut findings);
    findings.retain(|finding| {
        finding.whole_file || !unparsed.get(finding.line).copied().unwrap_or(false)
    });
    (checker.comments, findings)
}

/// Whether a file runs code at its top level, as a script does: its top-level `var`s are
/// the script's locals, and it may print.
fn is_script(root: tree_sitter::Node<'_>) -> bool {
    let mut cursor = root.walk();
    root.named_children(&mut cursor).any(|child| {
        let kind = child.kind();
        !kind.ends_with("_declaration")
            && !["comment", "multiline_comment", "ERROR"].contains(&kind)
            && !kind.starts_with("directive")
    })
}

/// Test code: a file under a `Tests` folder, or named `…Tests.swift` or `…Test.swift`.
pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|part| part.ends_with("Tests") && !part.contains('.'))
        || name.ends_with("Tests.swift")
        || name.ends_with("Test.swift")
}

/// R10: a `swift-format-ignore` must name the swift-format rules it silences, and say which
/// guardian rule it is an exception to. `swift-format-ignore-file` silences the formatter for
/// the whole file, and needs the same.
fn check_directives(comments: &[Comment<'_>], findings: &mut Vec<Finding>) {
    for comment in comments {
        let body = comment
            .text
            .trim_start_matches('/')
            .trim_start_matches('*')
            .trim_start();
        let Some(rest) = body.strip_prefix("swift-format-ignore") else {
            continue;
        };
        let rest = rest.strip_prefix("-file").unwrap_or(rest);
        let names_rules = rest.strip_prefix(':').is_some_and(|rules| {
            rules
                .split("--")
                .next()
                .is_some_and(|rules| !rules.trim().is_empty())
        });
        let has_exception = crate::languages::typescript::has_exception_marker(rest);
        if !names_rules || !has_exception {
            let message =
                "`swift-format-ignore` must name its rules and an `<ID> exception: <reason>`";
            findings.push(Finding::at(
                "R10",
                comment.line,
                comment.column,
                message.to_owned(),
            ));
        }
    }
}

/// The frameworks whose import puts a file in the UI layer.
const UI_FRAMEWORKS: [&str; 4] = ["SwiftUI", "AppKit", "UIKit", "WatchKit"];

/// Which rules a Swift file is under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Every rule.
    Core,
    /// The rules a declarative UI can keep, plus `SwiftUI`'s own.
    Ui,
}

/// The layer of a file, from its imports. An import may carry attributes (`@preconcurrency
/// import SwiftUI`) or name one declaration (`import struct SwiftUI.Color`), and may sit
/// inside `#if canImport(UIKit)`: each counts.
pub fn layer(text: &str) -> Layer {
    let imports_ui = text.lines().any(|line| {
        let mut words = line
            .split_whitespace()
            .skip_while(|word| word.starts_with('@'));
        if words.next() != Some("import") {
            return false;
        }
        let Some(mut module) = words.next() else {
            return false;
        };
        if IMPORT_KINDS.contains(&module) {
            let Some(path) = words.next() else {
                return false;
            };
            module = path;
        }
        let root = module.split('.').next().unwrap_or(module);
        UI_FRAMEWORKS.contains(&root)
    });
    if imports_ui { Layer::Ui } else { Layer::Core }
}

/// The kinds a scoped import names: `import struct SwiftUI.Color`.
const IMPORT_KINDS: [&str; 8] = [
    "typealias",
    "struct",
    "class",
    "enum",
    "protocol",
    "let",
    "var",
    "func",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// A file is in the UI layer when it imports a UI framework, however the import is
    /// written; Foundation and a module whose name merely starts with one don't count.
    #[test]
    fn layer_comes_from_the_imports() {
        assert_eq!(layer("import Foundation\n"), Layer::Core);
        assert_eq!(layer("import SwiftUI\n"), Layer::Ui);
        assert_eq!(layer("\t@preconcurrency import AppKit\n"), Layer::Ui);
        assert_eq!(layer("import struct SwiftUI.Color\n"), Layer::Ui);
        assert_eq!(
            layer("#if canImport(UIKit)\nimport UIKit\n#endif\n"),
            Layer::Ui
        );
        assert_eq!(layer("import SwiftUIHelpers\n"), Layer::Core);
        assert_eq!(layer("// import SwiftUI\nimport Foundation\n"), Layer::Core);
        assert_eq!(layer("let text = \"import SwiftUI\"\n"), Layer::Core);
    }
}
