//! One Zig file's syntax, from tree-sitter-zig: a token stream, plus the structures the
//! checks need (functions, containers, pointer types, if chains, switches and test code),
//! gathered in one walk of the tree so every check reads plain data.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use tree_sitter::{Node, Parser, Tree};

/// An inclusive range of token indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub first: usize,
    pub last: usize,
}

impl Range {
    pub fn contains(self, inner: Range) -> bool {
        self.first <= inner.first && inner.last <= self.last
    }

    pub fn holds(self, token: usize) -> bool {
        self.first <= token && token <= self.last
    }
}

/// A token: a leaf of the tree, except that a string or character literal is one token.
/// For punctuation and keywords `kind` is the text itself; otherwise it is the node kind:
/// `identifier`, `builtin_identifier`, `integer`, `float`, `string`.
#[derive(Debug, Clone, Copy)]
pub struct Token<'a> {
    pub kind: &'a str,
    pub text: &'a str,
    pub start: usize,
    /// 1-based.
    pub line: usize,
}

#[derive(Debug)]
pub struct Parameter<'a> {
    pub name: Option<&'a str>,
    /// None for `anytype` and `...`, which have no type expression.
    pub type_text: Option<&'a str>,
    pub is_anytype: bool,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "R15 exception: each flag is a separate fact about a signature"
)]
pub struct Function<'a> {
    pub name: &'a str,
    /// The `fn` keyword's line, where signature findings go.
    pub line_fn: usize,
    pub line_first: usize,
    pub line_last: usize,
    pub body: Range,
    pub is_pub: bool,
    pub parameters: Vec<Parameter<'a>>,
    /// Each parameter's type tokens, for spotting `Allocator`.
    pub parameter_types: Vec<Range>,
    /// The return type's text, if the function has one.
    pub return_text: Option<&'a str>,
    /// `E!T` or `!T`.
    pub returns_error: bool,
    /// `!T`: the error set is inferred.
    pub inferred_error_set: bool,
    /// The names in an explicit `error{...}!T`, with their lines.
    pub error_set: Option<Vec<(&'a str, usize)>>,
    /// Returns `type` or `comptime_int`: it runs only at compile time.
    pub comptime_only: bool,
    /// The struct, union, enum, opaque or file that declares it.
    pub container: Range,
}

impl Function<'_> {
    pub fn lines(&self) -> usize {
        self.line_last - self.line_first + 1
    }
}

/// A member of a container: a field, or a declaration with `const` or `var`.
#[derive(Debug)]
pub enum Member<'a> {
    Field {
        type_text: Option<&'a str>,
        line: usize,
    },
    Declaration {
        is_var: bool,
        name: &'a str,
        line: usize,
    },
}

#[derive(Debug)]
pub struct SwitchCase<'a> {
    pub is_else: bool,
    /// The `else` keyword's line.
    pub line: usize,
    /// What the prong does: the text after `=>`.
    pub body: &'a str,
    /// The capture in `else => |e| ...`.
    pub payload: Option<&'a str>,
}

#[derive(Debug)]
pub struct Switch<'a> {
    /// The `switch` keyword's token.
    pub token: usize,
    pub cases: Vec<SwitchCase<'a>>,
}

#[derive(Debug, Default)]
pub struct Syntax<'a> {
    pub tokens: Vec<Token<'a>>,
    pub functions: Vec<Function<'a>>,
    pub members: Vec<Member<'a>>,
    /// Every `const` or `var` declaration's name and line.
    pub declarations: Vec<(&'a str, usize)>,
    /// Lines of pointer types whose child is a pointer (not a slice), and of function pointers.
    pub pointer_to_pointer: Vec<usize>,
    pub function_pointers: Vec<usize>,
    /// The first line and branch count of each `if` chain of three or more branches.
    pub if_chains: Vec<(usize, usize)>,
    pub switches: Vec<Switch<'a>>,
    /// Token ranges of test code: tests, `test*` helpers, fuzz harnesses, and declarations
    /// named `test*` or `Test*`.
    pub tests: Vec<Range>,
    /// The file has tests and declares nothing `pub`, so only its tests can use it: lint
    /// treats all of it as test code. Mutation testing doesn't, as the legacy tool didn't.
    pub test_only_file: bool,
    /// Token ranges of the named `test` blocks. One without a name only pulls in other files.
    pub named_tests: Vec<Range>,
    /// Token ranges of declarations at the C boundary: an `extern` function, and the
    /// signature of one that is `export` or has a `callconv`. Their pointers are C's.
    pub c_signatures: Vec<Range>,
    /// Arrays in `var`s, with their name, line, and size in bytes as far as the text tells.
    pub arrays: Vec<(&'a str, usize, u64)>,
    /// Token ranges of `comptime` blocks and expressions, which run in the compiler.
    pub comptime_blocks: Vec<Range>,
    /// Line ranges the parser couldn't read. Findings there are dropped, not guessed at.
    pub unparsed: Vec<(usize, usize)>,
    /// The `if`s that are another `if`'s `else` branch, by node id, so a chain is counted
    /// once, from its head. The walk reaches a head before its branches.
    else_branches: std::collections::HashSet<usize>,
}

/// Parses Zig source. None only if tree-sitter gives up entirely, which it doesn't for text.
pub fn parse(text: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_zig::LANGUAGE.into())
        .ok()?;
    parser.parse(text, None)
}

impl<'a> Syntax<'a> {
    pub fn new(tree: &'a Tree, text: &'a str) -> Syntax<'a> {
        let root = tree.root_node();
        let mut syntax = Syntax {
            tokens: tokens(root, text),
            ..Syntax::default()
        };
        let whole = Range {
            first: 0,
            last: syntax.tokens.len().saturating_sub(1),
        };
        let mut containers = vec![whole];
        let mut has_test = false;
        let mut harnesses = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            syntax.visit(node, text, &mut containers, &mut has_test, &mut harnesses);
            let mut cursor = node.walk();
            stack.extend(
                node.children(&mut cursor)
                    .filter(|child| child.kind() != "comment"),
            );
        }
        let has_pub = children(root).iter().any(|declaration| {
            declaration
                .child(0)
                .is_some_and(|first| first.kind() == "pub")
        });
        syntax.finish_functions(&containers, &harnesses);
        if has_test && !has_pub {
            syntax.test_only_file = true;
        }
        syntax
    }

    fn visit(
        &mut self,
        node: Node<'_>,
        text: &'a str,
        containers: &mut Vec<Range>,
        has_test: &mut bool,
        harnesses: &mut Vec<&'a str>,
    ) {
        match node.kind() {
            "ERROR" => self.unparsed.push(lines_of(node)),
            _ if node.is_missing() => self.unparsed.push(lines_of(node)),
            "function_declaration" => {
                self.add_c_signature(node, text);
                self.add_function(node, text);
            }
            "comptime_declaration" | "comptime_expression" | "comptime_statement" => {
                self.comptime_blocks.push(self.range_of(node));
            }
            "test_declaration" => {
                *has_test = true;
                let range = self.range_of(node);
                self.tests.push(range);
                if !self.is(range.first + 1, "{") {
                    self.named_tests.push(range);
                }
            }
            "source_file" | "struct_declaration" | "union_declaration" | "enum_declaration"
            | "opaque_declaration" => {
                if node.kind() != "source_file" {
                    containers.push(self.range_of(node));
                }
                self.add_members(node, text);
            }
            "variable_declaration" => self.add_declaration(node, text),
            "pointer_type" => self.add_pointer(node),
            "if_statement" | "if_expression" => self.add_if_chain(node),
            "switch_expression" => self.add_switch(node, text),
            "call_expression" => {
                if let Some(harness) = fuzz_harness(node, text) {
                    harnesses.push(harness);
                }
            }
            _ => {}
        }
    }

    /// The tokens a node covers.
    pub fn range_of(&self, node: Node<'_>) -> Range {
        let first = self
            .tokens
            .partition_point(|token| token.start < node.start_byte());
        let after = self
            .tokens
            .partition_point(|token| token.start < node.end_byte());
        Range {
            first,
            last: after.saturating_sub(1).max(first),
        }
    }

    pub fn in_test(&self, token: usize) -> bool {
        self.test_only_file || self.tests.iter().any(|range| range.holds(token))
    }

    pub fn is(&self, index: usize, kind: &str) -> bool {
        self.tokens
            .get(index)
            .is_some_and(|token| token.kind == kind)
    }

    pub fn text_is(&self, index: usize, text: &str) -> bool {
        self.tokens
            .get(index)
            .is_some_and(|token| token.text == text)
    }

    pub fn is_unparsed(&self, line: usize) -> bool {
        self.unparsed
            .iter()
            .any(|&(first, last)| first <= line && line <= last)
    }

    fn add_c_signature(&mut self, node: Node<'_>, text: &str) {
        let range = self.range_of(node);
        let Some(body) = node.child_by_field_name("body") else {
            self.c_signatures.push(range);
            return;
        };
        let signature = &text[node.start_byte()..body.start_byte()];
        if signature.contains("export ") || signature.contains("callconv(") {
            self.c_signatures.push(Range {
                first: range.first,
                last: self.range_of(body).first,
            });
        }
    }

    fn add_function(&mut self, node: Node<'_>, text: &'a str) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        // Recovery from a parse error can stretch a function over the code after it, so its
        // length and body can't be trusted.
        if node.has_error() {
            return;
        }
        let return_type = node.child_by_field_name("type");
        let return_text = return_type.map(|type_node| &text[type_node.byte_range()]);
        let error_union = return_type.and_then(error_union);
        let explicit = error_union.and_then(|union| union.child_by_field_name("error"));
        let fn_line = children(node)
            .iter()
            .find(|child| child.kind() == "fn")
            .map_or(line_of(node), |&fn_node| line_of(fn_node));
        let (parameters, parameter_types) = self.parameters(node, text);
        self.functions.push(Function {
            name: &text[name.byte_range()],
            line_fn: fn_line,
            line_first: line_of(node),
            line_last: node.end_position().row + 1,
            body: self.range_of(body),
            is_pub: node.child(0).is_some_and(|first| first.kind() == "pub"),
            parameters,
            parameter_types,
            return_text,
            returns_error: error_union.is_some(),
            inferred_error_set: error_union.is_some() && explicit.is_none(),
            error_set: explicit
                .filter(|set| set.kind() == "error_set_declaration")
                .map(|set| {
                    children(set)
                        .into_iter()
                        .filter(|child| child.kind() == "identifier")
                        .map(|child| (&text[child.byte_range()], line_of(child)))
                        .collect()
                }),
            comptime_only: matches!(return_text, Some("type" | "comptime_int")),
            container: Range { first: 0, last: 0 },
        });
    }

    fn parameters(&self, function: Node<'_>, text: &'a str) -> (Vec<Parameter<'a>>, Vec<Range>) {
        let Some(list) = children(function)
            .into_iter()
            .find(|child| child.kind() == "parameters")
        else {
            return (Vec::new(), Vec::new());
        };
        let mut parameters = Vec::new();
        let mut types = Vec::new();
        for parameter in children(list)
            .into_iter()
            .filter(|child| child.kind() == "parameter")
        {
            let type_node = parameter.child_by_field_name("type");
            let type_text = type_node.map(|node| &text[node.byte_range()]);
            let is_anytype = type_text == Some("anytype");
            parameters.push(Parameter {
                name: parameter
                    .child_by_field_name("name")
                    .map(|node| &text[node.byte_range()]),
                type_text: type_text.filter(|_| !is_anytype),
                is_anytype,
            });
            if let Some(node) = type_node {
                types.push(self.range_of(node));
            }
        }
        (parameters, types)
    }

    /// Each function's container is the innermost one holding it. A function is test code
    /// when it is named `test*` or is a fuzz harness.
    fn finish_functions(&mut self, containers: &[Range], harnesses: &[&str]) {
        let mut tests = Vec::new();
        for function in &mut self.functions {
            let span = function.body;
            let best = containers
                .iter()
                .filter(|container| container.contains(span))
                .max_by_key(|container| container.first);
            function.container = best.copied().unwrap_or(containers[0]);
            if function.name.starts_with("test") || harnesses.contains(&function.name) {
                tests.push(span);
            }
        }
        self.tests.extend(tests);
    }

    fn add_members(&mut self, container: Node<'_>, text: &'a str) {
        for child in children(container) {
            match child.kind() {
                "container_field" => {
                    // A tuple's field is only a type, which the grammar calls its name.
                    let type_node = child.child_by_field_name("type").or_else(|| {
                        child
                            .child_by_field_name("name")
                            .filter(|name| name.kind() != "identifier")
                    });
                    let type_text = type_node.map(|node| &text[node.byte_range()]);
                    self.members.push(Member::Field {
                        type_text,
                        line: line_of(child),
                    });
                }
                "variable_declaration" => {
                    let Some((is_var, name)) = declaration(child, text) else {
                        continue;
                    };
                    self.members.push(Member::Declaration {
                        is_var,
                        name,
                        line: line_of(child),
                    });
                }
                _ => {}
            }
        }
    }

    /// Every name a declaration makes: one, or several when it destructures
    /// (`const a, const b = pair;`).
    fn add_declaration(&mut self, node: Node<'_>, text: &'a str) {
        let parts = children(node);
        if let Some((true, name)) = declaration(node, text)
            && let Some(bytes) = node
                .child_by_field_name("type")
                .and_then(|type_node| array_bytes(type_node, text))
        {
            self.arrays.push((name, line_of(node), bytes));
        }
        for (index, part) in parts.iter().enumerate() {
            if !matches!(part.kind(), "const" | "var") {
                continue;
            }
            let Some(name_node) = parts[index + 1..]
                .iter()
                .find(|candidate| candidate.kind() == "identifier")
            else {
                continue;
            };
            let name = &text[name_node.byte_range()];
            if name.starts_with("test") || name.starts_with("Test") {
                self.tests.push(self.range_of(node));
            }
            self.declarations.push((name, line_of(*part)));
        }
    }

    /// R9: `**T`, `*[*]T` and function pointers. Slices are their own node kind, so a slice
    /// of slices never shows up here.
    fn add_pointer(&mut self, node: Node<'_>) {
        let Some(child) = children(node).into_iter().rfind(Node::is_named) else {
            return;
        };
        match child.kind() {
            "pointer_type" => self.pointer_to_pointer.push(line_of(node)),
            "function_signature" => self.function_pointers.push(line_of(node)),
            _ => {}
        }
    }

    /// S4: chains of three or more branches, counted once, from the first `if`.
    fn add_if_chain(&mut self, node: Node<'_>) {
        if self.else_branches.contains(&node.id()) {
            return;
        }
        let mut else_ifs = 0;
        let mut current = node;
        while let Some(next) = else_if(current) {
            self.else_branches.insert(next.id());
            else_ifs += 1;
            current = next;
        }
        if else_ifs >= 2 {
            self.if_chains.push((line_of(node), else_ifs + 1));
        }
    }

    fn add_switch(&mut self, node: Node<'_>, text: &'a str) {
        let Some(keyword) = children(node)
            .into_iter()
            .find(|child| child.kind() == "switch")
        else {
            return;
        };
        let token = self.range_of(keyword).first;
        let cases = children(node)
            .into_iter()
            .filter(|child| child.kind() == "switch_case")
            .map(|case| {
                let parts = children(case);
                let arrow = parts.iter().position(|part| part.kind() == "=>");
                let after = arrow
                    .and_then(|index| parts.get(index + 1..))
                    .unwrap_or(&[]);
                let payload = after.iter().find(|part| part.kind() == "payload");
                let body_start = after
                    .iter()
                    .find(|part| part.kind() != "payload")
                    .map_or(case.end_byte(), Node::start_byte);
                SwitchCase {
                    is_else: parts.first().is_some_and(|first| first.kind() == "else"),
                    line: line_of(case),
                    body: text[body_start..case.end_byte()].trim(),
                    payload: payload
                        .and_then(|payload| {
                            children(*payload)
                                .into_iter()
                                .find(|part| part.kind() == "identifier")
                        })
                        .map(|name| &text[name.byte_range()]),
                }
            })
            .collect();
        self.switches.push(Switch { token, cases });
    }
}

/// The least a type of array with a literal length takes, in bytes: an element whose size the
/// text doesn't tell counts as one byte. None for other types, and lengths with names in them.
fn array_bytes(node: Node<'_>, text: &str) -> Option<u64> {
    if node.kind() != "array_type" {
        return None;
    }
    let (length, element) = text[node.byte_range()].strip_prefix('[')?.split_once(']')?;
    let count = length
        .split(':')
        .next()?
        .split('*')
        .map(|factor| integer(factor.trim()))
        .try_fold(1_u64, |product, factor| product.checked_mul(factor?))?;
    let size = match element.trim() {
        "usize" | "isize" | "u64" | "i64" | "f64" => 8,
        "u128" | "i128" | "f128" => 16,
        "u32" | "i32" | "f32" => 4,
        "u16" | "i16" | "f16" => 2,
        _ => 1,
    };
    count.checked_mul(size)
}

fn integer(text: &str) -> Option<u64> {
    let digits = text.replace('_', "");
    match digits.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => digits.parse().ok(),
    }
}

/// The `if` that is this `if`'s `else` branch, if any.
fn else_if(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "if_statement" => {
            let clause = children(node)
                .into_iter()
                .find(|child| child.kind() == "else_clause")?;
            let alternative = clause.child_by_field_name("alternative")?;
            (alternative.kind() == "if_statement").then_some(alternative)
        }
        "if_expression" => {
            let parts = children(node);
            let after_else = parts.iter().position(|part| part.kind() == "else")? + 1;
            let alternative = *parts.get(after_else)?;
            (alternative.kind() == "if_expression").then_some(alternative)
        }
        _ => None,
    }
}

/// `const name` or `var name`: whether it is `var`, and the name. None for `x = 1` and `_ = f()`,
/// which the grammar also calls declarations. The error union a return type is, if any. The grammar
/// reads `!Io.File` as `(!Io).File`, so a qualified type hides its error union on the left of a
/// field access.
fn error_union(node: Node<'_>) -> Option<Node<'_>> {
    let mut current = node;
    // Each pass moves one field access left; a type with this many is not code anyone wrote.
    for _ in 0..FIELD_ACCESSES_MAX {
        match current.kind() {
            "error_union_type" => return Some(current),
            "field_expression" => current = current.child_by_field_name("object")?,
            _ => return None,
        }
    }
    None
}

/// The longest chain of field accesses `error_union` follows, as in `!a.b.c.d.T`.
const FIELD_ACCESSES_MAX: usize = 64;

fn declaration<'a>(node: Node<'_>, text: &'a str) -> Option<(bool, &'a str)> {
    let parts = children(node);
    let keyword = parts
        .iter()
        .position(|part| matches!(part.kind(), "const" | "var"))?;
    let name = parts[keyword + 1..]
        .iter()
        .find(|part| part.kind() == "identifier")?;
    Some((parts[keyword].kind() == "var", &text[name.byte_range()]))
}

/// `fuzz(context, harness, options)`: the last identifier of the second argument.
fn fuzz_harness<'a>(call: Node<'_>, text: &'a str) -> Option<&'a str> {
    let function = call.child_by_field_name("function")?;
    let name = &text[function.byte_range()];
    if name.rsplit('.').next() != Some("fuzz") {
        return None;
    }
    let arguments: Vec<Node<'_>> = children(call)
        .into_iter()
        .filter(Node::is_named)
        .skip(1)
        .collect();
    let second = *arguments.get(1)?;
    let mut last = None;
    let mut stack = vec![second];
    while let Some(node) = stack.pop() {
        if node.kind() == "identifier"
            && last.is_none_or(|previous: Node<'_>| node.start_byte() > previous.start_byte())
        {
            last = Some(node);
        }
        stack.extend(children(node));
    }
    last.map(|node| &text[node.byte_range()])
}

/// The tokens of the tree, in order, without comments.
fn tokens<'a>(root: Node<'a>, text: &'a str) -> Vec<Token<'a>> {
    let mut tokens = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let whole = matches!(node.kind(), "string" | "multiline_string" | "character");
        if node.kind() == "comment" || node.is_missing() {
            continue;
        }
        if whole || node.child_count() == 0 {
            if node.start_byte() < node.end_byte() {
                tokens.push(Token {
                    kind: match node.kind() {
                        "string" | "multiline_string" => "string",
                        kind => kind,
                    },
                    text: &text[node.byte_range()],
                    start: node.start_byte(),
                    line: line_of(node),
                });
            }
            continue;
        }
        let mut cursor = node.walk();
        let mut kids: Vec<Node<'_>> = node.children(&mut cursor).collect();
        kids.reverse();
        stack.extend(kids);
    }
    tokens
}

pub fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

pub fn line_of(node: Node<'_>) -> usize {
    node.start_position().row + 1
}

fn lines_of(node: Node<'_>) -> (usize, usize) {
    (node.start_position().row + 1, node.end_position().row + 1)
}
