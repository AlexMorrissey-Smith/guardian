//! Exceptions that someone approved. In a project with a `docs/exceptions.md`, each
//! `<ID> exception:` comment for a rule must be in that list, so a new one can't slip in
//! unseen. `guardian.toml` can name another file:
//!
//! ```toml
//! [exceptions]
//! approved = "docs/approved.md"
//! ```
//!
//! The list is a Markdown file. Each table row whose first cell is a rule's ID approves that
//! rule's exceptions in the files and folders its second cell has in backticks:
//!
//! ```text
//! | R9 | `src/state/erased.zig` | Casts stored entities back to their type |
//! ```
//!
//! Adapted from gui's `tools/lint/project.zig`.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::audit::Exception;
use crate::config;
use crate::finding::Finding;
use crate::registry::{Kind, id_kind};
use std::path::Path;

pub const FILE_DEFAULT: &str = "docs/exceptions.md";

#[derive(Debug)]
pub struct Approved {
    /// The list's path, from the root.
    file: String,
    /// Rule IDs, each with the paths its row names.
    rows: Vec<(String, Vec<String>)>,
}

impl Approved {
    /// The project's list. None when it has none; a file that `guardian.toml` names must exist.
    pub fn load(root: &Path) -> Result<Option<Approved>, String> {
        let settings = config::read(root)?;
        let named = settings
            .get("exceptions")
            .and_then(|exceptions| exceptions.get("approved"));
        let file = match named {
            Some(value) => value.as_str().ok_or_else(|| {
                format!("{}: `[exceptions] approved` must be a path", config::FILE)
            })?,
            None if root.join(FILE_DEFAULT).is_file() => FILE_DEFAULT,
            None => return Ok(None),
        };
        let text =
            std::fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
        Ok(Some(Approved::parse(file, &text)))
    }

    fn parse(file: &str, text: &str) -> Approved {
        let rows = text
            .lines()
            .filter_map(|line| {
                let mut cells = line.trim().strip_prefix('|')?.split('|').map(str::trim);
                let id = cells.next().filter(|id| id_kind(id).is_some())?;
                // Odd parts are what stands between two backticks.
                let paths = cells.next()?.split('`').skip(1).step_by(2);
                let paths = paths.map(|path| path.trim_end_matches('/').to_owned());
                Some((id.to_owned(), paths.collect()))
            })
            .collect();
        Approved {
            file: file.to_owned(),
            rows,
        }
    }

    fn covers(&self, id: &str, path: &str) -> bool {
        self.rows.iter().any(|(rule, paths)| {
            rule == id
                && paths.iter().any(|approved| {
                    path.strip_prefix(approved.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
        })
    }

    /// A finding for each exception to a rule that the list doesn't have. It carries that
    /// rule's ID, and no comment waives it.
    pub fn check(&self, exceptions: &[Exception]) -> Vec<Finding> {
        exceptions
            .iter()
            .filter(|exception| id_kind(exception.id) == Some(Kind::Rule))
            .filter(|exception| !self.covers(exception.id, &exception.path))
            .map(|exception| {
                let message = format!(
                    "this exception isn't in {}; add it there once it is approved",
                    self.file
                );
                Finding::at(exception.id, exception.line, 1, message)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row covers its files and what is in its folders, for its own rule, and only by the
    /// paths in its second cell.
    #[test]
    fn rows_cover_files_and_folders() {
        let text = "\
| Rule | Where | Reason |
| ---- | ----- | ------ |
| R9 | `src/erased.zig`, and files in `src/c/` | Like `src/other.zig` |
";
        let approved = Approved::parse("list.md", text);
        assert!(approved.covers("R9", "src/erased.zig"));
        assert!(approved.covers("R9", "src/c/deep/a.zig"));
        assert!(!approved.covers("R9", "src/cc/a.zig"));
        assert!(!approved.covers("R9", "src/other.zig"));
        assert!(!approved.covers("R6", "src/erased.zig"));
    }

    /// Only exceptions to rules need a row. A project without a list needs none, and a file
    /// that `guardian.toml` names must be there.
    #[test]
    fn unlisted_exceptions_are_findings() {
        use crate::testing::TempDir;
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let dir = TempDir::new("approved");
        dir.write(
            "src/a.zig",
            "pub var a: u8 = 0; // R6 exception: one thread uses it.\n\
             // S9 exception: the name C gives it.\npub const buf = 1;\n",
        );
        let found = || -> Vec<(&'static str, usize)> {
            crate::lint::lint_file(&registry, dir.path(), "src/a.zig")
                .findings
                .iter()
                .map(|finding| (finding.id, finding.line))
                .collect()
        };
        assert_eq!(found(), []);
        dir.write(
            "docs/exceptions.md",
            "| R9 | `src/a.zig` | Another rule |\n",
        );
        assert_eq!(found(), [("R6", 1)]);
        dir.write("docs/exceptions.md", "| R6 | `src/` | One thread |\n");
        assert_eq!(found(), []);
        dir.write("guardian.toml", "[exceptions]\napproved = \"list.md\"\n");
        let file = crate::lint::lint_file(&registry, dir.path(), "src/a.zig");
        assert_eq!(file.notes.len(), 1, "a missing list fails the lint");
    }
}
