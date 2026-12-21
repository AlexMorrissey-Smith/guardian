//! Where Rust's comments are. Rust strings and block comments span lines, so the file is
//! scanned as a whole: line comments, nested block comments, string literals with escapes,
//! raw strings (`r#"..."#`, any number of `#`), byte and C strings, and character literals,
//! told apart from lifetimes (`'a`), which have no closing quote.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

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

/// Words that nest what follows them in what they start, with no bracket.
const NESTING_WORDS: [&str; 14] = [
    "as", "break", "dyn", "else", "for", "if", "impl", "in", "let", "match", "return", "static",
    "while", "yield",
];

/// The deepest place in a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Nesting {
    pub depth: usize,
    /// 1-based; 0 for a file with no nesting.
    pub line: usize,
}

/// What is open at a point in the code.
#[derive(Debug, Default)]
struct Open {
    /// For each open bracket, and the file around them: what nests with no bracket since the
    /// last `,` or `;`, such as each link of `a + b + c` or `!!!a`, and the open `<`.
    levels: Vec<(usize, usize)>,
    depth: usize,
}

impl Open {
    fn link(&mut self) {
        if let Some((links, _)) = self.levels.last_mut() {
            *links += 1;
            self.depth += 1;
        }
    }

    fn angle(&mut self, is_open: bool) {
        if let Some((_, angles)) = self.levels.last_mut() {
            if is_open {
                *angles += 1;
                self.depth += 1;
            } else if *angles > 0 {
                *angles -= 1;
                self.depth -= 1;
            }
        }
    }

    /// After a `,`, the links are done with; after a `;` or a whole item, the `<` are too, as
    /// each was a comparison.
    fn separate(&mut self, ends_statement: bool) {
        if let Some((links, angles)) = self.levels.last_mut() {
            self.depth -= std::mem::take(links);
            if ends_statement {
                self.depth -= std::mem::take(angles);
            }
        }
    }

    fn close(&mut self) {
        // One bracket too many doesn't parse, so what is said of it doesn't matter.
        if self.levels.len() > 1
            && let Some((links, angles)) = self.levels.pop()
        {
            self.depth -= links + angles + 1;
        }
    }
}

/// How deeply the code nests at its deepest: an upper bound on how deep its syntax tree is, in
/// brackets and in what nests without them. It takes no parser, so it can say whether a file is
/// safe to parse.
pub fn nesting(text: &str) -> Nesting {
    let bytes = text.as_bytes();
    let mut open = Open {
        levels: vec![(0, 0)],
        depth: 0,
    };
    let mut deepest = Nesting::default();
    let (mut state, mut index, mut line) = (State::Code, 0, 1);
    // The last character of code that isn't a space, and the line it is on.
    let mut last = (b';', 1);
    for _ in 0..=bytes.len() {
        let Some(&byte) = bytes.get(index) else {
            break;
        };
        if byte == b'\n' {
            line += 1;
            index += 1;
            if state == State::LineComment {
                state = State::Code;
            }
            continue;
        }
        let (next_state, mut advance) = step(text, index, state);
        let is_code = state == State::Code
            && !matches!(next_state, State::LineComment | State::BlockComment(_))
            && !byte.is_ascii_whitespace();
        if is_code {
            let word = word_at(&text[index..]);
            advance = advance.max(if next_state == State::Code {
                word.len()
            } else {
                0
            });
            if last.0 == b'}' && starts_item(byte, word, line > last.1) {
                open.separate(true);
            }
            read_token(&mut open, byte, word, last.0);
            last = (bytes[index + advance - 1], line);
            if open.depth > deepest.depth {
                deepest = Nesting {
                    depth: open.depth,
                    line,
                };
            }
        }
        state = next_state;
        index += advance;
    }
    deepest
}

/// The word or number that `rest` starts with, or nothing.
fn word_at(rest: &str) -> &str {
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    &rest[..rest
        .find(|character| !is_word(character))
        .unwrap_or(rest.len())]
}

/// Whether a token after a `}` starts something new: it can't go on with the expression that
/// the `}` ended.
fn starts_item(byte: u8, word: &str, is_new_line: bool) -> bool {
    match byte {
        b'#' | b'"' | b'\'' => true,
        b'(' | b'[' => is_new_line,
        _ => !word.is_empty() && word != "else" && word != "as",
    }
}

/// Counts what one token opens, closes or links. `last` is the character of code before it.
fn read_token(open: &mut Open, byte: u8, word: &str, last: u8) {
    match byte {
        b'(' | b'[' | b'{' => {
            // A call or an index of what a bracket ended: `f()()`.
            if byte != b'{' && matches!(last, b')' | b']' | b'}') {
                open.link();
            }
            open.levels.push((0, 0));
            open.depth += 1;
        }
        b')' | b']' | b'}' => open.close(),
        b',' => open.separate(false),
        b';' => open.separate(true),
        b'<' => open.angle(true),
        b'>' if !matches!(last, b'-' | b'=') => open.angle(false),
        b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'&' | b'|' | b'!' | b'=' | b'.' | b'?' => {
            open.link();
        }
        _ if NESTING_WORDS.contains(&word) => open.link(),
        _ => {}
    }
}

/// One piece of code, for what needs no syntax tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token<'a> {
    /// A name, keyword or number. `r#type` is `type`.
    Word(&'a str),
    /// What is between a string's quotes, escapes as written.
    Text(&'a str),
    /// Any other character.
    Mark(u8),
}

/// The code of a file, without its comments.
pub fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let (mut state, mut index) = (State::Code, 0);
    // Where the string being read starts, after its opening quote.
    let mut string_start = 0;
    for _ in 0..=text.len() {
        let Some(&byte) = text.as_bytes().get(index) else {
            break;
        };
        if byte == b'\n' && state == State::LineComment {
            state = State::Code;
        }
        let (next_state, mut advance) = step(text, index, state);
        let is_string = |inside: State| matches!(inside, State::String | State::RawString(_));
        if state == State::Code && is_string(next_state) {
            string_start = index + advance;
        } else if is_string(state) && next_state == State::Code {
            tokens.push(Token::Text(&text[string_start..index]));
        } else if state == State::Code && next_state == State::Code && !byte.is_ascii_whitespace() {
            let rest = &text[index..];
            let raw = rest.strip_prefix("r#").map_or("", word_at);
            let word = if raw.is_empty() { word_at(rest) } else { raw };
            if word.is_empty() {
                tokens.push(Token::Mark(byte));
            } else {
                advance = word.len() + if raw.is_empty() { 0 } else { 2 };
                tokens.push(Token::Word(word));
            }
        }
        state = next_state;
        index += advance;
    }
    tokens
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

/// How many bytes at the start of `rest` hold nothing that could end a comment or string in
/// `state`, or start a line: they are passed in one step. Each byte that could is ASCII, so
/// the run ends on a character boundary. In code, none.
fn quiet_run(rest: &str, state: State) -> usize {
    let stops: &[u8] = match state {
        State::LineComment => b"\n",
        State::BlockComment(_) => b"\n/*",
        State::String => b"\n\\\"",
        State::RawString(_) => b"\n\"",
        State::Code => return 0,
    };
    let run = rest.bytes().position(|byte| stops.contains(&byte));
    run.unwrap_or(rest.len())
}

/// The state after the character at `index`, and how many bytes to move past it.
fn step(text: &str, index: usize, state: State) -> (State, usize) {
    let rest = &text[index..];
    let run = quiet_run(rest, state);
    if run > 0 {
        return (state, run);
    }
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

    /// Brackets and what nests without them count alike, and what is beside something else
    /// doesn't nest in it.
    #[test]
    fn nesting_counts_brackets_and_chains() {
        let depth = |source: &str| nesting(source).depth;
        assert_eq!(depth(""), 0);
        assert_eq!(depth("fn f() {}\nfn g() {}\n"), 1);
        assert_eq!(depth(&format!("{}1{}", "(".repeat(9), ")".repeat(9))), 9);
        assert_eq!(depth(&format!("{}1", "!".repeat(9))), 9);
        assert_eq!(depth(&format!("a{}", ".b".repeat(9))), 9);
        assert_eq!(depth(&format!("a{}", "()".repeat(9))), 9);
        assert_eq!(
            depth(&format!("{}u8{}", "A<u8, ".repeat(9), ">".repeat(9))),
            9
        );
        assert_eq!(depth(&"a + b; ".repeat(9)), 1);
        assert_eq!(depth(&"f(!a), ".repeat(9)), 2);
        assert_eq!(depth(&"if a { b } else ".repeat(9)), 18);
        assert_eq!(depth(&"fn f(a: &u8) { !b }\n".repeat(9)), 2);
        // Brackets in strings and comments aren't code.
        assert_eq!(depth("let a = \"((((\"; // (((((\n"), 2);
        let deep = nesting("a;\n(\n(b)\n)");
        assert_eq!((deep.depth, deep.line), (2, 3));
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

    /// Tokens leave comments out, keep strings whole, and take raw names without their `r#`.
    #[test]
    fn tokens_are_words_strings_and_marks() {
        use Token::{Mark, Text, Word};
        assert_eq!(
            tokens("mod r#type; // mod b;\n#[path = \"é.rs\"] /* mod c; */ r#\"d\"e\"# 'f' \"\""),
            [
                Word("mod"),
                Word("type"),
                Mark(b';'),
                Mark(b'#'),
                Mark(b'['),
                Word("path"),
                Mark(b'='),
                Text("é.rs"),
                Mark(b']'),
                Text("d\"e"),
                Mark(b'\''),
                Text(""),
            ]
        );
    }

    /// An identifier ending in `r` or `b` before a quote isn't a raw or byte string prefix.
    #[test]
    fn prefixes_only_start_tokens() {
        assert_eq!(texts("let s = for_r\"x // y\"; // z\n"), [(1, "// z")]);
    }
}
