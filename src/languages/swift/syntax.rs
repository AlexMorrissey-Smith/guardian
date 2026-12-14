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

/// The arguments a call writes: the labels in its parentheses, `""` for an unlabeled one,
/// and its trailing closures, whose labels it doesn't always write.
#[derive(Debug, Default)]
pub struct Arguments<'a> {
    pub labels: Vec<&'a str>,
    pub trailing: usize,
}

/// A call's arguments, from its `call_suffix`. None for a subscript, `name[key]`.
pub fn arguments<'a>(suffix: Node<'_>, source: &Source<'a>) -> Option<Arguments<'a>> {
    if suffix.kind() != "call_suffix" {
        return None;
    }
    let mut found = Arguments::default();
    let mut cursor = suffix.walk();
    for part in suffix.named_children(&mut cursor) {
        match part.kind() {
            "value_arguments" if source.text_of(part).starts_with('[') => return None,
            "value_arguments" => {
                let mut arguments = part.walk();
                found.labels = part
                    .named_children(&mut arguments)
                    .filter(|argument| argument.kind() == "value_argument")
                    .map(|argument| {
                        argument
                            .child_by_field_name("name")
                            .map_or("", |label| source.text_of(label))
                    })
                    .collect();
            }
            "lambda_literal" => found.trailing += 1,
            _ => {}
        }
    }
    Some(found)
}

/// What a function takes: the label a call writes for each parameter, `""` for none, and
/// whether a call may leave some out (a default value, or a variadic parameter).
#[derive(Debug, Default)]
pub struct Signature<'a> {
    pub labels: Vec<&'a str>,
    pub is_flexible: bool,
}

impl Signature<'_> {
    /// Whether a call's arguments fit: its labels in order, and as many arguments as
    /// parameters unless some can be left out.
    pub fn accepts(&self, arguments: &Arguments<'_>) -> bool {
        let count = arguments.labels.len() + arguments.trailing;
        let mut parameters = self.labels.iter();
        let in_order = arguments
            .labels
            .iter()
            .all(|label| parameters.any(|parameter| parameter == label));
        let fits = if self.is_flexible {
            count <= self.labels.len()
        } else {
            count == self.labels.len()
        };
        in_order && fits
    }
}

/// A function's, initializer's or subscript's signature.
pub fn signature<'a>(declaration: Node<'_>, source: &Source<'a>) -> Signature<'a> {
    let mut cursor = declaration.walk();
    let parameters: Vec<Node<'_>> = declaration
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "parameter")
        .collect();
    let labels = parameters
        .iter()
        .map(|parameter| {
            let label = parameter
                .child_by_field_name("external_name")
                .or_else(|| parameter.child_by_field_name("name"))
                .map_or("", |label| source.text_of(label));
            if label == "_" { "" } else { label }
        })
        .collect();
    let is_variadic = parameters
        .iter()
        .any(|parameter| source.text_of(*parameter).ends_with("..."));
    Signature {
        labels,
        is_flexible: is_variadic || declaration.child_by_field_name("default_value").is_some(),
    }
}

/// Whether a node is in a closure that runs later, not during the call that made it: one
/// that captures (`[weak self] in`), or one given to `Task` or a dispatch queue. A call from
/// there back to its function is a callback, not recursion.
pub fn in_callback(node: Node<'_>, function_start: usize, source: &Source<'_>) -> bool {
    let mut current = node;
    for _ in 0..NESTING_MAX {
        let Some(parent) = current.parent() else {
            return false;
        };
        if parent.start_byte() < function_start {
            return false;
        }
        if parent.kind() == "lambda_literal" {
            if parent.child_by_field_name("captures").is_some() {
                return true;
            }
            let deferred = parent
                .parent()
                .and_then(|suffix| suffix.parent())
                .and_then(|call| callee(call, source))
                .is_some_and(|name| name.starts_with("Task") || name.contains("async"));
            if deferred {
                return true;
            }
        }
        current = parent;
    }
    false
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
