//! Mutants that no test can notice, each with its reason, kept in `accepted-mutants.txt` at
//! the project's root so they aren't reported again. Adapted from gui's
//! `tools/accepted_faults.txt`.
//!
//! ```text
//! # Only makes a later mistake with freed memory easier to see.
//! src/pool.zig remove: slot.value = undefined; => (gone)
//! ```
//!
//! An entry names the file, the function, and the line before and after the change, but not
//! the line number, which other changes move. Each needs a reason in a `#` comment above it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::Mutant;
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE: &str = "accepted-mutants.txt";

/// The accepted mutants, by entry, with their reasons.
#[derive(Debug, Default)]
pub struct Accepted {
    pub entries: BTreeMap<String, String>,
}

impl Accepted {
    /// Reads the project's list; empty when it has none.
    pub fn load(project_root: &Path) -> Result<Accepted, String> {
        match std::fs::read_to_string(project_root.join(FILE)) {
            Ok(text) => Accepted::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Accepted::default()),
            Err(error) => Err(format!("{FILE}: {error}")),
        }
    }

    pub fn parse(text: &str) -> Result<Accepted, String> {
        let mut accepted = Accepted::default();
        let mut reason = String::new();
        let mut in_comment = false;
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if let Some(comment) = line.strip_prefix('#') {
                if !in_comment {
                    reason.clear();
                }
                in_comment = true;
                if !reason.is_empty() {
                    reason.push(' ');
                }
                reason.push_str(comment.trim());
                continue;
            }
            in_comment = false;
            if line.is_empty() {
                reason.clear();
                continue;
            }
            if reason.is_empty() {
                return Err(format!(
                    "{FILE}:{}: give the reason in a `#` comment above it",
                    number + 1
                ));
            }
            accepted.entries.insert(line.to_owned(), reason.clone());
        }
        Ok(accepted)
    }

    pub fn holds(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }
}

/// A mutant's entry: `<path> <function>: <line> => <line changed>`, or `(gone)` for a line
/// that the change empties.
pub fn key(path: &str, text: &str, mutant: &Mutant) -> String {
    // A removed statement takes its line break with it: its line is the one it starts on.
    let start = text[..mutant.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[mutant.start..]
        .find('\n')
        .map_or(text.len(), |at| mutant.start + at);
    let before = text[start..end].trim();
    let after = format!(
        "{}{}{}",
        &text[start..mutant.start],
        mutant.replacement,
        &text[mutant.end.min(end)..end]
    );
    let after = match after.trim() {
        "" => "(gone)",
        changed => changed,
    };
    format!("{path} {}: {before} => {after}", mutant.owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An entry needs a reason above it; a blank line ends a group and its reason.
    #[test]
    fn entries_need_a_reason() {
        let text = "# Only for debugging.\n# Never seen.\na b: x => y\nc d: x => y\n\n# Two.\ne \
         f: x => y\n";
        let accepted = Accepted::parse(text).expect("every entry has a reason");
        assert_eq!(
            accepted.entries["a b: x => y"],
            "Only for debugging. Never seen."
        );
        assert_eq!(
            accepted.entries["c d: x => y"],
            "Only for debugging. Never seen."
        );
        assert_eq!(accepted.entries["e f: x => y"], "Two.");
        let missing = Accepted::parse("# Fine.\na b: x => y\n\ng h: x => y\n");
        assert_eq!(
            missing.expect_err("the last entry has no reason"),
            "accepted-mutants.txt:4: give the reason in a `#` comment above it"
        );
    }

    /// The entry is the same wherever the line moves, and a removed statement is `(gone)`.
    #[test]
    fn key_names_the_change_without_its_line() {
        let text = "fn f() void {\n    x = 1;\n    if (a < b) g();\n}\n";
        let swapped = text.find('<').expect("the text has a <");
        let swap = Mutant {
            line: 3,
            column: 11,
            start: swapped,
            end: swapped + 1,
            original: "<".to_owned(),
            replacement: "<=".to_owned(),
            kind: crate::mutate::Kind::Comparison,
            function: Some((1, 4)),
            owner: "f".to_owned(),
        };
        assert_eq!(
            key("src/a.zig", text, &swap),
            "src/a.zig f: if (a < b) g(); => if (a <= b) g();"
        );
        let removed = text.find("    x = 1;").expect("the text has the statement");
        let gone = Mutant {
            start: removed,
            end: removed + "    x = 1;\n".len(),
            original: "x = 1;".to_owned(),
            replacement: String::new(),
            kind: crate::mutate::Kind::Statement,
            ..swap
        };
        assert_eq!(
            key("src/a.zig", text, &gone),
            "src/a.zig f: x = 1; => (gone)"
        );
    }
}
