//! The mutants of a TypeScript or JavaScript file, for mutation testing: the same one-token
//! changes as the other languages, found on tree-sitter-typescript's tree. Comparisons flip
//! (`<` to `<=`, `===` to `!==`), `&&` and `||` swap, `+` and `-` swap, and so do `0` and
//! `1`, and `true` and `false`. A string compared with `===` or `!==` becomes `""`, or `"x"`
//! if it was empty, which finds a special case no test reaches. A whole body is replaced
//! too, which finds functions no test calls: a function typed `: boolean` gets
//! `{ return true; }` and `{ return false; }`, and one typed `: void` gets `{}`.
//!
//! Not mutated: test files, declaration files, types (nothing runs them), the arguments of
//! assertions (the checks themselves), `main` and `toString`.

use super::syntax::{self, Dialect};
use crate::languages::tree::Source;
use crate::mutate::Mutant;
use tree_sitter::Node;

/// The operator each binary operator becomes.
const OPERATORS: [(&str, &str); 14] = [
    ("<", "<="),
    ("<=", "<"),
    (">", ">="),
    (">=", ">"),
    ("===", "!=="),
    ("!==", "==="),
    ("==", "!="),
    ("!=", "=="),
    ("&&", "||"),
    ("||", "&&"),
    ("+", "-"),
    ("-", "+"),
    ("<<", ">>"),
    (">>", "<<"),
];
const EQUALITIES: [&str; 4] = ["===", "!==", "==", "!="];
/// Functions whose behaviour tests rarely pin down, or that run outside the tests.
const SKIPPED_FUNCTIONS: [&str; 2] = ["main", "toString"];
/// Calls whose arguments are checks, not behaviour.
const ASSERTIONS: [&str; 3] = ["assert", "invariant", "console.assert"];
/// Declarations that only describe types.
const TYPE_DECLARATIONS: [&str; 4] = [
    "interface_declaration",
    "enum_declaration",
    "ambient_declaration",
    "import_statement",
];
const DECLARATION_FILES: [&str; 3] = [".d.ts", ".d.mts", ".d.cts"];

pub fn mutants(path: &str, text: &str) -> Vec<Mutant> {
    let is_declaration = DECLARATION_FILES
        .iter()
        .any(|extension| path.ends_with(extension));
    if super::is_test_file(path) || is_declaration {
        return Vec::new();
    }
    let Some(tree) = syntax::parse(text, Dialect::of(path)) else {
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
        if node.child_by_field_name("body").is_some() && is_function(node.kind()) {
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
    matches!(
        kind,
        "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "function"
            | "generator_function"
            | "arrow_function"
            | "method_definition"
    )
}

/// Subtrees nothing in is mutated.
fn is_skipped(node: Node<'_>, source: &Source<'_>) -> bool {
    let kind = node.kind();
    if kind.contains("type") || TYPE_DECLARATIONS.contains(&kind) {
        return true;
    }
    if is_function(kind) {
        let name = node
            .child_by_field_name("name")
            .map(|name| source.text_of(name));
        return name.is_some_and(|name| SKIPPED_FUNCTIONS.contains(&name));
    }
    if kind == "call_expression" {
        let callee = node
            .child_by_field_name("function")
            .map(|callee| source.text_of(callee));
        return callee
            .is_some_and(|callee| ASSERTIONS.contains(&callee) || callee.starts_with("assert."));
    }
    false
}

/// Whether a node is an operand of an equality: `x === "a"`.
fn is_compared(node: Node<'_>, source: &Source<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == "binary_expression"
            && parent
                .child_by_field_name("operator")
                .is_some_and(|operator| EQUALITIES.contains(&source.text_of(operator)))
    })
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
        "true" => Some("false"),
        "false" => Some("true"),
        "number" if text == "0" => Some("1"),
        "number" if text == "1" => Some("0"),
        "string" if is_compared(node, source) => {
            let empty = text == "\"\"" || text == "''";
            Some(if empty { "\"x\"" } else { "\"\"" })
        }
        // Operators are unnamed children of a binary expression.
        _ if !node.is_named() => {
            let is_operator = node.parent().is_some_and(|parent| {
                parent.kind() == "binary_expression"
                    && parent
                        .child_by_field_name("operator")
                        .is_some_and(|operator| operator.id() == node.id())
            });
            OPERATORS
                .iter()
                .find(|&&(original, _)| is_operator && original == text)
                .map(|&(_, replacement)| replacement)
        }
        _ => None,
    };
    if let Some(replacement) = replacement {
        found.push(mutant(node, source, text.to_owned(), replacement, function));
    }
}

/// Mutants that replace a function's whole body, for `: boolean` and `: void` functions.
fn add_bodies(
    node: Node<'_>,
    source: &Source<'_>,
    function: Option<(usize, usize)>,
    found: &mut Vec<Mutant>,
) {
    let returned = node
        .child_by_field_name("return_type")
        .map(|returned| source.text_of(returned).trim_start_matches(':').trim());
    let replacements: &[&'static str] = match returned {
        Some("boolean") => &["{ return true; }", "{ return false; }"],
        Some("void") => &["{}"],
        _ => &[],
    };
    let Some(body) = node
        .child_by_field_name("body")
        .filter(|body| body.kind() == "statement_block")
    else {
        return;
    };
    // A body the parser recovered from may lack its braces.
    if replacements.is_empty() || body.named_child_count() == 0 || body.has_error() {
        return;
    }
    let name = node
        .child_by_field_name("name")
        .map_or("", |name| source.text_of(name));
    let compact: String = source.text_of(body).split_whitespace().collect();
    for &replacement in replacements {
        // A body that already is the replacement gives a mutant no test can catch.
        if compact != replacement.split_whitespace().collect::<String>() {
            let label = format!("function {name} {{ … }}");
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
export function full(count: number, limit: number): boolean {
  return count >= limit && count !== 0;
}

export function reset(items: number[]): void {
  items.length = 0;
}

const total = (a: number): number => a + 1;

export function blank(text: string): boolean {
  return text === \"\" || text != 'n/a' || text.startsWith(\"#\");
}
";
        assert_eq!(
            changes("src/a.ts", text),
            [
                change(1, "function full { … }", "{ return true; }"),
                change(1, "function full { … }", "{ return false; }"),
                change(2, ">=", ">"),
                change(2, "&&", "||"),
                change(2, "!==", "==="),
                change(2, "0", "1"),
                change(5, "function reset { … }", "{}"),
                change(6, "0", "1"),
                change(9, "+", "-"),
                change(9, "1", "0"),
                change(11, "function blank { … }", "{ return true; }"),
                change(11, "function blank { … }", "{ return false; }"),
                change(12, "===", "!=="),
                change(12, "\"\"", "\"x\""),
                change(12, "||", "&&"),
                change(12, "!=", "=="),
                change(12, "'n/a'", "\"\""),
                change(12, "||", "&&"),
            ]
        );
    }

    #[test]
    fn checks_types_and_tests_are_left_alone() {
        let text = "\
import assert from \"node:assert\";

type Bit = 0 | 1;
interface Flags { on: true }
enum Level { Low = 0, High = 1 }

export function check(value: number): void {
  assert(value > 0);
  assert.ok(value !== 1);
}

function main(): void {
  console.log(1 + 1);
}

const ready = (value: Bit): value is 1 => value === 1;
";
        // The assertions' tokens stay; replacing the whole checking function is fair, and
        // tells whether any test calls it with a bad value.
        assert_eq!(
            changes("src/a.ts", text),
            [
                change(7, "function check { … }", "{}"),
                change(16, "===", "!=="),
                change(16, "1", "0"),
            ]
        );
        assert_eq!(mutants("test/a.test.ts", "export const x = 1 + 1;\n"), []);
        assert_eq!(mutants("src/a.d.ts", "export const x: 1;\n"), []);
    }

    /// Every mutant points at the text it replaces, on random edits of the fixtures.
    #[test]
    fn fuzz_typescript_mutants() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 12] = [
            "function ",
            "): boolean {",
            "): void {",
            "(",
            ")",
            "{",
            "}",
            " && ",
            " === ",
            "\n",
            "true",
            "assert(",
        ];
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript");
        let mut fixtures: Vec<(String, String)> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let extension = path.extension()?.to_str()?.to_owned();
                let is_source = ["ts", "tsx", "js"].contains(&extension.as_str());
                let text = std::fs::read_to_string(&path).ok()?;
                is_source.then(|| (format!("src/fuzz.{extension}"), text))
            })
            .collect();
        fixtures.sort();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let (path, fixture) = &fixtures[random.below(fixtures.len())];
            let text = random.mutate(fixture, &PIECES);
            for mutant in mutants(path, &text) {
                crate::languages::check_mutant(&text, &mutant, &format!("GUARDIAN_SEED={seed}"));
            }
        }
    }
}
