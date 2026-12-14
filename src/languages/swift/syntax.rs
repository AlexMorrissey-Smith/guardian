//! One Swift file's syntax, from tree-sitter-swift: the tree, and the lines the parser
//! couldn't read.

pub use crate::languages::tree::Source;
use tree_sitter::{Node, Parser, Tree};

/// Parses a file. tree-sitter recovers from errors, so a half-typed file still gives a tree;
/// None only if the parser itself fails.
pub fn parse(text: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_swift::LANGUAGE.into())
        .expect("the compiled-in grammar matches tree-sitter's version");
    parser.parse(text, None)
}

/// The node kinds that are a function, property or type: the unit a parse error spoils.
const DEFINITIONS: [&str; 7] = [
    "function_declaration",
    "init_declaration",
    "deinit_declaration",
    "subscript_declaration",
    "property_declaration",
    "class_declaration",
    "protocol_declaration",
];

/// More levels of nesting than any real file has.
const NESTING_MAX: usize = 100_000;

/// The lines inside regions the parser couldn't read: guardian reports nothing there, rather
/// than guess at code it can't see. The parser recovers by inventing tokens, so the whole
/// function or type around an error is unread, not just the error itself.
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

/// The innermost function, property or type around a node, else its top-level statement.
fn enclosing_definition(node: Node<'_>) -> Node<'_> {
    let mut current = node;
    // Each step goes up one level, and a tree is far shallower than this bound.
    for _ in 0..NESTING_MAX {
        let Some(parent) = current.parent() else {
            return current;
        };
        if DEFINITIONS.contains(&current.kind()) || parent.kind() == "source_file" {
            return current;
        }
        current = parent;
    }
    current
}

/// The attribute names on a declaration: `Test` for `@Test("adds")`, `State` for `@State`.
pub fn attributes<'a>(declaration: Node<'_>, source: &Source<'a>) -> Vec<&'a str> {
    let mut names = Vec::new();
    let mut cursor = declaration.walk();
    for child in declaration.named_children(&mut cursor) {
        if child.kind() != "modifiers" {
            continue;
        }
        let mut modifiers = child.walk();
        for modifier in child.named_children(&mut modifiers) {
            if modifier.kind() == "attribute"
                && let Some(name) = modifier.named_child(0)
            {
                names.push(source.text_of(name));
            }
        }
    }
    names
}

/// The text of each modifier keyword on a declaration: `private`, `static`, `final`.
pub fn modifier_words<'a>(declaration: Node<'_>, source: &Source<'a>) -> Vec<&'a str> {
    let mut words = Vec::new();
    let mut cursor = declaration.walk();
    for child in declaration.named_children(&mut cursor) {
        if child.kind() != "modifiers" {
            continue;
        }
        let mut modifiers = child.walk();
        for modifier in child.named_children(&mut modifiers) {
            if modifier.kind() != "attribute" {
                words.push(source.text_of(modifier));
            }
        }
    }
    words
}

/// The types a type declaration inherits or conforms to, by their written names.
pub fn inherited<'a>(declaration: Node<'_>, source: &Source<'a>) -> Vec<&'a str> {
    let mut names = Vec::new();
    let mut cursor = declaration.walk();
    for child in declaration.named_children(&mut cursor) {
        if child.kind() == "inheritance_specifier"
            && let Some(inherited) = child.named_child(0)
        {
            names.push(source.text_of(inherited));
        }
    }
    names
}

/// The name a call calls: `f` for `f()`, `a.b.f` for `a.b.f()`, and `.f` for `.f()`.
pub fn callee<'a>(call: Node<'_>, source: &Source<'a>) -> Option<&'a str> {
    let function = call.named_child(0)?;
    match function.kind() {
        "simple_identifier" | "navigation_expression" | "prefix_expression" => {
            Some(source.text_of(function))
        }
        _ => None,
    }
}

/// The last part of a dotted name: `asyncAfter` in `DispatchQueue.main.asyncAfter`.
pub fn last_part(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parse error spoils the whole function around it, and nothing else.
    #[test]
    fn errors_spoil_their_function() {
        let text = "func good() {}\nfunc bad() {\n\tlet x = (\n}\nlet after = 1\n";
        let tree = parse(text).expect("parses");
        let lines = unparsed_lines(tree.root_node());
        assert!(!lines[1], "{lines:?}");
        assert!(lines[2], "{lines:?}");
        assert!(lines[3], "{lines:?}");
        assert!(!lines[5], "{lines:?}");
    }

    /// Attributes, modifiers and inherited types are read by name.
    #[test]
    fn declarations_are_read() {
        let text = "@MainActor final class A: B, View { @State private static var x = 0 }\n";
        let tree = parse(text).expect("parses");
        let source = Source::new(text);
        let class = tree.root_node().named_child(0).expect("a class");
        assert_eq!(attributes(class, &source), ["MainActor"]);
        assert_eq!(modifier_words(class, &source), ["final"]);
        assert_eq!(inherited(class, &source), ["B", "View"]);
        assert_eq!(last_part("DispatchQueue.main.asyncAfter"), "asyncAfter");
    }
}
