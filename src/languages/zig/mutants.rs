//! The mutants of a Zig file, for mutation testing: each a small change that a test or an
//! assertion should notice. Most swap one token: a comparison, `and` and `or`, an arithmetic
//! operator, `+=` and `-=`, `@max` and `@min`, `true` and `false`, `0` and `1`, or a `!` taken
//! out of a condition. The rest take a statement out: an assignment, a call, or an early
//! `if (...) return`. The kinds follow gui's `tools/plant_faults.py`.
//!
//! The checks themselves aren't mutated: tests, `test*` helpers, fuzz harnesses, `test*` and
//! `Test*` declarations, `comptime` blocks, and `assert(...)` calls.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::syntax::{self, Function, Range, Syntax};
use crate::mutate::{Kind, Mutant};
use tree_sitter::Node;

pub fn mutants(text: &str) -> Vec<Mutant> {
    let Some(tree) = syntax::parse(text) else {
        return Vec::new();
    };
    let syntax = Syntax::new(&tree, text);
    let skipped = skipped_ranges(&syntax);
    let is_skipped = |range: Range| {
        skipped
            .iter()
            .any(|skip| skip.holds(range.first) || skip.holds(range.last) || range.contains(*skip))
    };
    let found = walk(tree.root_node(), text);
    let mut mutants = Vec::new();
    for (index, token) in syntax.tokens.iter().enumerate() {
        if is_skipped(Range {
            first: index,
            last: index,
        }) || syntax.is_unparsed(token.line)
        {
            continue;
        }
        let Some((replacement, kind)) = replacement(&syntax, index, &found.binary) else {
            continue;
        };
        let shown = (token.start, token.start + token.text.len());
        let change = Change {
            token: index,
            shown,
            whole: shown,
            replacement: replacement.to_owned(),
            kind,
        };
        mutants.push(mutant(&syntax, text, change));
    }
    let lines = found
        .statements
        .iter()
        .map(|&node| (node, Kind::Statement))
        .chain(found.prongs.iter().map(|&node| (node, Kind::Prong)));
    for (node, kind) in lines {
        let range = syntax.range_of(node);
        let line = node.start_position().row + 1;
        if is_skipped(range) || syntax.is_unparsed(line) {
            continue;
        }
        // The whole line goes, so what is left is still formatted.
        let shown = (node.start_byte(), node.end_byte());
        let line_start = text[..shown.0].rfind('\n').map_or(0, |at| at + 1);
        let line_end = text[shown.1..]
            .find('\n')
            .map_or(text.len(), |at| shown.1 + at + 1);
        let after = text[shown.1..line_end].trim();
        // A prong's comma goes with it.
        let after = if kind == Kind::Prong {
            after.strip_prefix(',').unwrap_or(after).trim_start()
        } else {
            after
        };
        let is_alone = text[line_start..shown.0].trim().is_empty()
            && (after.is_empty() || after.starts_with("//"));
        if is_alone {
            let change = Change {
                token: range.first,
                shown,
                whole: (line_start, line_end),
                replacement: String::new(),
                kind,
            };
            mutants.push(mutant(&syntax, text, change));
        }
    }
    for (start, end, replacement, kind) in found.replaced {
        let first = syntax.tokens.partition_point(|token| token.start < start);
        let last = syntax.tokens.partition_point(|token| token.start < end);
        let range = Range {
            first,
            last: last.saturating_sub(1).max(first),
        };
        let line = syntax.tokens.get(first).map_or(0, |token| token.line);
        if first >= syntax.tokens.len() || is_skipped(range) || syntax.is_unparsed(line) {
            continue;
        }
        let change = Change {
            token: first,
            shown: (start, end),
            whole: (start, end),
            replacement,
            kind,
        };
        mutants.push(mutant(&syntax, text, change));
    }
    for function in &syntax.functions {
        // A body that holds an assertion still gets these: only one inside a check doesn't.
        if skipped.iter().any(|skip| skip.holds(function.body.first)) {
            continue;
        }
        for (start, end, replacement) in default_returns(&syntax, text, function) {
            let change = Change {
                token: function.body.first,
                shown: (start, end),
                whole: (start, end),
                replacement,
                kind: Kind::DefaultReturn,
            };
            mutants.push(mutant(&syntax, text, change));
        }
    }
    mutants.sort_by_key(|mutant| (mutant.start, mutant.end));
    // The same change can be found twice: `0` -> `1` is also a boundary moved by one.
    mutants.dedup_by(|b, a| a.start == b.start && a.end == b.end && a.replacement == b.replacement);
    mutants
}

/// One change: the token it is said to be at, the bytes it is said to change, the bytes it
/// writes `replacement` over, and its kind.
struct Change {
    token: usize,
    shown: (usize, usize),
    whole: (usize, usize),
    replacement: String,
    kind: Kind,
}

/// A mutant from a change. `shown` is what it is said to change: for a removed statement, the
/// statement without its line.
fn mutant(syntax: &Syntax<'_>, text: &str, change: Change) -> Mutant {
    let Change {
        token,
        shown,
        whole: (start, end),
        replacement,
        kind,
    } = change;
    let line_start = text[..shown.0].rfind('\n').map_or(0, |at| at + 1);
    let function = syntax
        .functions
        .iter()
        .filter(|function| function.body.holds(token))
        .max_by_key(|function| function.body.first);
    Mutant {
        line: syntax.tokens[token].line,
        column: text[line_start..shown.0].chars().count() + 1,
        start,
        end,
        original: text[shown.0..shown.1].to_owned(),
        replacement,
        kind,
        function: function.map(|function| (function.line_first, function.line_last)),
        owner: function.map_or_else(|| "file".to_owned(), |function| function.name.to_owned()),
    }
}

/// The body of the function replaced with a plain value of its return type: each a byte range
/// inside the braces and what goes there. The parameters are discarded first, since Zig rejects
/// unused ones. A type with no plain value, such as a struct, gets none.
fn default_returns(
    syntax: &Syntax<'_>,
    text: &str,
    function: &Function<'_>,
) -> Vec<(usize, usize, String)> {
    let (Some(open), Some(close)) = (
        syntax.tokens.get(function.body.first),
        syntax.tokens.get(function.body.last),
    ) else {
        return Vec::new();
    };
    if open.text != "{" || close.text != "}" || function.comptime_only {
        return Vec::new();
    }
    let Some(returned) = function.return_text.map(str::trim) else {
        return Vec::new();
    };
    // `E!T` or `!T`: the value is `T`'s. An inferred error set also takes a new error.
    let (value_type, can_fail) = match top_level_bang(returned) {
        Some(at) => (returned[at + 1..].trim(), function.inferred_error_set),
        None => (returned, false),
    };
    let mut bodies: Vec<&str> = match value_type {
        "void" => vec![""],
        "bool" => vec!["return true;", "return false;"],
        _ if is_integer(value_type) => vec!["return 0;", "return 1;"],
        _ if is_float(value_type) => vec!["return 0.0;"],
        _ if value_type.starts_with('?') => vec!["return null;"],
        _ if value_type.starts_with("[]") => vec!["return &.{};"],
        _ => Vec::new(),
    };
    if can_fail {
        bodies.push("return error.GuardianMutant;");
    }
    let start = open.start + 1;
    let end = close.start;
    let inside = text[start..end].trim();
    let mut discards = String::new();
    for name in function
        .parameters
        .iter()
        .filter_map(|parameter| parameter.name)
    {
        if name != "_" {
            discards.push_str(" _ = ");
            discards.push_str(name);
            discards.push(';');
        }
    }
    bodies
        .into_iter()
        // A body that is already this value has nothing to change.
        .filter(|body| inside != *body && !(body.is_empty() && inside.is_empty()))
        .map(|body| {
            let body = if body.is_empty() {
                format!("{discards} ")
            } else {
                format!("{discards} {body} ")
            };
            (start, end, body)
        })
        .collect()
}

/// Where the `!` of an error union is, outside any brackets.
fn top_level_bang(text: &str) -> Option<usize> {
    let mut depth: usize = 0;
    for (at, character) in text.char_indices() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '!' if depth == 0 => return Some(at),
            _ => {}
        }
    }
    None
}

fn is_integer(text: &str) -> bool {
    let sized = |prefix: char| {
        text.strip_prefix(prefix)
            .is_some_and(|bits| !bits.is_empty() && bits.bytes().all(|byte| byte.is_ascii_digit()))
    };
    sized('u')
        || sized('i')
        || matches!(
            text,
            "usize"
                | "isize"
                | "c_char"
                | "c_short"
                | "c_ushort"
                | "c_int"
                | "c_uint"
                | "c_long"
                | "c_ulong"
                | "c_longlong"
                | "c_ulonglong"
        )
}

fn is_float(text: &str) -> bool {
    matches!(
        text,
        "f16" | "f32" | "f64" | "f80" | "f128" | "c_longdouble"
    )
}

fn skipped_ranges(syntax: &Syntax<'_>) -> Vec<Range> {
    let mut ranges: Vec<Range> = syntax.tests.clone();
    ranges.extend(syntax.comptime_blocks.iter().copied());
    for index in 0..syntax.tokens.len() {
        if syntax.text_is(index, "assert")
            && syntax.is(index, "identifier")
            && syntax.is(index + 1, "(")
        {
            ranges.push(Range {
                first: index,
                last: closing_paren(syntax, index + 1),
            });
        }
    }
    ranges
}

fn closing_paren(syntax: &Syntax<'_>, open: usize) -> usize {
    let mut depth: usize = 0;
    for (index, token) in syntax.tokens.iter().enumerate().skip(open) {
        match token.kind {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    syntax.tokens.len() - 1
}

/// What `walk` finds: the start bytes of binary operators, the statements that can be taken out
/// (on one line, directly in a block, and an assignment, a call, or an `if` that only returns),
/// the `switch` prongs that can be, and the other changes, each a byte range and what goes there.
#[derive(Default)]
struct Found<'t> {
    binary: Vec<usize>,
    statements: Vec<Node<'t>>,
    prongs: Vec<Node<'t>>,
    replaced: Vec<(usize, usize, String, Kind)>,
}

fn walk<'t>(root: Node<'t>, text: &str) -> Found<'t> {
    let mut found = Found::default();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let source = |part: Node<'_>| &text[part.byte_range()];
        match node.kind() {
            "binary_expression" => {
                if let Some(operator) = node.child_by_field_name("operator") {
                    found.binary.push(operator.start_byte());
                    if operator.kind() == "orelse"
                        && let Some(right) = node.child_by_field_name("right")
                        && source(right) != "unreachable"
                    {
                        let (start, end) = (right.start_byte(), right.end_byte());
                        found.replaced.push((
                            start,
                            end,
                            "unreachable".to_owned(),
                            Kind::Unreachable,
                        ));
                    }
                    found
                        .replaced
                        .extend(boundaries(node, operator.kind(), text));
                }
            }
            // `x catch |e| h(e)`: the payload goes too, or it would be unused.
            "catch_expression" => {
                let children = children(node);
                let after = children
                    .iter()
                    .position(|child| child.kind() == "catch")
                    .and_then(|at| children.get(at + 1));
                if let (Some(first), Some(last)) = (after, children.last())
                    && source(*last) != "unreachable"
                {
                    let (start, end) = (first.start_byte(), last.end_byte());
                    found
                        .replaced
                        .push((start, end, "unreachable".to_owned(), Kind::Unreachable));
                }
            }
            "errdefer_statement" => {
                let children = children(node);
                if let (Some(first), Some(last)) = (children.get(1), children.last())
                    && source(*last) != "{}"
                {
                    let (start, end) = (first.start_byte(), last.end_byte());
                    found
                        .replaced
                        .push((start, end, "{}".to_owned(), Kind::Errdefer));
                }
            }
            "for_statement" | "for_expression" => {
                if let Some(range_end) = range_end(node, text) {
                    found.replaced.push(range_end);
                }
            }
            "switch_expression" => found.prongs.extend(prongs(node, text)),
            "if_statement" | "if_expression" => found.replaced.extend(conditions(node, text)),
            _ => {}
        }
        let in_block = node.parent().is_some_and(|parent| parent.kind() == "block");
        let one_line = node.start_position().row == node.end_position().row;
        if in_block && one_line && is_removable(node, text) {
            found.statements.push(node);
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    found.binary.sort_unstable();
    found
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect()
}

/// A decimal number compared with, moved by one the way that `<` -> `<=` and the like don't
/// already cover: `n < 10` -> `n < 9`, `n <= 10` -> `n <= 11`. Never below 0.
fn boundaries(node: Node<'_>, operator: &str, text: &str) -> Option<(usize, usize, String, Kind)> {
    let left = node.child_by_field_name("left")?;
    let right = node.child_by_field_name("right")?;
    let (number, on_right) = if right.kind() == "integer" {
        (right, true)
    } else if left.kind() == "integer" {
        (left, false)
    } else {
        return None;
    };
    let digits = &text[number.byte_range()];
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None; // Hex, octal, binary or with `_`.
    }
    let value: u128 = digits.parse().ok()?;
    // As if the number were on the right.
    let operator = match (operator, on_right) {
        (operator, true) => operator,
        ("<", false) => ">",
        ("<=", false) => ">=",
        (">", false) => "<",
        (">=", false) => "<=",
        _ => return None,
    };
    let moved = match operator {
        "<" | ">=" => value.checked_sub(1)?,
        "<=" | ">" => value.checked_add(1)?,
        _ => return None,
    };
    let (start, end) = (number.start_byte(), number.end_byte());
    Some((start, end, moved.to_string(), Kind::Boundary))
}

/// `for (0..n)` -> `for (0..n + 1)`. Only a loop over one range: with more inputs, the lengths
/// would differ, which panics for the wrong reason. Not `n - 1`, which can wrap below zero. Not
/// a loop that can leave early with `break` or `return`: its range is a bound that it isn't
/// meant to reach, as in `for (0..limit) |_| { const next = it.next() orelse break; ... }`.
fn range_end(node: Node<'_>, text: &str) -> Option<(usize, usize, String, Kind)> {
    let body = node
        .child_by_field_name("body")
        .or_else(|| children(node).last().copied())?;
    let mut inside = vec![body];
    while let Some(part) = inside.pop() {
        if matches!(part.kind(), "break_expression" | "return_expression") {
            return None;
        }
        inside.extend(children(part));
    }
    let inputs: Vec<Node<'_>> = children(node)
        .into_iter()
        .take_while(|child| child.kind() != "payload")
        .filter(|child| child.is_named() && child.kind() != "block_label")
        .collect();
    let [range] = inputs.as_slice() else {
        return None;
    };
    if range.kind() != "range_expression" {
        return None;
    }
    let end = range.child_by_field_name("right")?;
    let original = &text[end.byte_range()];
    let replacement = match end.kind() {
        "identifier"
        | "integer"
        | "field_expression"
        | "call_expression"
        | "builtin_function"
        | "index_expression"
        | "parenthesized_expression" => format!("{original} + 1"),
        _ => format!("({original}) + 1"),
    };
    Some((
        end.start_byte(),
        end.end_byte(),
        replacement,
        Kind::RangeEnd,
    ))
}

/// The prongs of a `switch` with an `else` that can be taken out, so that `else` gets their
/// values: on one line, with no capture, not `inline`, and not when `else` is `unreachable`.
fn prongs<'t>(node: Node<'t>, text: &str) -> Vec<Node<'t>> {
    let cases: Vec<Node<'t>> = children(node)
        .into_iter()
        .filter(|child| child.kind() == "switch_case")
        .collect();
    let is_else = |case: &Node<'_>| case.child(0).is_some_and(|first| first.kind() == "else");
    let Some(otherwise) = cases.iter().find(|case| is_else(case)) else {
        return Vec::new();
    };
    let handled = children(*otherwise)
        .last()
        .map(|body| &text[body.byte_range()]);
    if handled == Some("unreachable") {
        return Vec::new();
    }
    cases
        .into_iter()
        .filter(|case| {
            !is_else(case)
                && case.start_position().row == case.end_position().row
                && !children(*case)
                    .iter()
                    .any(|child| matches!(child.kind(), "payload" | "inline"))
        })
        .collect()
}

/// An `if`'s condition as `true` and as `false`, which swapping `<` for `<=` doesn't reach. One
/// with a capture has no plain condition, and one about the build has one value in any test.
/// `false` is left out where taking the whole `if` out does the same.
fn conditions(node: Node<'_>, text: &str) -> Vec<(usize, usize, String, Kind)> {
    let parts = children(node);
    let [_, open, condition, close, after, ..] = &parts[..] else {
        return Vec::new();
    };
    let source = &text[condition.byte_range()];
    if open.kind() != "("
        || close.kind() != ")"
        || after.kind() == "payload"
        || ["true", "false"].contains(&source)
        || source.contains("builtin")
        || source.contains("comptime")
    {
        return Vec::new();
    }
    let values: &[&str] = if is_removable(node, text) {
        &["true"]
    } else {
        &["true", "false"]
    };
    let change = |value: &str| {
        let (start, end) = (condition.start_byte(), condition.end_byte());
        (start, end, value.to_owned(), Kind::Condition)
    };
    values.iter().copied().map(change).collect()
}

fn is_removable(node: Node<'_>, text: &str) -> bool {
    match node.kind() {
        "expression_statement" => node.child(0).is_some_and(|expression| {
            expression.kind() == "call_expression"
                || (expression.kind() == "try_expression"
                    && expression
                        .named_child(0)
                        .is_some_and(|call| call.kind() == "call_expression"))
        }),
        // The grammar calls an assignment a declaration without `var` or `const`.
        "variable_declaration" => node.child(0).is_some_and(|first| {
            !matches!(
                first.kind(),
                "var" | "const" | "pub" | "comptime" | "threadlocal" | "export" | "extern"
            ) && &text[first.byte_range()] != "_"
        }),
        "if_statement" => {
            let mut cursor = node.walk();
            let has_else = node
                .children(&mut cursor)
                .any(|child| child.kind() == "else");
            !has_else
                && node
                    .child_by_field_name("body")
                    .is_some_and(|body| body.kind() == "return_expression")
        }
        _ => false,
    }
}

/// What the token at `index` becomes, or None when it has no useful mutation.
fn replacement(
    syntax: &Syntax<'_>,
    index: usize,
    binary: &[usize],
) -> Option<(&'static str, Kind)> {
    let token = syntax.tokens[index];
    let is_operator = || binary.binary_search(&token.start).is_ok();
    let found = match token.kind {
        "<" => ("<=", Kind::Comparison),
        "<=" => ("<", Kind::Comparison),
        ">" => (">=", Kind::Comparison),
        ">=" => (">", Kind::Comparison),
        "==" => ("!=", Kind::Equality),
        "!=" => ("==", Kind::Equality),
        "and" => ("or", Kind::Logic),
        "or" => ("and", Kind::Logic),
        "+" if is_operator() => ("-", Kind::Arithmetic),
        "-" if is_operator() => ("+", Kind::Arithmetic),
        "*" if is_operator() => ("/", Kind::Arithmetic),
        "/" if is_operator() => ("*", Kind::Arithmetic),
        "+=" => ("-=", Kind::Arithmetic),
        "-=" => ("+=", Kind::Arithmetic),
        "true" => ("false", Kind::Constant),
        "false" => ("true", Kind::Constant),
        "!" if is_negation(syntax, index) => ("", Kind::Negation),
        "builtin_identifier" if token.text == "@max" => ("@min", Kind::Arithmetic),
        "builtin_identifier" if token.text == "@min" => ("@max", Kind::Arithmetic),
        "integer" if token.text == "0" => ("1", Kind::Constant),
        "integer" if token.text == "1" => ("0", Kind::Constant),
        _ => return None,
    };
    Some(found)
}

/// A `!` that negates a condition, not one of an error union: after `if (`, `while (`, `and`,
/// `or`, `return` or `=`.
fn is_negation(syntax: &Syntax<'_>, index: usize) -> bool {
    let before = |back: usize| index.checked_sub(back).map(|at| syntax.tokens[at].kind);
    match before(1) {
        Some("and" | "or" | "return" | "=") => true,
        Some("(") => matches!(before(2), Some("if" | "while")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checks aren't mutated, nor is a unary minus: only line 2's four changes remain.
    #[test]
    fn mutants_skip_checks_and_unary_minus() {
        let source = "\
fn f(a: i32, b: i32) bool {
    return a < b and -a == 0;
}
fn g(a: i32) void { assert(a > 0); }
fn testHelper(a: i32) bool { return a == 1; }
fn harness(_: void, smith: *Smith) !void { if (smith.n < 1) return; }
const test_limit = 1 + 1;
const TestContext = struct { fn path(c: C) bool { return c.n == 0; } };
comptime { assert(1 < 2); }
test { try expect(1 < 2); try std.testing.fuzz({}, harness, .{}); }
";
        let found = mutants(source);
        let replacements: Vec<&str> = found
            .iter()
            .map(|mutant| mutant.replacement.as_str())
            .collect();
        assert_eq!(
            replacements,
            [
                " _ = a; _ = b; return true; ",
                " _ = a; _ = b; return false; ",
                "<=",
                "or",
                "!=",
                "1",
                " _ = a; "
            ]
        );
        assert!(
            found[..6]
                .iter()
                .all(|mutant| mutant.line == 1 || mutant.line == 2)
        );
        assert_eq!(found[2].function, Some((1, 3)));
        assert_eq!(found[2].owner, "f");
        assert_eq!(&source[found[2].start..found[2].end], "<");
    }

    /// The kinds from gui's fault planter: `*` only as an operator, `!` only in a condition,
    /// and statements taken out whole, but never an assertion or a declaration.
    #[test]
    fn mutants_take_out_statements_and_swap_more_operators() {
        let source = "\
fn f(self: *S, a: []*u8, b: u32) !u32 {
    var x = a.len * b;
    x += 1;
    self.count = x;
    try g(x);
    _ = h();
    if (!ok) return 3;
    assert(x > 0);
    return @max(x, b) / 2;
}
";
        let found = mutants(source);
        let changes: Vec<(usize, &str, &str)> = found
            .iter()
            .map(|mutant| {
                let replacement = mutant.replacement.as_str();
                (mutant.line, mutant.original.as_str(), replacement)
            })
            .collect();
        assert_eq!(
            changes,
            [
                (
                    1,
                    "\n    var x = a.len * b;\n    x += 1;\n    self.count = x;\n    try \
                     g(x);\n    _ = h();\n    if (!ok) return 3;\n    assert(x > 0);\n    return \
                     @max(x, b) / 2;\n",
                    " _ = self; _ = a; _ = b; return 0; "
                ),
                (
                    1,
                    "\n    var x = a.len * b;\n    x += 1;\n    self.count = x;\n    try \
                     g(x);\n    _ = h();\n    if (!ok) return 3;\n    assert(x > 0);\n    return \
                     @max(x, b) / 2;\n",
                    " _ = self; _ = a; _ = b; return 1; "
                ),
                (
                    1,
                    "\n    var x = a.len * b;\n    x += 1;\n    self.count = x;\n    try \
                     g(x);\n    _ = h();\n    if (!ok) return 3;\n    assert(x > 0);\n    return \
                     @max(x, b) / 2;\n",
                    " _ = self; _ = a; _ = b; return error.GuardianMutant; "
                ),
                (2, "*", "/"),
                (3, "x += 1;", ""),
                (3, "+=", "-="),
                (3, "1", "0"),
                (4, "self.count = x;", ""),
                (5, "try g(x);", ""),
                (7, "if (!ok) return 3;", ""),
                (7, "!", ""),
                (7, "!ok", "true"),
                (9, "@max", "@min"),
                (9, "/", "*"),
            ]
        );
    }

    /// Found over std: a minus after an `if`'s `)` is a sign, and `+y` isn't Zig.
    #[test]
    fn a_sign_after_a_parenthesis_is_not_swapped() {
        let source = "fn f(y: f64, c: bool) f64 { return if (c) -y else (y) - 2; }\n";
        let swapped: Vec<Mutant> = mutants(source)
            .into_iter()
            .filter(|mutant| mutant.kind == Kind::Arithmetic)
            .collect();
        assert_eq!(swapped.len(), 1);
        assert_eq!(&source[swapped[0].start..], "- 2; }\n");
    }

    /// A whole `if` condition becomes `true` and `false`, unless it has a capture, is about the
    /// build, or `false` would be the same as taking the `if` out.
    #[test]
    fn mutants_replace_if_conditions() {
        let source = "\
fn f(a: bool, o: ?u32) void {
    if (a) return;
    if (a) {
        g();
    } else h();
    if (o) |x| use(x);
    if (builtin.is_test) g();
    k(if (a) 2 else 3);
}
";
        let found: Vec<(usize, String)> = mutants(source)
            .into_iter()
            .filter(|mutant| mutant.kind == Kind::Condition)
            .map(|mutant| (mutant.line, mutant.replacement))
            .collect();
        let expected = [
            (2, "true"),
            (3, "true"),
            (3, "false"),
            (8, "true"),
            (8, "false"),
        ];
        assert_eq!(found, expected.map(|(line, text)| (line, text.to_owned())));
    }

    /// The kinds that change more than a token: a body, what `orelse`, `catch` and `errdefer`
    /// do, a number compared with, the end of a range, and a `switch` prong. None where it
    /// would change nothing (`else => unreachable`), or would fail for the wrong reason (a loop
    /// over a range and a slice together).
    #[test]
    fn mutants_change_bodies_paths_boundaries_and_prongs() {
        let source = "\
fn f(a: ?u32, b: anyerror!u32, n: usize, list: *List) !u32 {
    const x = a orelse 3;
    const y = b catch |err| h(err);
    errdefer list.deinit();
    for (0..n) |i| use(i);
    if (n < 10) return 1;
    if (8 >= n) return 0;
    return switch (x) {
        1 => 2,
        2, 3 => |q| q,
        else => y,
    };
}
fn g(e: E) bool {
    return switch (e) {
        .a => true,
        else => unreachable,
    };
}
fn s(xs: []u8, n: usize) void {
    for (xs, 0..) |x, i| use(x, i);
    for (0..n) |_| next() orelse break;
}
fn named(n: u32) error{Bad}!?u32 {
    return n;
}
fn other() Point {
    return .{};
}
";
        let found: Vec<(usize, Kind, String, String)> = mutants(source)
            .into_iter()
            .map(|mutant| {
                let original = mutant
                    .original
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                (mutant.line, mutant.kind, original, mutant.replacement)
            })
            .collect();
        let expected = [
            (
                1,
                Kind::DefaultReturn,
                "const x = a orelse 3;",
                " _ = a; _ = b; _ = n; _ = list; return 0; ",
            ),
            (
                1,
                Kind::DefaultReturn,
                "const x = a orelse 3;",
                " _ = a; _ = b; _ = n; _ = list; return 1; ",
            ),
            (
                1,
                Kind::DefaultReturn,
                "const x = a orelse 3;",
                " _ = a; _ = b; _ = n; _ = list; return error.GuardianMutant; ",
            ),
            (2, Kind::Unreachable, "3", "unreachable"),
            (3, Kind::Unreachable, "|err| h(err)", "unreachable"),
            (4, Kind::Errdefer, "list.deinit();", "{}"),
            (5, Kind::Constant, "0", "1"),
            (5, Kind::RangeEnd, "n", "n + 1"),
            (6, Kind::Statement, "if (n < 10) return 1;", ""),
            (6, Kind::Condition, "n < 10", "true"),
            (6, Kind::Comparison, "<", "<="),
            (6, Kind::Boundary, "10", "9"),
            (6, Kind::Constant, "1", "0"),
            (7, Kind::Statement, "if (8 >= n) return 0;", ""),
            (7, Kind::Boundary, "8", "9"),
            (7, Kind::Condition, "8 >= n", "true"),
            (7, Kind::Comparison, ">=", ">"),
            (7, Kind::Constant, "0", "1"),
            (9, Kind::Prong, "1 => 2", ""),
            (9, Kind::Constant, "1", "0"),
            (
                14,
                Kind::DefaultReturn,
                "return switch (e) {",
                " _ = e; return true; ",
            ),
            (
                14,
                Kind::DefaultReturn,
                "return switch (e) {",
                " _ = e; return false; ",
            ),
            (16, Kind::Constant, "true", "false"),
            (
                20,
                Kind::DefaultReturn,
                "for (xs, 0..) |x, i| use(x, i);",
                " _ = xs; _ = n; ",
            ),
            (21, Kind::Constant, "0", "1"),
            (22, Kind::Constant, "0", "1"),
            (22, Kind::Unreachable, "break", "unreachable"),
            (
                24,
                Kind::DefaultReturn,
                "return n;",
                " _ = n; return null; ",
            ),
        ];
        let expected: Vec<(usize, Kind, String, String)> = expected
            .into_iter()
            .map(|(line, kind, original, replacement)| {
                (line, kind, original.to_owned(), replacement.to_owned())
            })
            .collect();
        assert_eq!(found, expected);
    }

    /// Every mutant of this kind compiles as far as Zig's first pass goes, when Zig is here.
    #[test]
    fn default_returns_pass_ast_check() {
        let source = "\
fn f(self: *const [4]u8, a: []const u8, comptime T: type, _: u8) ![]const u8 {
    _ = T;
    return self[a.len..];
}
fn g(x: f32) f32 {
    return x * 2;
}
";
        for mutant in mutants(source) {
            if mutant.kind != Kind::DefaultReturn {
                continue;
            }
            let mutated = format!(
                "{}{}{}",
                &source[..mutant.start],
                mutant.replacement,
                &source[mutant.end..]
            );
            let Ok(mut child) = std::process::Command::new("zig")
                .args(["ast-check", "--color", "off"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            else {
                return; // No Zig here.
            };
            if let Some(mut input) = child.stdin.take() {
                std::io::Write::write_all(&mut input, mutated.as_bytes())
                    .expect("zig reads its input");
            }
            let status = child.wait().expect("zig ends");
            assert!(status.success(), "{mutated}");
        }
    }
}
