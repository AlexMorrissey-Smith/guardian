//! One Python file's syntax, from tree-sitter-python: the tree, positions as editors show
//! them, the lines the parser couldn't read, and the names the module imports.

use tree_sitter::{Node, Parser, Tree};

/// Parses a module. tree-sitter recovers from errors, so a half-typed file still gives a
/// tree; None only if the parser itself fails.
pub fn parse(text: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .expect("the compiled-in grammar matches tree-sitter's version");
    parser.parse(text, None)
}

/// The source, for turning nodes into text and 1-based positions.
#[derive(Debug)]
pub struct Source<'a> {
    pub text: &'a str,
    /// The byte offset where each line starts.
    line_starts: Vec<usize>,
}

impl<'a> Source<'a> {
    pub fn new(text: &'a str) -> Source<'a> {
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Source { text, line_starts }
    }

    pub fn text_of(&self, node: Node<'_>) -> &'a str {
        self.text.get(node.byte_range()).unwrap_or("")
    }

    /// The node's first line, 1-based.
    pub fn line(node: Node<'_>) -> usize {
        node.start_position().row + 1
    }

    /// The node's last line, 1-based. A node ending at a line's start ends on the line before.
    pub fn line_last(node: Node<'_>) -> usize {
        let end = node.end_position();
        if end.column == 0 && end.row > node.start_position().row {
            end.row
        } else {
            end.row + 1
        }
    }

    /// The node's column, 1-based, in characters.
    pub fn column(&self, node: Node<'_>) -> usize {
        let row = node.start_position().row;
        let line_start = self.line_starts.get(row).copied().unwrap_or(0);
        let start = node.start_byte().max(line_start);
        self.text
            .get(line_start..start)
            .map_or(1, |before| before.chars().count() + 1)
    }
}

/// The lines inside regions the parser couldn't read: guardian reports nothing there,
/// rather than guess at code it can't see. The parser recovers by inventing tokens, so
/// a whole function or class around an error is unread, not just the error itself.
pub fn unparsed_lines(root: Node<'_>) -> Vec<bool> {
    let mut lines = vec![false; root.end_position().row + 2];
    if !root.has_error() {
        return lines;
    }
    let mut stack = vec![root];
    // Each node is visited once, so the tree's size bounds the walk.
    for _ in 0..=root.descendant_count() {
        let Some(node) = stack.pop() else {
            break;
        };
        if node.is_error() || node.is_missing() {
            let spoiled = enclosing_definition(node);
            let first = spoiled.start_position().row;
            let last = spoiled.end_position().row;
            for line in &mut lines[first + 1..=last + 1] {
                *line = true;
            }
            continue;
        }
        if node.has_error() {
            let mut cursor = node.walk();
            stack.extend(node.children(&mut cursor));
        }
    }
    lines
}

/// More levels of nesting than any real Python file has.
const NESTING_MAX: usize = 100_000;

/// The innermost function or class around a node, or else its top-level statement.
fn enclosing_definition(node: Node<'_>) -> Node<'_> {
    let mut current = node;
    // Each step goes up one level. Python's own parser refuses nesting deeper than a
    // few hundred levels; this bound is far past it.
    for _ in 0..NESTING_MAX {
        let Some(parent) = current.parent() else {
            return current;
        };
        let is_definition = ["function_definition", "class_definition"].contains(&current.kind());
        if is_definition || parent.kind() == "module" {
            return current;
        }
        current = parent;
    }
    current
}

/// The names a module imports at its top level, as far as the checks care.
#[derive(Debug, Default)]
pub struct Imports<'a> {
    /// Local names bound to modules: `import os` binds `os`; `import a.b as c` binds `c`.
    pub modules: Vec<&'a str>,
    /// Local names bound by `from <module> import <name> [as <local>]`, with their module
    /// and original name.
    pub names: Vec<(&'a str, &'a str, &'a str)>,
}

impl<'a> Imports<'a> {
    /// The module and original name a local name was imported as.
    pub fn origin(&self, local: &str) -> Option<(&'a str, &'a str)> {
        self.names
            .iter()
            .find(|(name, _, _)| *name == local)
            .map(|&(_, module, original)| (module, original))
    }

    pub fn is_module(&self, local: &str) -> bool {
        self.modules.contains(&local)
    }
}

/// Reads the top-level `import` and `from ... import` statements.
pub fn imports<'a>(root: Node<'_>, source: &Source<'a>) -> Imports<'a> {
    let mut imports = Imports::default();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        match statement.kind() {
            "import_statement" => read_import(statement, source, &mut imports),
            "import_from_statement" => read_from_import(statement, source, &mut imports),
            _ => {}
        }
    }
    imports
}

fn read_import<'a>(statement: Node<'_>, source: &Source<'a>, imports: &mut Imports<'a>) {
    let mut cursor = statement.walk();
    for name in statement.children_by_field_name("name", &mut cursor) {
        let local = match name.kind() {
            "aliased_import" => name
                .child_by_field_name("alias")
                .map(|alias| source.text_of(alias)),
            // `import a.b` binds `a`.
            _ => source.text_of(name).split('.').next(),
        };
        if let Some(local) = local {
            imports.modules.push(local);
        }
    }
}

fn read_from_import<'a>(statement: Node<'_>, source: &Source<'a>, imports: &mut Imports<'a>) {
    let Some(module) = statement.child_by_field_name("module_name") else {
        return;
    };
    let module = source.text_of(module);
    let mut cursor = statement.walk();
    for name in statement.children_by_field_name("name", &mut cursor) {
        let (original, local) = match name.kind() {
            "aliased_import" => {
                let original = name
                    .child_by_field_name("name")
                    .map(|node| source.text_of(node));
                let alias = name
                    .child_by_field_name("alias")
                    .map(|node| source.text_of(node));
                (original.unwrap_or(""), alias.unwrap_or(""))
            }
            _ => (source.text_of(name), source.text_of(name)),
        };
        if !local.is_empty() {
            imports.names.push((local, module, original));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_are_read() {
        let text =
            "import os\nimport a.b\nimport c.d as e\nfrom typing import Any as Anything, cast\n";
        let tree = parse(text).expect("parses");
        let source = Source::new(text);
        let imports = imports(tree.root_node(), &source);
        assert_eq!(imports.modules, ["os", "a", "e"]);
        assert_eq!(imports.origin("Anything"), Some(("typing", "Any")));
        assert_eq!(imports.origin("cast"), Some(("typing", "cast")));
        assert_eq!(imports.origin("os"), None);
    }

    #[test]
    fn unparsed_lines_are_marked() {
        let text = "def f():\n    return 1\n\ndef g(:\n    pass\n";
        let tree = parse(text).expect("parses");
        let lines = unparsed_lines(tree.root_node());
        assert!(!lines[1]);
        assert!(lines[4]);
        assert!(lines[5], "the whole function around an error is unread");
    }
}
