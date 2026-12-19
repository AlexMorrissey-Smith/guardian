//! What one file declares, and what refers to it: zlint's symbol table, on tree-sitter. It sees
//! code that Zig's compiler skips, because nothing calls it yet.
//!
//! Zig makes this simpler than it is elsewhere. No name may shadow another that is in scope, so
//! inside the container that declares it a bare name always means that declaration.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::syntax::{children, line_of};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Names the standard library or the compiler looks for in a root file.
const LOOKED_FOR: [&str; 4] = ["main", "panic", "std_options", "std_options_debug_io"];

/// A function with a body.
#[derive(Debug, Clone, Copy)]
pub struct Function<'t> {
    pub node: Node<'t>,
    pub is_test: bool,
}

#[derive(Debug)]
struct Declaration<'a> {
    name: &'a str,
    line: usize,
    is_pub: bool,
    /// The bytes of the declaration, and of the container it is in.
    span: std::ops::Range<usize>,
    container: std::ops::Range<usize>,
}

#[derive(Debug, Default)]
pub struct Symbols<'a, 't> {
    /// By their names inside the file, such as `List.append`, with the names of the containers
    /// around them.
    pub functions: HashMap<String, Function<'t>>,
    /// Names for a whole file, with its path as written: `const geometry = @import("a.zig");`.
    pub imports: HashMap<&'a str, &'a str>,
    /// Other names for something, such as `const Rect = geometry.Rect;`.
    pub aliases: HashMap<&'a str, &'a str>,
    declarations: Vec<Declaration<'a>>,
    /// Where each bare name is used, and each name after a `.`.
    names: HashMap<&'a str, Vec<usize>>,
    members: HashMap<&'a str, Vec<usize>>,
    strings: HashSet<&'a str>,
}

impl<'a, 't> Symbols<'a, 't> {
    pub fn new(root: Node<'t>, text: &'a str) -> Symbols<'a, 't> {
        let mut symbols = Symbols::default();
        // Each node, with the name and the bytes of its container and whether a test holds it.
        let mut stack = vec![(root, String::new(), root.byte_range(), false)];
        while let Some((node, path, container, in_test)) = stack.pop() {
            let word = &text[node.byte_range()];
            let mut inner = (path, container, in_test);
            match node.kind() {
                "identifier" => {
                    let is_member = text[..node.start_byte()].ends_with('.')
                        && !text[..node.start_byte()].ends_with("..");
                    let uses = if is_member {
                        &mut symbols.members
                    } else {
                        &mut symbols.names
                    };
                    uses.entry(word).or_default().push(node.start_byte());
                }
                "string_content" => {
                    symbols.strings.insert(word);
                }
                "test_declaration" => inner.2 = true,
                "function_declaration" => symbols.add_function(node, text, &inner),
                "variable_declaration" => {
                    let name = symbols.add_variable(node, text, &inner.1);
                    if let Some(name) = name {
                        inner.0 = join(&inner.0, name);
                    }
                }
                "struct_declaration" | "union_declaration" | "enum_declaration"
                | "opaque_declaration" => inner.1 = node.byte_range(),
                _ => {}
            }
            for child in children(node) {
                stack.push((child, inner.0.clone(), inner.1.clone(), inner.2));
            }
        }
        symbols
    }

    fn add_function(
        &mut self,
        node: Node<'t>,
        text: &'a str,
        (path, container, is_inside): &(String, std::ops::Range<usize>, bool),
    ) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = &text[name.byte_range()];
        let before = &text[node.start_byte()..];
        let before = before.split("fn ").next().unwrap_or("");
        // C or the linker can use what is `extern` or `export`.
        let is_outside = before.contains("export") || before.contains("extern");
        self.declarations.push(Declaration {
            name,
            line: line_of(node),
            is_pub: is_outside || before.contains("pub "),
            span: node.byte_range(),
            container: container.clone(),
        });
        if node.child_by_field_name("body").is_some() && !node.has_error() {
            let is_test = *is_inside || name.starts_with("test");
            self.functions
                .insert(join(path, name), Function { node, is_test });
        }
    }

    /// Adds a container's declaration, and gives its name when it names a container.
    fn add_variable(
        &mut self,
        node: Node<'t>,
        text: &'a str,
        container: &std::ops::Range<usize>,
    ) -> Option<&'a str> {
        let is_member = node.parent().is_some_and(|parent| {
            parent.kind() == "source_file" || parent.kind().ends_with("_declaration")
        });
        if !is_member {
            return None;
        }
        let parts = children(node);
        let keyword = parts
            .iter()
            .position(|part| matches!(part.kind(), "const" | "var"))?;
        let name = parts[keyword + 1..]
            .iter()
            .find(|part| part.kind() == "identifier")?;
        let name = &text[name.byte_range()];
        let before = &parts[..keyword];
        self.declarations.push(Declaration {
            name,
            line: line_of(node),
            is_pub: before
                .iter()
                .any(|part| matches!(part.kind(), "pub" | "export" | "extern")),
            span: node.byte_range(),
            container: container.clone(),
        });
        let equals = parts.iter().position(|part| part.kind() == "=")?;
        let value = parts.get(equals + 1)?;
        let value_text = &text[value.byte_range()];
        let imported = value_text.strip_prefix("@import(\"");
        if let Some(path) = imported.and_then(|rest| rest.strip_suffix("\")")) {
            self.imports.insert(name, path);
        } else if matches!(value.kind(), "field_expression" | "identifier") {
            self.aliases.insert(name, value_text);
        }
        value.kind().ends_with("_declaration").then_some(name)
    }

    /// The private declarations that nothing in the file uses. Nothing outside it can.
    pub fn unused(&self) -> Vec<(&'a str, usize)> {
        let is_used = |declaration: &Declaration<'_>| {
            let outside = |at: usize| !declaration.span.contains(&at);
            let by_name = self.names.get(declaration.name).into_iter().flatten();
            let by_member = self.members.get(declaration.name).into_iter().flatten();
            by_name
                .filter(|&&at| outside(at))
                .any(|at| declaration.container.contains(at))
                || by_member.copied().any(outside)
                || self.strings.contains(declaration.name)
        };
        let mut unused: Vec<(&str, usize)> = self
            .declarations
            .iter()
            .filter(|declaration| !declaration.is_pub && !declaration.name.starts_with('_'))
            .filter(|declaration| !LOOKED_FOR.contains(&declaration.name))
            .filter(|declaration| !is_used(declaration))
            .map(|declaration| (declaration.name, declaration.line))
            .collect();
        unused.sort_by_key(|&(_, line)| line);
        unused
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "\
const std = @import(\"std\");
const geometry = @import(\"geometry.zig\");
const Rect = geometry.Rect;
const unused_limit = 3;
pub const open_limit = 4;
const named_in_text = 5;
fn alone(n: u32) u32 { return alone(n); }
fn helper() void { _ = std; _ = Rect; }
export fn forC() void {}
pub const List = struct {
    const Self = @This();
    fn grow(self: *Self) void { helper(); _ = self; }
    pub fn append(self: *Self) void { self.grow(); }
    fn lost(self: *Self) void { _ = self; }
};
pub const Other = struct {
    fn lost() void {}
    pub fn find() void { lost(); _ = @hasDecl(List, \"named_in_text\"); }
};
";

    #[test]
    fn declarations_are_found_with_their_uses() {
        let tree = super::super::syntax::parse(SOURCE).expect("it parses");
        let symbols = Symbols::new(tree.root_node(), SOURCE);
        // `Other.lost` is used; the `lost` of `List` isn't.
        assert_eq!(
            symbols.unused(),
            [("unused_limit", 4), ("alone", 7), ("lost", 14)]
        );
        assert_eq!(symbols.imports["geometry"], "geometry.zig");
        assert_eq!(symbols.aliases["Rect"], "geometry.Rect");
        let mut names: Vec<&str> = symbols.functions.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "List.append",
                "List.grow",
                "List.lost",
                "Other.find",
                "Other.lost",
                "alone",
                "forC",
                "helper"
            ]
        );
    }
}
