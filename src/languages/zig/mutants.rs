//! The mutants of a Zig file, for mutation testing: each a one-token change that a test or
//! an assertion should notice. Ported from the legacy `tools/mutate.zig`. The checks
//! themselves aren't mutated: tests, `test*` helpers, fuzz harnesses, `test*` and `Test*`
//! declarations, `comptime` blocks, and `assert(...)` conditions.

use super::syntax::{self, Range, Syntax};
use crate::mutate::Mutant;

pub fn mutants(text: &str) -> Vec<Mutant> {
    let Some(tree) = syntax::parse(text) else {
        return Vec::new();
    };
    let syntax = Syntax::new(&tree, text);
    let skipped = skipped_ranges(&syntax);
    let mut mutants = Vec::new();
    for (index, token) in syntax.tokens.iter().enumerate() {
        if skipped.iter().any(|range| range.holds(index)) || syntax.is_unparsed(token.line) {
            continue;
        }
        let Some(replacement) = replacement(&syntax, index) else {
            continue;
        };
        let line_start = text[..token.start].rfind('\n').map_or(0, |at| at + 1);
        mutants.push(Mutant {
            line: token.line,
            column: text[line_start..token.start].chars().count() + 1,
            start: token.start,
            end: token.start + token.text.len(),
            original: token.text.to_owned(),
            replacement,
            function: syntax
                .functions
                .iter()
                .filter(|function| function.body.holds(index))
                .max_by_key(|function| function.body.first)
                .map(|function| (function.line_first, function.line_last)),
        });
    }
    mutants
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

/// What the token at `index` becomes, or None when it has no useful mutation.
fn replacement(syntax: &Syntax<'_>, index: usize) -> Option<&'static str> {
    let token = syntax.tokens[index];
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
        assert_eq!(&source[found[0].start..found[0].end], "<");
    }
}
