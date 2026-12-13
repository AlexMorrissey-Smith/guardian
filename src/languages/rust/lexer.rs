//! Where Rust's comments are. Rust strings and block comments span lines, so the file is
//! scanned as a whole: line comments, nested block comments, string literals with escapes,
//! raw strings (`r#"..."#`, any number of `#`), byte and C strings, and character literals,
//! told apart from lifetimes (`'a`), which have no closing quote.

use crate::languages::Comment;

/// What the scanner is inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Code,
    LineComment,
    /// Block comments nest: the depth.
    BlockComment(usize),
    /// A `"..."` string, where `\` escapes.
    String,
    /// A raw string, closed by `"` and this many `#`.
    RawString(usize),
}

/// Every comment, as one `Comment` per line it covers, so line-based checks see each line.
pub fn comments(text: &str) -> Vec<Comment<'_>> {
    let mut comments = Vec::new();
    let mut state = State::Code;
    let mut line_start = 0;
    let mut line = 1;
    // Where the comment on the current line starts, if one does.
    let mut comment_start: Option<usize> = None;
    let bytes = text.as_bytes();
    let mut index = 0;
    for _ in 0..=bytes.len() {
        let Some(&byte) = bytes.get(index) else {
            break;
        };
        if byte == b'\n' {
            if let Some(start) = comment_start.take()
                && start < index
            {
                comments.push(comment(text, line, line_start, start, index));
            }
            if state == State::LineComment {
                state = State::Code;
            }
            if matches!(state, State::BlockComment(_)) {
                comment_start = Some(index + 1);
            }
            line += 1;
            line_start = index + 1;
            index += 1;
            continue;
        }
        let (next_state, advance) = step(text, index, state);
        if matches!(next_state, State::LineComment | State::BlockComment(_))
            && comment_start.is_none()
        {
            comment_start = Some(index);
        }
        if next_state == State::Code && matches!(state, State::BlockComment(_)) {
            let end = index + advance;
            if let Some(start) = comment_start.take() {
                comments.push(comment(text, line, line_start, start, end));
            }
        }
        state = next_state;
        index += advance;
    }
    if let Some(start) = comment_start.take()
        && start < text.len()
    {
        comments.push(comment(text, line, line_start, start, text.len()));
    }
    comments
}

fn comment(text: &str, line: usize, line_start: usize, start: usize, end: usize) -> Comment<'_> {
    Comment {
        line,
        column: text[line_start..start].chars().count() + 1,
        text: &text[start..end],
    }
}

/// The state after the character at `index`, and how many bytes to move past it.
fn step(text: &str, index: usize, state: State) -> (State, usize) {
    let rest = &text[index..];
    let width = rest.chars().next().map_or(1, char::len_utf8);
    match state {
        State::LineComment => (State::LineComment, width),
        State::BlockComment(depth) => {
            if rest.starts_with("/*") {
                (State::BlockComment(depth + 1), 2)
            } else if rest.starts_with("*/") {
                (
                    if depth == 1 {
                        State::Code
                    } else {
                        State::BlockComment(depth - 1)
                    },
                    2,
                )
            } else {
                (state, width)
            }
        }
        State::String => match rest.as_bytes()[0] {
            // An escaped newline (a line continuation) is left for the line counting above.
            b'\\' if rest[1..].starts_with('\n') => (State::String, 1),
            b'\\' => (
                State::String,
                1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            ),
            b'"' => (State::Code, 1),
            _ => (State::String, width),
        },
        State::RawString(hashes) => {
            let closes = rest.starts_with('"')
                && rest[1..]
                    .bytes()
                    .take(hashes)
                    .filter(|&byte| byte == b'#')
                    .count()
                    == hashes;
            if closes {
                (State::Code, 1 + hashes)
            } else {
                (state, width)
            }
        }
        State::Code => code(text, index),
    }
}

/// What starts at `index` in code: a comment, a string, a raw string, a character literal
/// (skipped whole), or nothing special.
fn code(text: &str, index: usize) -> (State, usize) {
    let rest = &text[index..];
    if rest.starts_with("//") {
        return (State::LineComment, 2);
    }
    if rest.starts_with("/*") {
        return (State::BlockComment(1), 2);
    }
    let previous = text[..index].chars().next_back();
    let starts_token = !previous.is_some_and(|c| c.is_alphanumeric() || c == '_');
    if starts_token && let Some((hashes, length)) = raw_string_open(rest) {
        return (State::RawString(hashes), length);
    }
    if starts_token
        && let Some(length) = ["b\"", "c\""]
            .iter()
            .find(|prefix| rest.starts_with(**prefix))
            .map(|prefix| prefix.len())
    {
        return (State::String, length);
    }
    match rest.as_bytes()[0] {
        b'"' => (State::String, 1),
        b'\'' => (State::Code, char_literal_length(rest).unwrap_or(1)),
        _ => (State::Code, rest.chars().next().map_or(1, char::len_utf8)),
    }
}

/// `r"`, `r#"`, `br##"` and so on: the number of `#` and the length of the opening.
fn raw_string_open(rest: &str) -> Option<(usize, usize)> {
    let after_prefix = ["br", "cr", "r"]
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))?;
    let hashes = after_prefix
        .bytes()
        .take_while(|&byte| byte == b'#')
        .count();
    after_prefix[hashes..]
        .starts_with('"')
        .then(|| (hashes, rest.len() - after_prefix.len() + hashes + 1))
}

/// The length of a character literal at the start of `rest` (`'x'`, `'\n'`, `'\u{1F600}'`),
/// or None for a lifetime or label (`'a`, `'outer:`), which has no closing quote.
fn char_literal_length(rest: &str) -> Option<usize> {
    let body = &rest[1..];
    let mut characters = body.char_indices();
    let (_, first) = characters.next()?;
    if first == '\\' {
        let close = body.get(1..)?.find('\'')? + 1;
        return Some(1 + close + 1);
    }
    let (at, second) = characters.next()?;
    (second == '\'').then_some(1 + at + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<(usize, &str)> {
        comments(source)
            .into_iter()
            .map(|comment| (comment.line, comment.text))
            .collect()
    }

    #[test]
    fn line_and_doc_comments() {
        assert_eq!(
            texts("let a = 1; // why\n/// doc\n//! inner\n"),
            [(1, "// why"), (2, "/// doc"), (3, "//! inner")]
        );
        assert_eq!(comments("    // x\n")[0].column, 5);
    }

    /// `//` inside a string, raw string, byte string or char isn't a comment.
    #[test]
    fn strings_hide_comment_markers() {
        assert_eq!(texts(r#"let url = "http://a"; // tail"#), [(1, "// tail")]);
        assert_eq!(texts("let s = \"a \\\" // b\";\n"), []);
        assert_eq!(texts("let s = r#\"a \" // b\"#; // c\n"), [(1, "// c")]);
        assert_eq!(texts("let s = br##\"x\"# // y\"##;\n"), []);
        assert_eq!(texts("let s = b\"//\"; let c = '/'; // z\n"), [(1, "// z")]);
        assert_eq!(texts("let q = '\"'; // after\n"), [(1, "// after")]);
        assert_eq!(texts("let q = '\\''; // after\n"), [(1, "// after")]);
    }

    /// A string spanning lines hides markers on every line it covers.
    #[test]
    fn multiline_strings_span_lines() {
        assert_eq!(
            texts("let s = \"one\n// not a comment\ntwo\"; // real\n"),
            [(3, "// real")]
        );
    }

    /// A `\` ending a line inside a string continues the string; the line still counts.
    #[test]
    fn line_continuations_keep_lines_counted() {
        assert_eq!(texts("let s = \"a \\\n  b\";\n// here\n"), [(3, "// here")]);
    }

    /// Lifetimes and labels aren't character literals: what follows them is still code.
    #[test]
    fn lifetimes_are_not_characters() {
        assert_eq!(texts("fn f<'a>(x: &'a str) {} // one\n"), [(1, "// one")]);
        assert_eq!(texts("'outer: for _ in 0..1 {} // two\n"), [(1, "// two")]);
    }

    /// Block comments nest, and give one comment per line they cover.
    #[test]
    fn block_comments_nest_and_split_by_line() {
        let found = texts("a /* x /* y */ z\nw */ b // c\n");
        assert_eq!(found, [(1, "/* x /* y */ z"), (2, "w */"), (2, "// c")]);
    }

    /// An identifier ending in `r` or `b` before a quote isn't a raw or byte string prefix.
    #[test]
    fn prefixes_only_start_tokens() {
        assert_eq!(texts("let s = for_r\"x // y\"; // z\n"), [(1, "// z")]);
    }
}
