//! What a check reports, and the exception comments that waive it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

/// One broken rule or suggestion, at a place in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// A registry ID: `R11`, `S1`.
    pub id: &'static str,
    /// 1-based, as editors show it.
    pub line: usize,
    /// The last line the finding covers: a function's closing brace for R4. Equal to `line`
    /// for a finding about one line.
    pub line_last: usize,
    /// 1-based, in characters.
    pub column: usize,
    /// About the file as a whole (an average), not particular lines. Linting only changed
    /// lines judges these on new files only.
    pub whole_file: bool,
    pub message: String,
}

impl Finding {
    pub fn at(id: &'static str, line: usize, column: usize, message: String) -> Finding {
        assert!(line >= 1);
        assert!(column >= 1);
        Finding {
            id,
            line,
            line_last: line,
            column,
            whole_file: false,
            message,
        }
    }
}

/// A reason shorter than this many words doesn't say why.
const REASON_WORDS_MIN: usize = 4;
/// The lines a reason may run over that are read to judge it.
const REASON_LINES_MAX: usize = 4;

/// Whether this says why: a word such as `needed` doesn't.
pub fn is_reason(text: &str) -> bool {
    assert!(!text.contains('\n'), "the lines are joined first");
    let words = distinct_words(text);
    assert!(words <= text.len());
    words >= REASON_WORDS_MIN
}

/// How many different words with a letter or digit this has: `a a a a` says no more than `a`.
pub fn distinct_words(text: &str) -> usize {
    let words = text.split_whitespace();
    let words = words.filter(|word| word.chars().any(char::is_alphanumeric));
    let words: std::collections::BTreeSet<&str> = words.collect();
    assert!(!words.contains(""), "a word has characters");
    words.len()
}

/// How many lines come before a file's first code: only there does a `//!` comment speak for the
/// whole file. Further down it is in a string, or about a module.
pub fn header_len(text: &str) -> usize {
    let mut in_block = false;
    let mut count = 0;
    for line in text.lines() {
        let line = line.trim();
        in_block |= line.starts_with("/*");
        let is_header = line.is_empty() || line.starts_with("//") || line.starts_with("#!");
        if !in_block && !is_header {
            break;
        }
        in_block &= !line.contains("*/");
        count += 1;
    }
    assert!(count <= text.lines().count());
    count
}

/// The exception comments of one file, for `// <ID> exception: <reason>`. One whose reason is
/// shorter than four words waives nothing.
#[derive(Debug)]
pub struct Exceptions<'a> {
    lines: Vec<&'a str>,
    /// The indexes of the file-wide comment lines: `//!`.
    file_wide: Vec<usize>,
}

impl<'a> Exceptions<'a> {
    pub fn new(text: &'a str) -> Exceptions<'a> {
        let lines: Vec<&str> = text.lines().collect();
        let header = lines.iter().take(header_len(text)).enumerate();
        let file_wide = header.filter(|(_, line)| line.trim_start().starts_with("//!"));
        let file_wide: Vec<usize> = file_wide.map(|(index, _)| index).collect();
        assert!(file_wide.len() <= lines.len());
        Exceptions { lines, file_wide }
    }

    /// True when `<id> exception:` is on the 1-based `line`, in the comments and attributes
    /// directly above it, or in a file-wide `//!` comment.
    pub fn waives(&self, id: &str, line: usize) -> bool {
        self.waiver(id, line).is_some()
    }

    /// The 1-based line of the `<id> exception:` comment that waives `id` on `line`, if one
    /// does: on the line itself, in the block directly above it, or file-wide.
    pub fn waiver(&self, id: &str, line: usize) -> Option<usize> {
        let marker = format!("{id} exception:");
        let mut found = self.comments(&marker, line).into_iter();
        let index = found.find(|&index| is_reason(&self.reason(index, &marker)))?;
        assert!(index < self.lines.len(), "it is a line of the file");
        Some(index + 1)
    }

    /// Whether a comment would waive `id` on `line` if it gave a reason.
    pub fn lacks_reason(&self, id: &str, line: usize) -> bool {
        let found = self.comments(&format!("{id} exception:"), line);
        !found.is_empty() && self.waiver(id, line).is_none()
    }

    /// The indexes of the comments with this marker that are about the 1-based `line`, nearest
    /// first.
    fn comments(&self, marker: &str, line: usize) -> Vec<usize> {
        assert!(line >= 1, "lines count from 1");
        let index = line - 1;
        let mut found = Vec::new();
        let has_marker = |at: usize| {
            let text = self.lines.get(at);
            text.is_some_and(|text| contains_marker(text, marker))
        };
        if has_marker(index) {
            found.push(index);
        }
        for at in (0..index.min(self.lines.len())).rev() {
            let text = self.lines[at].trim_start();
            // The block runs through Rust's attributes (`#[test]`), but only comments carry
            // markers: an `#[expect]` reason is Clippy's.
            let is_comment = text.starts_with("//");
            if !is_comment && !text.starts_with("#[") {
                break;
            }
            if is_comment && has_marker(at) {
                found.push(at);
            }
        }
        found.extend(self.file_wide.iter().copied().filter(|&at| has_marker(at)));
        assert!(found.iter().all(|&at| at < self.lines.len()));
        found
    }

    /// What follows the marker, there and on the comment lines after it.
    fn reason(&self, index: usize, marker: &str) -> String {
        assert!(index < self.lines.len(), "the comment was found there");
        let first = self.lines[index];
        let at = first
            .find(marker)
            .map_or(first.len(), |at| at + marker.len());
        let mut reason = first[at..].to_owned();
        if first.trim_start().starts_with("//") {
            let after = self.lines[index + 1..].iter().map(|line| line.trim_start());
            let after = after.take_while(|line| line.starts_with("//"));
            for line in after.take(REASON_LINES_MAX) {
                if line.contains(" exception:") {
                    break;
                }
                reason.push(' ');
                reason.push_str(line.trim_start_matches(['/', '!']));
            }
        }
        assert!(!reason.contains('\n'), "lines are joined with spaces");
        reason
    }
}

/// Matches `marker` only at the start of an ID, so `R2 exception:` doesn't match inside
/// `R12 exception:`.
fn contains_marker(text: &str, marker: &str) -> bool {
    text.match_indices(marker).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        !before.is_some_and(char::is_alphanumeric)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An exception waives its rule on its own line, from the comment block directly above,
    /// or file-wide, and nowhere else.
    #[test]
    fn exceptions_waive_on_the_line_above_or_file_wide() {
        let text = "\
//! R6 exception: a fixture with one thread.
fn f() void {
    // R2 exception: the event loop runs until the process exits.
    // It never returns.
    while (true) {}
    g() catch {}; // R7 exception: a lost log line is harmless.

    while (true) {}
}
";
        let exceptions = Exceptions::new(text);
        assert!(exceptions.waives("R2", 5));
        assert!(exceptions.waives("R7", 6));
        assert!(exceptions.waives("R6", 8));
        assert!(
            !exceptions.waives("R2", 8),
            "a blank line ends the comment block"
        );
        assert!(!exceptions.waives("R7", 5));
    }

    /// A `//!` line in a string, or in a module further down, says nothing about the file.
    #[test]
    fn only_the_header_speaks_for_the_file() {
        let header = "/* A licence.\n   More. */\n#![deny(warnings)]\n\n//! R6 exception: ";
        let text = format!("{header}one thread uses it.\nlet a = 1;\nlet b = 2;\n");
        assert!(Exceptions::new(&text).waives("R6", 7));
        let quoted = "let a = \"\n//! R6 exception: one thread uses it.\n\";\n\nlet b = 2;\n";
        assert_eq!(header_len(quoted), 0);
        assert!(!Exceptions::new(quoted).waives("R6", 5));
    }

    /// A reason of a word or two waives nothing, but it can go on over the next lines.
    #[test]
    fn an_exception_needs_a_reason() {
        let text = "\
//! R1 exception: ok
fn f() void {
    // R2 exception: a
    // server runs until stopped.
    while (true) {}
    while (true) {} // R2 exception: - - - -
}
";
        let exceptions = Exceptions::new(text);
        assert!(!exceptions.waives("R1", 2));
        assert!(exceptions.lacks_reason("R1", 2));
        assert_eq!(exceptions.waiver("R2", 5), Some(3));
        assert!(!exceptions.lacks_reason("R2", 5));
        assert!(!exceptions.waives("R2", 6));
        assert!(!exceptions.lacks_reason("R6", 2), "there is none");
    }

    /// `R12 exception:` names R12 only: it must not waive R2.
    #[test]
    fn an_exception_names_exactly_one_rule() {
        let exceptions = Exceptions::new("// R12 exception: it names only R12.\nwhile (true) {}\n");
        assert!(exceptions.waives("R12", 2));
        assert!(!exceptions.waives("R2", 2));
    }

    /// A Rust exception above a function reads through its attributes; an attribute's own
    /// text never waives anything.
    #[test]
    fn exceptions_read_through_attributes() {
        let text = "\
// R4 exception: a generated table, kept in one place.
#[must_use]
#[expect(clippy::too_many_lines, reason = \"R6 exception: not a comment\")]
fn table() {}
";
        let exceptions = Exceptions::new(text);
        assert!(exceptions.waives("R4", 4));
        assert!(!exceptions.waives("R6", 4));
    }

    #[test]
    fn findings_at_a_line_cover_that_line() {
        let finding = Finding::at("R11", 3, 101, "long".to_owned());
        assert_eq!(finding.line_last, 3);
        assert!(!finding.whole_file);
    }
}
