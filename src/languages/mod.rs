//! Which language a file is in, and the checks for it. Each language finds its own comments
//! (string syntax differs), and shares the checks that only need lines and comments.

mod zig;

use crate::finding::{Exceptions, Finding};
use crate::registry::{Language, Registry};

/// Git pathspecs that cover every file a language here checks, for git commands that only
/// need sources. `*` matches across directories in a pathspec.
pub const PATHSPECS: [&str; 1] = ["*.zig"];

/// The language of a file guardian checks, or None for every other file.
pub fn detect(path: &str) -> Option<Language> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    // build.zig is the project's build configuration, which the rules don't cover.
    if name == "build.zig" {
        return None;
    }
    let extension = name.rsplit_once('.').map(|(_, extension)| extension)?;
    match extension {
        "zig" => Some(Language::Zig),
        _ => None,
    }
}

/// A comment: its 1-based line, 1-based column of its `//`, and its text from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment<'a> {
    pub line: usize,
    pub column: usize,
    pub text: &'a str,
}

/// Every finding in one file's source, after exceptions, sorted by place.
pub fn lint(registry: &Registry, language: Language, text: &str) -> Vec<Finding> {
    let comments = match language {
        Language::Zig => zig::comments(text),
    };
    let mut findings = Vec::new();
    check_line_length(registry, text, &mut findings);
    check_debt_markers(&comments, &mut findings);

    let exceptions = Exceptions::new(text);
    findings.retain(|finding| !exceptions.waives(finding.id, finding.line));
    findings.sort_by_key(|finding| (finding.line, finding.column));
    findings
}

/// R11: lines over the column limit, counted in characters.
fn check_line_length(registry: &Registry, text: &str, findings: &mut Vec<Finding>) {
    let limit = usize::try_from(registry.limits.line_columns_max).expect("a u32 fits in usize");
    for (index, line) in text.lines().enumerate() {
        let columns = line.chars().count();
        if columns > limit {
            let message = format!("line is {columns} columns; the limit is {limit}");
            findings.push(Finding::at("R11", index + 1, limit + 1, message));
        }
    }
}

/// R20: `TODO`, `FIXME` and `XXX` in comments, as whole words, so `TODOs` and `\uXXXX`
/// aren't markers.
fn check_debt_markers(comments: &[Comment<'_>], findings: &mut Vec<Finding>) {
    for comment in comments {
        for marker in ["TODO", "FIXME", "XXX"] {
            for (at, _) in comment.text.match_indices(marker) {
                let before = comment.text[..at].chars().next_back();
                let after = comment.text[at + marker.len()..].chars().next();
                let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
                if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                    continue;
                }
                let column = comment.column + comment.text[..at].chars().count();
                let message = format!("{marker} comment");
                findings.push(Finding::at("R20", comment.line, column, message));
            }
        }
    }
}

/// Every check ID this module can report, so a test can confirm each is in the registry.
#[cfg(test)]
pub const REPORTED_IDS: [&str; 2] = ["R11", "R20"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn ids(text: &str) -> Vec<&'static str> {
        let registry = registry::load().expect("the shipped registry is valid");
        lint(&registry, Language::Zig, text)
            .iter()
            .map(|finding| finding.id)
            .collect()
    }

    #[test]
    fn detect_picks_languages_by_extension() {
        assert_eq!(detect("src/main.zig"), Some(Language::Zig));
        assert_eq!(detect("build.zig"), None);
        assert_eq!(detect("tools/build.zig"), None);
        assert_eq!(detect("README.md"), None);
        assert_eq!(detect("Makefile"), None);
    }

    /// Every ID a check reports is a registry entry for the language.
    #[test]
    fn reported_ids_are_in_the_registry() {
        let registry = registry::load().expect("the shipped registry is valid");
        for id in REPORTED_IDS {
            let entry = registry.find(id).expect("reported IDs are registered");
            assert!(
                entry.checked_by(Language::Zig).is_some(),
                "{id} applies to Zig"
            );
        }
    }

    /// R11 counts characters, not bytes, and fires only past the limit.
    #[test]
    fn line_length_counts_characters() {
        let at_limit = format!("// {}\n", "é".repeat(97));
        assert_eq!(ids(&at_limit), Vec::<&str>::new());
        let over = format!("// {}\n", "x".repeat(98));
        assert_eq!(ids(&over), ["R11"]);
    }

    /// R20 fires on whole-word markers in comments, not in strings or inside words.
    #[test]
    fn debt_markers_are_whole_words_in_comments() {
        assert_eq!(ids("// TODO: finish\n"), ["R20"]);
        assert_eq!(ids("const a = 1; // FIXME later\n"), ["R20"]);
        assert_eq!(ids("// TODOs are tracked elsewhere\n"), Vec::<&str>::new());
        assert_eq!(
            ids("const s = \"// TODO in a string\";\n"),
            Vec::<&str>::new()
        );
        assert_eq!(ids("const s = \"\\u{XXXX}\";\n"), Vec::<&str>::new());
        assert_eq!(
            ids("    \\\\ multiline // TODO string\n"),
            Vec::<&str>::new()
        );
    }

    /// An exception comment waives the finding it names.
    #[test]
    fn exceptions_are_applied() {
        assert_eq!(
            ids("// TODO: x // R20 exception: tracked in issue 12\n"),
            Vec::<&str>::new()
        );
    }
}
