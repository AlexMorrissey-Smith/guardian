//! The checks that need no syntax tree, for the lines that tree-sitter-zig couldn't read. It
//! can't parse some of Zig 0.17's new syntax, and one such line can put its whole function in an
//! error region. What is looked for there is a few tokens that mean the same anywhere: strings
//! and comments are skipped, and nothing is said of what would need the code around it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::finding::Finding;

/// Tokens in a row that break a rule wherever they stand: the rule, them, and what to say.
const BANNED: [(&str, &[&str], &str); 11] = [
    (
        "R1",
        &["always_tail"],
        "`always_tail` is recursion by another name; use a loop",
    ),
    (
        "R2",
        &["while", "(", "true", ")"],
        "`while (true)` has no upper bound",
    ),
    (
        "R7",
        &["catch", "{", "}"],
        "`catch {}` silently drops the error",
    ),
    ("R9", &["@ptrCast"], "@ptrCast needs a justification"),
    ("R9", &["@intFromPtr"], "@intFromPtr needs a justification"),
    ("R9", &["@ptrFromInt"], "@ptrFromInt needs a justification"),
    ("R9", &["@alignCast"], "@alignCast needs a justification"),
    ("R9", &["@constCast"], "@constCast needs a justification"),
    (
        "R9",
        &["@fieldParentPtr"],
        "@fieldParentPtr needs a justification",
    ),
    (
        "R10",
        &["SkipZigTest"],
        "a skipped test checks nothing; say in an exception where it does run",
    ),
    (
        "R10",
        &["@setRuntimeSafety", "(", "false"],
        "@setRuntimeSafety(false) turns the safety checks off",
    ),
];

/// A word or a character of code, with its 1-based line and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Token<'a> {
    text: &'a str,
    line: usize,
    column: usize,
}

/// What the lines for which `is_unparsed` holds have that needs no tree to be seen.
pub fn check(text: &str, is_unparsed: impl Fn(usize) -> bool) -> Vec<Finding> {
    let mut tokens = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if is_unparsed(index + 1) {
            tokenize(line, index + 1, &mut tokens);
        }
    }
    let mut findings = Vec::new();
    for start in 0..tokens.len() {
        for (id, shape, message) in BANNED {
            let here = tokens[start..].iter().map(|token| token.text);
            if here.take(shape.len()).eq(shape.iter().copied()) {
                let Token { line, column, .. } = tokens[start];
                findings.push(Finding::at(id, line, column, message.to_owned()));
            }
        }
    }
    assert!(findings.iter().all(|found| is_unparsed(found.line)));
    findings
}

/// Adds a line's words and other characters, without its comment, and with each string as one
/// `"`.
fn tokenize<'a>(line: &'a str, number: usize, tokens: &mut Vec<Token<'a>>) {
    assert!(number >= 1, "lines count from 1");
    assert!(!line.contains('\n'), "it is one line");
    let count_before = tokens.len();
    if line.trim_start().starts_with("\\\\") {
        return;
    }
    let is_word = |character: char| character.is_alphanumeric() || "_@".contains(character);
    let mut quote: Option<char> = None;
    let mut is_escaped = false;
    let mut word: Option<usize> = None;
    let mut column_of_word = 1;
    // A space at the end closes a word there.
    let ends = line.char_indices().chain([(line.len(), ' ')]);
    for (column, (at, character)) in ends.enumerate() {
        if let Some(open) = quote {
            let is_end = character == open && !is_escaped;
            is_escaped = character == '\\' && !is_escaped;
            if is_end {
                quote = None;
            }
            continue;
        }
        if is_word(character) {
            if word.is_none() {
                word = Some(at);
                column_of_word = column + 1;
            }
            continue;
        }
        if let Some(start) = word.take() {
            tokens.push(Token {
                text: &line[start..at],
                line: number,
                column: column_of_word,
            });
        }
        if line[at..].starts_with("//") {
            break;
        }
        if matches!(character, '"' | '\'') {
            quote = Some(character);
        }
        if !character.is_whitespace() {
            tokens.push(Token {
                text: &line[at..at + character.len_utf8()],
                line: number,
                column: column + 1,
            });
        }
    }
    assert!(tokens.len() - count_before <= line.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(&'static str, usize, usize)> {
        let findings = check(text, |line| line != 1);
        findings
            .iter()
            .map(|one| (one.id, one.line, one.column))
            .collect()
    }

    #[test]
    fn banned_tokens_are_found_where_nothing_parses() {
        assert_eq!(
            found("while (true) {}\n  while (true) {\n    g() catch {};\n"),
            [("R2", 2, 3), ("R7", 3, 9)],
            "the first line was parsed, so its own check has it"
        );
        assert_eq!(
            found("\n@setRuntimeSafety(false);\nx = @ptrCast(y);\n"),
            [("R10", 2, 1), ("R9", 3, 5)]
        );
        assert_eq!(found("\ng() catch {\n};\n"), [("R7", 2, 5)]);
    }

    #[test]
    fn strings_comments_and_near_misses_are_passed_over() {
        for text in [
            "\n// while (true) {}\n",
            "\nconst a = \"while (true)\"; // catch {}\n",
            "\nconst a = \"q\\\" catch {}\";\n",
            "\n    \\\\ while (true) {}\n",
            "\nwhile (is_true) {}\n",
            "\ng() catch { stop(); }\n",
            "\n@setRuntimeSafety(true);\n",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }
}
