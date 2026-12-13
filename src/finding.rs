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

/// The exception comments of one file, for `// <ID> exception: <reason>`.
#[derive(Debug)]
pub struct Exceptions<'a> {
    lines: Vec<&'a str>,
    /// The file-wide `//!` comment lines.
    file_wide: Vec<&'a str>,
}

impl<'a> Exceptions<'a> {
    pub fn new(text: &'a str) -> Exceptions<'a> {
        let lines: Vec<&str> = text.lines().collect();
        let file_wide = lines
            .iter()
            .map(|line| line.trim_start())
            .filter(|line| line.starts_with("//!"))
            .collect();
        Exceptions { lines, file_wide }
    }

    /// True when `<id> exception:` is on the 1-based `line`, in the comments and attributes
    /// directly above it, or in a file-wide `//!` comment.
    pub fn waives(&self, id: &str, line: usize) -> bool {
        assert!(line >= 1);
        let marker = format!("{id} exception:");
        let index = line - 1;
        if self
            .lines
            .get(index)
            .is_some_and(|text| contains_marker(text, &marker))
        {
            return true;
        }
        let above = self.lines[..index.min(self.lines.len())].iter().rev();
        // The block above runs through attributes (`#[test]`, `#[must_use]`) as well as
        // comments, but only comments carry markers: an `#[expect]` reason is Clippy's.
        let block = above
            .map(|text| text.trim_start())
            .take_while(|text| text.starts_with("//") || text.starts_with("#["));
        for text in block {
            if text.starts_with("//") && contains_marker(text, &marker) {
                return true;
            }
        }
        self.file_wide
            .iter()
            .any(|text| contains_marker(text, &marker))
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
