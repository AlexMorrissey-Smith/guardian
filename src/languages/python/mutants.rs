//! The mutants of a Python file, for mutation testing: the same one-token changes as the
//! other languages, found on tree-sitter-python's tree. Comparisons flip (`<` to `<=`, `==` to
//! `!=`), `and` and `or` swap, `+` and `-` swap, and so do `0` and `1`, and `True` and
//! `False`. A string compared with `==` or `!=` becomes `""`, or `"x"` if it was empty, which
//! finds a special case (`text == ""`) no test reaches. A whole body is replaced too, as for Rust, which finds functions no test calls:
//! a `-> bool` function's body becomes `return True` and `return False`, and a `-> None`
//! function's becomes `pass`.
//!
//! Not mutated: test code, the tokens of `assert` statements (the checks themselves),
//! `if __name__ == "__main__":` blocks, `main`, `__repr__` and `__str__`, and bodies that are
//! only a docstring, `pass` or `...` (abstract methods, protocols, stubs).

use super::syntax::{self, Source};
use crate::mutate::Mutant;
use tree_sitter::Node;

/// The operator each binary or comparison operator becomes.
const OPERATORS: [(&str, &str); 10] = [
    ("<", "<="),
    ("<=", "<"),
    (">", ">="),
    (">=", ">"),
    ("==", "!="),
    ("!=", "=="),
    ("and", "or"),
    ("or", "and"),
    ("+", "-"),
    ("-", "+"),
];
/// Functions whose behaviour tests rarely pin down, or that run outside the tests.
const SKIPPED_FUNCTIONS: [&str; 3] = ["main", "__repr__", "__str__"];
/// Decorators that mark a body nothing runs.
const SKIPPED_DECORATORS: [&str; 4] = [
    "abstractmethod",
    "abc.abstractmethod",
    "overload",
    "typing.overload",
];

pub fn mutants(path: &str, text: &str) -> Vec<Mutant> {
    if super::is_test_file(path) {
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
        if node.is_error() || is_skipped(node, &source) {
            continue;
        }
        let mut inner = function;
        if node.kind() == "function_definition" {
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

/// Subtrees nothing in is mutated.
fn is_skipped(node: Node<'_>, source: &Source<'_>) -> bool {
    let name = node
        .child_by_field_name("name")
        .map(|name| source.text_of(name));
    match node.kind() {
        "assert_statement" => true,
        "function_definition" => {
            name.is_some_and(|name| name.starts_with("test_") || SKIPPED_FUNCTIONS.contains(&name))
        }
        "class_definition" => name.is_some_and(|name| name.starts_with("Test")),
        "decorated_definition" => {
            let mut cursor = node.walk();
            node.children(&mut cursor)
                .filter(|child| child.kind() == "decorator")
                .any(|decorator| {
                    let text = source.text_of(decorator).trim_start_matches('@').trim();
                    SKIPPED_DECORATORS.contains(&text)
                })
        }
        "if_statement" => node
            .child_by_field_name("condition")
            .is_some_and(|condition| is_main_guard(source.text_of(condition))),
        _ => false,
    }
}

/// Whether a node is an operand of a comparison: `x == "a"`, `"a" != x`.
fn is_compared(node: Node<'_>) -> bool {
    node.parent()
        .is_some_and(|parent| parent.kind() == "comparison_operator")
}

fn is_main_guard(condition: &str) -> bool {
    let compact: String = condition.split_whitespace().collect();
    compact == "__name__==\"__main__\"" || compact == "__name__=='__main__'"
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
        "true" => Some("False"),
        "false" => Some("True"),
        "integer" if text == "0" => Some("1"),
        "integer" if text == "1" => Some("0"),
        "string" if is_compared(node) => {
            let plain = text.starts_with('"') || text.starts_with('\'');
            let empty = text == "\"\"" || text == "''";
            plain.then_some(if empty { "\"x\"" } else { "\"\"" })
        }
        // Operators are unnamed children of these.
        _ if !node.is_named() => {
            let is_operator = node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    "comparison_operator" | "boolean_operator" | "binary_operator"
                )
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

/// Mutants that replace a function's whole body, for `-> bool` and `-> None` functions.
fn add_bodies(
    node: Node<'_>,
    source: &Source<'_>,
    function: Option<(usize, usize)>,
    found: &mut Vec<Mutant>,
) {
    let returned = node
        .child_by_field_name("return_type")
        .map(|returned| source.text_of(returned));
    let replacements: &[&'static str] = match returned {
        Some("bool") => &["return True", "return False"],
        Some("None") => &["pass"],
        _ => &[],
    };
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    if replacements.is_empty() || is_stub(body, source) {
        return;
    }
    let name = node
        .child_by_field_name("name")
        .map_or("", |name| source.text_of(name));
    let compact: String = source.text_of(body).split_whitespace().collect();
    for &replacement in replacements {
        // A body that already is the replacement gives a mutant no test can catch.
        if compact != replacement.split_whitespace().collect::<String>() {
            let label = format!("def {name}: …");
            found.push(mutant(body, source, label, replacement, function));
        }
    }
}

/// A body of only a docstring, `pass` and `...`: nothing runs, so nothing to replace.
fn is_stub(body: Node<'_>, source: &Source<'_>) -> bool {
    let mut cursor = body.walk();
    body.named_children(&mut cursor).all(|statement| {
        let first = statement.named_child(0);
        match statement.kind() {
            "pass_statement" | "comment" => true,
            "expression_statement" => first.is_some_and(|expression| {
                expression.kind() == "string" || source.text_of(expression) == "..."
            }),
            _ => false,
        }
    })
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

    fn changes(text: &str) -> Vec<(usize, String, &'static str)> {
        mutants("src/pkg/a.py", text)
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
def full(count: int, limit: int) -> bool:
    return count >= limit and count != 0


def reset(items: list[int]) -> None:
    items.clear()


def total(a: int) -> int:
    return a + 1


def blank(text: str) -> bool:
    return text == \"\" or text != 'n/a' or text.startswith(\"#\")
";
        assert_eq!(
            changes(text),
            [
                change(2, "def full: …", "return True"),
                change(2, "def full: …", "return False"),
                change(2, ">=", ">"),
                change(2, "and", "or"),
                change(2, "!=", "=="),
                change(2, "0", "1"),
                change(6, "def reset: …", "pass"),
                change(10, "+", "-"),
                change(10, "1", "0"),
                change(14, "def blank: …", "return True"),
                change(14, "def blank: …", "return False"),
                change(14, "==", "!="),
                change(14, "\"\"", "\"x\""),
                change(14, "or", "and"),
                change(14, "!=", "=="),
                change(14, "'n/a'", "\"\""),
                change(14, "or", "and"),
            ]
        );
    }

    #[test]
    fn checks_tests_and_stubs_are_left_alone() {
        let text = "\
import abc


def check(value: int) -> None:
    assert value > 0
    assert value != 1


class Shape(abc.ABC):
    @abc.abstractmethod
    def ready(self) -> bool:
        return 1 < 2

    def stub(self) -> None:
        \"\"\"Nothing yet.\"\"\"
        ...


def test_values() -> None:
    assert 1 + 1 == 2


def main() -> None:
    print(1 + 1)


if __name__ == \"__main__\":
    main(0 + 1)
";
        // The assertions' tokens stay; replacing the whole checking function is fair, and
        // tells whether any test calls it with a bad value.
        assert_eq!(changes(text), [change(5, "def check: …", "pass")]);
        assert_eq!(mutants("tests/test_a.py", "x = 1 + 1\n"), []);
    }

    /// Every mutant points at the text it replaces, on random edits of the fixtures.
    #[test]
    fn fuzz_python_mutants() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 10] = [
            "def ", "-> bool:", "-> None:", "(", ")", " and ", " < ", "\n    ", "True", "@",
        ];
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python");
        let mut fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|found| found == "py"))
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        fixtures.sort();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = &fixtures[random.below(fixtures.len())];
            let text = random.mutate(fixture, &PIECES);
            for mutant in mutants("src/pkg/fuzz.py", &text) {
                crate::languages::check_mutant(&text, &mutant, &format!("GUARDIAN_SEED={seed}"));
            }
        }
    }
}
