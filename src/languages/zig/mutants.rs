//! The mutants of a Zig file, for mutation testing: each a small change that a test or an
//! assertion should notice. Most swap one token: a comparison, `and` and `or`, an arithmetic
//! operator, `+=` and `-=`, `@max` and `@min`, `true` and `false`, `0` and `1`, or a `!` taken
//! out of a condition. The rest take a statement out: an assignment, a call, or an early
//! `if (...) return`. The kinds follow gui's `tools/plant_faults.py`.
//!
//! The checks themselves aren't mutated: tests, `test*` helpers, fuzz harnesses, `test*` and
//! `Test*` declarations, `comptime` blocks, and `assert(...)` calls.

use super::syntax::{self, Range, Syntax};
use crate::mutate::Mutant;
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
    let (binary, statements) = walk(tree.root_node(), text);
    let mut mutants = Vec::new();
    for (index, token) in syntax.tokens.iter().enumerate() {
        if is_skipped(Range {
            first: index,
            last: index,
        }) || syntax.is_unparsed(token.line)
        {
            continue;
        }
        let Some(replacement) = replacement(&syntax, index, &binary) else {
            continue;
        };
        let shown = (token.start, token.start + token.text.len());
        mutants.push(mutant(&syntax, text, index, shown, shown, replacement));
    }
    for statement in statements {
        let range = syntax.range_of(statement);
        let line = statement.start_position().row + 1;
        if is_skipped(range) || syntax.is_unparsed(line) {
            continue;
        }
        // The whole line goes, so what is left is still formatted.
        let shown = (statement.start_byte(), statement.end_byte());
        let line_start = text[..shown.0].rfind('\n').map_or(0, |at| at + 1);
        let line_end = text[shown.1..]
            .find('\n')
            .map_or(text.len(), |at| shown.1 + at + 1);
        let after = text[shown.1..line_end].trim();
        let is_alone = text[line_start..shown.0].trim().is_empty()
            && (after.is_empty() || after.starts_with("//"));
        if is_alone {
            let whole = (line_start, line_end);
            mutants.push(mutant(&syntax, text, range.first, shown, whole, ""));
        }
    }
    mutants.sort_by_key(|mutant| (mutant.start, mutant.end));
    mutants
}

/// A mutant that writes `replacement` over the bytes from `start` to `end`. `shown` is what
/// it is said to change: for a removed statement, the statement without its line.
fn mutant(
    syntax: &Syntax<'_>,
    text: &str,
    token: usize,
    shown: (usize, usize),
    (start, end): (usize, usize),
    replacement: &'static str,
) -> Mutant {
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
        function: function.map(|function| (function.line_first, function.line_last)),
        owner: function.map_or_else(|| "file".to_owned(), |function| function.name.to_owned()),
    }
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

/// The start bytes of binary operators, and the statements that can be taken out: on one
/// line, directly in a block, and an assignment, a call, or an `if` that only returns.
fn walk<'t>(root: Node<'t>, text: &str) -> (Vec<usize>, Vec<Node<'t>>) {
    let mut binary = Vec::new();
    let mut statements = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "binary_expression"
            && let Some(operator) = node.child_by_field_name("operator")
        {
            binary.push(operator.start_byte());
        }
        let in_block = node.parent().is_some_and(|parent| parent.kind() == "block");
        let one_line = node.start_position().row == node.end_position().row;
        if in_block && one_line && is_removable(node, text) {
            statements.push(node);
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    binary.sort_unstable();
    (binary, statements)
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
fn replacement(syntax: &Syntax<'_>, index: usize, binary: &[usize]) -> Option<&'static str> {
    let token = syntax.tokens[index];
    let is_operator = || binary.binary_search(&token.start).is_ok();
    match token.kind {
        "<" => Some("<="),
        "<=" => Some("<"),
        ">" => Some(">="),
        ">=" => Some(">"),
        "==" => Some("!="),
        "!=" => Some("=="),
        "and" => Some("or"),
        "or" => Some("and"),
        "+" if is_binary(syntax, index) => Some("-"),
        "-" if is_binary(syntax, index) => Some("+"),
        "*" if is_operator() => Some("/"),
        "/" if is_operator() => Some("*"),
        "+=" => Some("-="),
        "-=" => Some("+="),
        "true" => Some("false"),
        "false" => Some("true"),
        "!" if is_negation(syntax, index) => Some(""),
        "builtin_identifier" if token.text == "@max" => Some("@min"),
        "builtin_identifier" if token.text == "@min" => Some("@max"),
        "integer" if token.text == "0" => Some("1"),
        "integer" if token.text == "1" => Some("0"),
        _ => None,
    }
}

/// True when the operator has an operand on its left, so it isn't a unary minus.
fn is_binary(syntax: &Syntax<'_>, index: usize) -> bool {
    index > 0
        && matches!(
            syntax.tokens[index - 1].kind,
            "identifier" | "integer" | ")" | "]" | "}"
        )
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
        let replacements: Vec<&str> = found.iter().map(|mutant| mutant.replacement).collect();
        assert_eq!(replacements, ["<=", "or", "!=", "1"]);
        assert!(found.iter().all(|mutant| mutant.line == 2));
        assert_eq!(found[0].function, Some((1, 3)));
        assert_eq!(found[0].owner, "f");
        assert_eq!(&source[found[0].start..found[0].end], "<");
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
            .map(|mutant| (mutant.line, mutant.original.as_str(), mutant.replacement))
            .collect();
        assert_eq!(
            changes,
            [
                (2, "*", "/"),
                (3, "x += 1;", ""),
                (3, "+=", "-="),
                (3, "1", "0"),
                (4, "self.count = x;", ""),
                (5, "try g(x);", ""),
                (7, "if (!ok) return 3;", ""),
                (7, "!", ""),
                (9, "@max", "@min"),
                (9, "/", "*"),
            ]
        );
    }
}
