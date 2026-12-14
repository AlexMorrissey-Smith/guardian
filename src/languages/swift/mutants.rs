//! The mutants of a Swift file, for mutation testing: the same one-token changes as the other
//! languages, found on tree-sitter-swift's tree. Comparisons flip (`<` to `<=`, `==` to
//! `!=`), `&&` and `||` swap, `+` and `-` swap, and so do `0` and `1`, and `true` and
//! `false`. A string compared with `==` or `!=` becomes `""`, or `"x"` if it was empty. A
//! whole body is replaced too, which finds functions no test calls: a function that returns
//! `Bool` gets `{ return true }` and `{ return false }`, and one that returns nothing gets
//! `{}`.
//!
//! Not mutated: test files, files in the UI layer (their views are checked by looking, not by
//! unit tests), protocols, the arguments of assertions and preconditions (the checks
//! themselves), `main`, and `description`.

use super::syntax;
use crate::languages::tree::Source;
use crate::mutate::Mutant;
use tree_sitter::Node;

/// The operator each binary operator becomes.
const OPERATORS: [(&str, &str); 14] = [
    ("<", "<="),
    ("<=", "<"),
    (">", ">="),
    (">=", ">"),
    ("==", "!="),
    ("!=", "=="),
    ("===", "!=="),
    ("!==", "==="),
    ("&&", "||"),
    ("||", "&&"),
    ("+", "-"),
    ("-", "+"),
    ("<<", ">>"),
    (">>", "<<"),
];
const EQUALITIES: [&str; 4] = ["==", "!=", "===", "!=="];
/// The expressions whose `op` is a binary operator. tree-sitter-swift parses `>=`, `<=` and
/// `!=` as an `infix_expression` with a `custom_operator`.
const BINARY: [&str; 7] = [
    "comparison_expression",
    "equality_expression",
    "conjunction_expression",
    "disjunction_expression",
    "additive_expression",
    "bitwise_operation",
    "infix_expression",
];
/// Functions whose behaviour tests rarely pin down, or that run outside the tests.
const SKIPPED_FUNCTIONS: [&str; 2] = ["main", "description"];
/// Calls whose arguments are checks, not behaviour.
const ASSERTIONS: [&str; 6] = [
    "assert",
    "assertionFailure",
    "precondition",
    "preconditionFailure",
    "fatalError",
    "dispatchPrecondition",
];
/// Declarations that only describe types.
const TYPE_DECLARATIONS: [&str; 3] = [
    "protocol_declaration",
    "typealias_declaration",
    "import_declaration",
];

pub fn mutants(path: &str, text: &str) -> Vec<Mutant> {
    if super::is_test_file(path) || super::layer(text) == super::Layer::Ui {
        return Vec::new();
    }
    let Some(tree) = syntax::parse(text) else {
        return Vec::new();
    };
    let source = Source::new(text);
    let root = tree.root_node();
    let mut found = Vec::new();
    // Each entry carries the lines of the innermost function around it.
    let mut stack: Vec<(Node<'_>, Option<(usize, usize)>)> = vec![(root, None)];
    for _ in 0..=root.descendant_count() {
        let Some((node, function)) = stack.pop() else {
            break;
        };
        if node.is_error() || node.is_missing() || is_skipped(node, &source) {
            continue;
        }
        let mut inner = function;
        if is_function(node.kind()) && node.child_by_field_name("body").is_some() {
            inner = Some((Source::line(node), Source::line_last(node)));
            add_bodies(node, &source, inner, &mut found);
        }
        add_token(node, &source, function, &mut found);
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor).map(|child| (child, inner)));
    }
    found.sort_by_key(|mutant| mutant.start);
    found
}

fn is_function(kind: &str) -> bool {
    matches!(kind, "function_declaration" | "init_declaration")
}

/// Subtrees nothing in is mutated.
fn is_skipped(node: Node<'_>, source: &Source<'_>) -> bool {
    let kind = node.kind();
    if TYPE_DECLARATIONS.contains(&kind) {
        return true;
    }
    if kind == "function_declaration" || kind == "property_declaration" {
        let name = node
            .child_by_field_name("name")
            .map(|name| source.text_of(name));
        return name.is_some_and(|name| SKIPPED_FUNCTIONS.contains(&name));
    }
    if kind == "call_expression" {
        let callee = syntax::callee(node, source);
        return callee
            .is_some_and(|callee| ASSERTIONS.contains(&callee) || callee.starts_with("XCTAssert"));
    }
    // Swift Testing's `#expect(…)` and `#require(…)`.
    if kind == "macro_invocation" {
        let text = source.text_of(node);
        return text.starts_with("#expect") || text.starts_with("#require");
    }
    false
}

/// The binary operator `node` is, if it is one: the `op` child of a binary expression.
fn is_operator(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        BINARY.contains(&parent.kind())
            && parent
                .child_by_field_name("op")
                .is_some_and(|operator| operator.id() == node.id())
    })
}

/// Whether a node is an operand of an equality: `x == "a"`. Read from the text beside it:
/// tree-sitter-swift parses `x == "" || y` as `x == ("" || y)`.
fn is_compared(node: Node<'_>, source: &Source<'_>) -> bool {
    let before = source
        .text
        .get(..node.start_byte())
        .unwrap_or("")
        .trim_end();
    let after = source
        .text
        .get(node.end_byte()..)
        .unwrap_or("")
        .trim_start();
    let is_equality = |operator: &str| EQUALITIES.contains(&operator);
    let operator_before = before.rsplit(char::is_whitespace).next().unwrap_or("");
    let operator_after = after.split(char::is_whitespace).next().unwrap_or("");
    is_equality(operator_before) || is_equality(operator_after)
}

/// A mutant of the token `node` is, if it is one that is mutated.
fn add_token(
    node: Node<'_>,
    source: &Source<'_>,
    function: Option<(usize, usize)>,
    found: &mut Vec<Mutant>,
) {
    let text = source.text_of(node);
    let replacement = match node.kind() {
        "boolean_literal" if text == "true" => Some("false"),
        "boolean_literal" if text == "false" => Some("true"),
        "integer_literal" if text == "0" => Some("1"),
        "integer_literal" if text == "1" => Some("0"),
        // An interpolated string has no single replacement.
        "line_string_literal" if is_compared(node, source) && !text.contains("\\(") => {
            Some(if text == "\"\"" { "\"x\"" } else { "\"\"" })
        }
        _ if is_operator(node) => OPERATORS
            .iter()
            .find(|&&(original, _)| original == text)
            .map(|&(_, replacement)| replacement),
        _ => None,
    };
    if let Some(replacement) = replacement {
        found.push(mutant(node, source, text.to_owned(), replacement, function));
    }
}

/// The type a function declares it returns: the node after its `->`.
fn returned<'a>(node: Node<'_>, source: &Source<'a>) -> Option<&'a str> {
    let mut cursor = node.walk();
    let mut after_arrow = false;
    for child in node.children(&mut cursor) {
        if after_arrow && child.is_named() {
            return Some(source.text_of(child));
        }
        after_arrow = after_arrow || (!child.is_named() && child.kind() == "->");
    }
    None
}

/// Mutants that replace a function's whole body, for functions returning `Bool` or nothing.
fn add_bodies(
    node: Node<'_>,
    source: &Source<'_>,
    function: Option<(usize, usize)>,
    found: &mut Vec<Mutant>,
) {
    if node.kind() != "function_declaration" {
        return;
    }
    let replacements: &[&'static str] = match returned(node, source) {
        Some("Bool") => &["{ return true }", "{ return false }"],
        None | Some("Void" | "()") => &["{}"],
        Some(_) => &[],
    };
    let Some(body) = node
        .child_by_field_name("body")
        .filter(|body| body.kind() == "function_body")
    else {
        return;
    };
    let text = source.text_of(body);
    // A body the parser recovered from may lack its braces.
    let is_braced = text.starts_with('{') && text.ends_with('}');
    if replacements.is_empty() || !is_braced || body.has_error() || body.named_child_count() == 0 {
        return;
    }
    let name = node
        .child_by_field_name("name")
        .map_or("", |name| source.text_of(name));
    let compact: String = text.split_whitespace().collect();
    for &replacement in replacements {
        // A body that already is the replacement gives a mutant no test can catch.
        if compact != replacement.split_whitespace().collect::<String>() {
            let label = format!("func {name} {{ … }}");
            found.push(mutant(body, source, label, replacement, function));
        }
    }
}

fn mutant(
    node: Node<'_>,
    source: &Source<'_>,
    original: String,
    replacement: &'static str,
    function: Option<(usize, usize)>,
) -> Mutant {
    Mutant {
        line: Source::line(node),
        column: source.column(node),
        start: node.start_byte(),
        end: node.end_byte(),
        original,
        replacement,
        function,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(path: &str, text: &str) -> Vec<(usize, String, &'static str)> {
        mutants(path, text)
            .into_iter()
            .map(|mutant| (mutant.line, mutant.original, mutant.replacement))
            .collect()
    }

    fn change(
        line: usize,
        original: &str,
        replacement: &'static str,
    ) -> (usize, String, &'static str) {
        (line, original.to_owned(), replacement)
    }

    #[test]
    fn tokens_and_bodies_are_mutated() {
        let text = "\
func full(count: Int, limit: Int) -> Bool {
\treturn count >= limit && count != 0
}

func reset(items: inout [Int]) {
\titems.removeFirst(1)
}

let total = { (a: Int) -> Int in a + 1 << 2 }

func blank(text: String) -> Bool {
\ttext == \"\" || text != \"n/a\" || text == \"\\(text)\" || text < \"b\"
}

func count() -> Int {
\tlet ready = false
\treturn ready ? 1 : 0
}
";
        assert_eq!(
            changes("Sources/A/A.swift", text),
            [
                change(1, "func full { … }", "{ return true }"),
                change(1, "func full { … }", "{ return false }"),
                change(2, ">=", ">"),
                change(2, "&&", "||"),
                change(2, "!=", "=="),
                change(2, "0", "1"),
                change(5, "func reset { … }", "{}"),
                change(6, "1", "0"),
                change(9, "+", "-"),
                change(9, "1", "0"),
                change(9, "<<", ">>"),
                change(11, "func blank { … }", "{ return true }"),
                change(11, "func blank { … }", "{ return false }"),
                change(12, "==", "!="),
                change(12, "\"\"", "\"x\""),
                change(12, "||", "&&"),
                change(12, "!=", "=="),
                change(12, "\"n/a\"", "\"\""),
                change(12, "||", "&&"),
                change(12, "==", "!="),
                change(12, "||", "&&"),
                change(12, "<", "<="),
                change(16, "false", "true"),
                change(17, "1", "0"),
                change(17, "0", "1"),
            ]
        );
    }

    #[test]
    fn checks_types_tests_and_views_are_left_alone() {
        let text = "\
protocol Shape { var sides: Int { get } }

func check(value: Int) {
\tprecondition(value > 0, \"positive\")
\tassert(value != 1)
}

struct Point: CustomStringConvertible {
\tvar description: String { x == 0 ? \"origin\" : \"point\" }
\tvar x = 0
}
";
        // The assertions' tokens stay; replacing the whole checking function is fair, and
        // tells whether any test calls it with a bad value.
        assert_eq!(
            changes("Sources/A/A.swift", text),
            [change(3, "func check { … }", "{}"), change(10, "0", "1")]
        );
        let tested = "func test() { XCTAssertEqual(1 + 1, 2) }\n";
        assert_eq!(mutants("Tests/ATests/ATests.swift", tested), []);
        let view = "import SwiftUI\n\
            struct V: View { var body: some View { Text(1 > 0 ? \"a\" : \"b\") } }\n";
        assert_eq!(mutants("Sources/A/V.swift", view), []);
    }

    /// Every mutant points at the text it replaces, on random edits of the fixtures.
    #[test]
    fn fuzz_swift_mutants() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 12] = [
            "func ",
            ") -> Bool {",
            ") {",
            "(",
            ")",
            "{",
            "}",
            " && ",
            " == ",
            "\n",
            "true",
            "assert(",
        ];
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/swift");
        let mut fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let is_source = path
                    .extension()
                    .is_some_and(|extension| extension == "swift");
                is_source
                    .then(|| std::fs::read_to_string(&path).ok())
                    .flatten()
            })
            .collect();
        fixtures.sort();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = &fixtures[random.below(fixtures.len())];
            let text = random.mutate(fixture, &PIECES);
            for mutant in mutants("Sources/Fuzz/Fuzz.swift", &text) {
                crate::languages::check_mutant(&text, &mutant, &format!("GUARDIAN_SEED={seed}"));
            }
        }
    }
}
