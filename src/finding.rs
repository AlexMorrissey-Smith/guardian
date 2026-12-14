//! What a check reports, and the exception comments that waive it.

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

/// The exception comments of one file, for `// <ID> exception: <reason>`, or
/// `# <ID> exception: <reason>` in Python.
#[derive(Debug)]
pub struct Exceptions<'a> {
    lines: Vec<&'a str>,
    /// The file-wide comment lines: `//!` in Zig and Rust; in Python, the comments before
    /// the module's first statement.
    file_wide: Vec<&'a str>,
    /// What starts a comment line: `//`; `#` in Python; `//`, `/*` and `*` in TypeScript,
    /// whose doc comments are blocks.
    comments: &'static [&'static str],
    /// What starts a line that the comment block above a declaration reads through:
    /// Rust's attributes, Python's decorators.
    annotation: &'static str,
}

/// The quotes that open a Python docstring.
const DOCSTRING_QUOTES: [&str; 2] = ["\"\"\"", "'''"];

impl<'a> Exceptions<'a> {
    /// The exceptions in a Zig or Rust file.
    pub fn new(text: &'a str) -> Exceptions<'a> {
        let lines: Vec<&str> = text.lines().collect();
        let file_wide = lines
            .iter()
            .map(|line| line.trim_start())
            .filter(|line| line.starts_with("//!"))
            .collect();
        Exceptions {
            lines,
            file_wide,
            comments: &["//"],
            annotation: "#[",
        }
    }

    /// The exceptions in a Swift file: comments and attributes as in TypeScript, and
    /// file-wide ones are the comments before the first declaration.
    pub fn swift(text: &'a str) -> Exceptions<'a> {
        Exceptions::typescript(text)
    }

    /// The exceptions in a TypeScript or JavaScript file. File-wide ones are the comments
    /// before the first statement, after any `#!` line and `"use strict"`.
    pub fn typescript(text: &'a str) -> Exceptions<'a> {
        const COMMENTS: [&str; 3] = ["//", "/*", "*"];
        let lines: Vec<&str> = text.lines().collect();
        let mut file_wide = Vec::new();
        for line in &lines {
            let trimmed = line.trim();
            let is_preamble = trimmed.is_empty()
                || trimmed.starts_with("#!")
                || ["\"use strict\"", "'use strict'"]
                    .iter()
                    .any(|directive| trimmed.starts_with(directive));
            if is_preamble {
                continue;
            }
            if !COMMENTS.iter().any(|comment| trimmed.starts_with(comment)) {
                break;
            }
            file_wide.push(trimmed);
        }
        Exceptions {
            lines,
            file_wide,
            comments: &COMMENTS,
            annotation: "@",
        }
    }

    /// The exceptions in a Python file. File-wide ones are the `#` comments before the first
    /// statement; the module docstring may come among them.
    pub fn python(text: &'a str) -> Exceptions<'a> {
        let lines: Vec<&str> = text.lines().collect();
        let mut file_wide = Vec::new();
        let mut open_quote: Option<&str> = None;
        for line in &lines {
            let trimmed = line.trim();
            if let Some(quote) = open_quote {
                if trimmed.contains(quote) {
                    open_quote = None;
                }
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with('#') {
                file_wide.push(trimmed);
                continue;
            }
            let quote = DOCSTRING_QUOTES
                .into_iter()
                .find(|quote| trimmed.starts_with(quote));
            match quote {
                // A docstring that closes on its own line takes just that line.
                Some(quote)
                    if trimmed.len() > quote.len() && trimmed[quote.len()..].contains(quote) => {}
                Some(quote) => open_quote = Some(quote),
                None => break,
            }
        }
        Exceptions {
            lines,
            file_wide,
            comments: &["#"],
            annotation: "@",
        }
    }

    /// True when `<id> exception:` is on the 1-based `line`, in the comments and attributes
    /// directly above it, or in a file-wide `//!` comment.
    pub fn waives(&self, id: &str, line: usize) -> bool {
        self.waiver(id, line).is_some()
    }

    /// The 1-based line of the `<id> exception:` comment that waives `id` on `line`, if one
    /// does: on the line itself, in the block directly above it, or file-wide.
    pub fn waiver(&self, id: &str, line: usize) -> Option<usize> {
        assert!(line >= 1);
        let marker = format!("{id} exception:");
        let index = line - 1;
        if self
            .lines
            .get(index)
            .is_some_and(|text| contains_marker(text, &marker))
        {
            return Some(line);
        }
        let end = index.min(self.lines.len());
        // The block above runs through attributes (`#[test]`) and decorators as well as
        // comments, but only comments carry markers: an `#[expect]` reason is Clippy's.
        let is_comment = |text: &str| self.comments.iter().any(|start| text.starts_with(start));
        for at in (0..end).rev() {
            let text = self.lines[at].trim_start();
            if !(is_comment(text) || text.starts_with(self.annotation)) {
                break;
            }
            if is_comment(text) && contains_marker(text, &marker) {
                return Some(at + 1);
            }
        }
        let wide = self
            .file_wide
            .iter()
            .find(|text| contains_marker(text, &marker))?;
        let at = self
            .lines
            .iter()
            .position(|text| text.trim() == wide.trim());
        Some(at.map_or(1, |at| at + 1))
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
//! R6 exception: single-threaded fixture.
fn f() void {
    // R2 exception: the event loop runs until the process exits.
    // It never returns.
    while (true) {}
    g() catch {}; // R7 exception: best-effort log flush.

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

    /// Python's exceptions use `#`, read through decorators, and are file-wide in the
    /// comments before the first statement, around the module docstring.
    #[test]
    fn python_exceptions() {
        let text = "\
#!/usr/bin/env python3
\"\"\"The module.

R6 exception: in a docstring, which is not a comment.
\"\"\"
# R8 exception: this module is the plugin loader.
import os

# R4 exception: a generated table, kept in one place.
@decorator
def table():
    while True:  # R2 exception: the server loop runs until SIGTERM.
        pass
# R7 exception: not file-wide, it comes after code.
";
        let exceptions = Exceptions::python(text);
        assert!(exceptions.waives("R8", 13));
        assert!(exceptions.waives("R4", 11));
        assert!(exceptions.waives("R2", 12));
        assert!(!exceptions.waives("R6", 12));
        assert!(!exceptions.waives("R7", 12));
        assert!(
            !exceptions.waives("R4", 13),
            "a statement ends the block above"
        );
    }

    /// `R12 exception:` names R12 only: it must not waive R2.
    #[test]
    fn an_exception_names_exactly_one_rule() {
        let exceptions = Exceptions::new("// R12 exception: names R12.\nwhile (true) {}\n");
        assert!(exceptions.waives("R12", 2));
        assert!(!exceptions.waives("R2", 2));
    }

    #[test]
    fn findings_at_a_line_cover_that_line() {
        let finding = Finding::at("R11", 3, 101, "long".to_owned());
        assert_eq!(finding.line_last, 3);
        assert!(!finding.whole_file);
    }
}
