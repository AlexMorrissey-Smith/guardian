//! One TypeScript or JavaScript file's syntax, from tree-sitter-typescript: the tree, the
//! lines the parser couldn't read, and the names the module imports.

pub use crate::languages::tree::Source;
use tree_sitter::{Node, Parser, Tree};

/// Which of tree-sitter-typescript's two grammars reads a file. JavaScript has no `<T>x`
/// casts, so the TSX grammar reads it, JSX included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    TypeScript,
    Tsx,
}

impl Dialect {
    pub fn of(path: &str) -> Dialect {
        let is_plain_typescript = [".ts", ".mts", ".cts"]
            .iter()
            .any(|extension| path.ends_with(extension));
        if is_plain_typescript {
            Dialect::TypeScript
        } else {
            Dialect::Tsx
        }
    }
}

/// Whether a file is JavaScript, whose types (if any) are in `JSDoc` comments.
pub fn is_javascript(path: &str) -> bool {
    [".js", ".jsx", ".mjs", ".cjs"]
        .iter()
        .any(|extension| path.ends_with(extension))
}

/// Parses a module. tree-sitter recovers from errors, so a half-typed file still gives a
/// tree; None only if the parser itself fails.
pub fn parse(text: &str, dialect: Dialect) -> Option<Tree> {
    let language = match dialect {
        Dialect::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        Dialect::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
    };
    let mut parser = Parser::new();
    parser
        .set_language(&language.into())
        .expect("the compiled-in grammar matches tree-sitter's version");
    parser.parse(text, None)
}

/// The node kinds that are a function, method or class: the unit a parse error spoils.
pub const DEFINITIONS: [&str; 9] = [
    "function_declaration",
    "generator_function_declaration",
    "function_expression",
    "generator_function",
    "arrow_function",
    "method_definition",
    "class_declaration",
    "abstract_class_declaration",
    "class",
];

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

/// More levels of nesting than any real file has.
const NESTING_MAX: usize = 100_000;

/// The innermost function or class around a node, or else its top-level statement.
fn enclosing_definition(node: Node<'_>) -> Node<'_> {
    let mut current = node;
    // Each step goes up one level, and a tree is far shallower than this bound.
    for _ in 0..NESTING_MAX {
        let Some(parent) = current.parent() else {
            return current;
        };
        if DEFINITIONS.contains(&current.kind()) || parent.kind() == "program" {
            return current;
        }
        current = parent;
    }
    current
}

/// The local names the module's `import` statements bind: `a` in `import a from "m"`,
/// `import * as a from "m"` and `import { b as a } from "m"`.
pub fn imported_names<'a>(root: Node<'_>, source: &Source<'a>) -> Vec<&'a str> {
    let mut names = Vec::new();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        if statement.kind() != "import_statement" {
            continue;
        }
        let mut clauses = statement.walk();
        for clause in statement.named_children(&mut clauses) {
            if clause.kind() == "import_clause" {
                read_import_clause(clause, source, &mut names);
            }
        }
    }
    names
}

fn read_import_clause<'a>(clause: Node<'_>, source: &Source<'a>, names: &mut Vec<&'a str>) {
    let mut cursor = clause.walk();
    for part in clause.named_children(&mut cursor) {
        match part.kind() {
            "identifier" => names.push(source.text_of(part)),
            "namespace_import" => {
                if let Some(name) = part.named_child(0) {
                    names.push(source.text_of(name));
                }
            }
            "named_imports" => {
                let mut specifiers = part.walk();
                for specifier in part.named_children(&mut specifiers) {
                    let local = specifier
                        .child_by_field_name("alias")
                        .or_else(|| specifier.child_by_field_name("name"));
                    if let Some(local) = local {
                        names.push(source.text_of(local));
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialects_follow_the_extension() {
        assert_eq!(Dialect::of("src/a.ts"), Dialect::TypeScript);
        assert_eq!(Dialect::of("src/a.d.ts"), Dialect::TypeScript);
        assert_eq!(Dialect::of("src/a.cts"), Dialect::TypeScript);
        assert_eq!(Dialect::of("src/a.tsx"), Dialect::Tsx);
        assert_eq!(Dialect::of("src/a.mjs"), Dialect::Tsx);
        assert!(is_javascript("src/a.cjs"));
        assert!(!is_javascript("src/a.ts"));
    }

    #[test]
    fn imports_are_read() {
        let text = "import a from \"a\";\nimport * as b from \"b\";\nimport { c, d as e } from \"c\";\nimport type { F } from \"f\";\nimport \"side-effect\";\n";
        let tree = parse(text, Dialect::TypeScript).expect("parses");
        let source = Source::new(text);
        assert_eq!(
            imported_names(tree.root_node(), &source),
            ["a", "b", "c", "e", "F"]
        );
    }

    /// A parse error spoils the whole function around it, and nothing else.
    #[test]
    fn errors_spoil_their_function() {
        let text = "function good(): void {}\nfunction bad(): void {\n    const x = (;\n}\nconst after = 1;\n";
        let tree = parse(text, Dialect::TypeScript).expect("parses");
        let lines = unparsed_lines(tree.root_node());
        assert!(!lines[1], "{lines:?}");
        assert!(lines[2] && lines[3] && lines[4], "{lines:?}");
        assert!(!lines[5], "{lines:?}");
    }
}
