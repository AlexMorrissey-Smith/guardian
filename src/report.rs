//! How findings are shown: one line each, `path:line:column: ID message`, then one line per
//! ID with its title and the registry's fix, so the fix is printed once, not per finding.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::finding::Finding;
use crate::project::Project;
use crate::registry::{Kind, Language, Registry};
use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::path::Path;

/// A file's findings, as they will be shown.
#[derive(Debug, Clone)]
pub struct FileFindings {
    pub path: String,
    pub findings: Vec<Finding>,
    /// Notes about the file: a read error, or counts over the baseline.
    pub notes: Vec<String>,
    /// Why the file couldn't be parsed, if it couldn't: only the checks that need no syntax tree
    /// ran. A file is like that while it is being edited, so it doesn't fail the lint.
    pub unparsed: Option<String>,
    /// Functions whose ownership wasn't followed: too long, or with too many paths or a
    /// labelled switch.
    pub unfollowed: Vec<String>,
}

/// One diagnostic from an outside tool: its file (absolute, or relative to the build root),
/// and the finding.
pub type Located = (String, Finding);

/// Findings by project-relative path. Files outside the project (dependencies, the standard
/// library) are left out: they aren't the project's to fix.
pub fn group(project: &Project, build_root: &Path, found: Vec<Located>) -> Vec<FileFindings> {
    let mut by_path: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    for (file, finding) in found {
        let absolute = build_root.join(&file);
        let Some(path) = project.relative(&absolute) else {
            continue;
        };
        by_path.entry(path).or_default().push(finding);
    }
    by_path
        .into_iter()
        .map(|(path, mut findings)| {
            findings.sort_by_key(|finding| (finding.line, finding.column));
            FileFindings {
                unfollowed: Vec::new(),
                path,
                findings,
                notes: Vec::new(),
                unparsed: None,
            }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Rendered {
    pub text: String,
    pub rules: usize,
    pub suggestions: usize,
}

/// Which findings to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    Rules,
    Suggestions,
    Both,
}

/// Renders the rule findings, then the suggestion findings, as `show` says, at most `cap`
/// lines of each, so a hook's output can't flood an agent's context.
pub fn render(
    registry: &Registry,
    files: &[FileFindings],
    show: Show,
    cap: Option<usize>,
) -> Rendered {
    let mut rendered = Rendered::default();
    let mut ids = BTreeMap::new();
    let kinds: &[Kind] = match show {
        Show::Rules => &[Kind::Rule],
        Show::Suggestions => &[Kind::Suggestion],
        Show::Both => &[Kind::Rule, Kind::Suggestion],
    };
    for &kind in kinds {
        let mut shown = 0;
        for file in files {
            if kind == Kind::Rule {
                write_notes(&mut rendered.text, file);
            }
            let language = crate::languages::detect(&file.path);
            for finding in file
                .findings
                .iter()
                .filter(|finding| kind_of(registry, finding) == kind)
            {
                match kind {
                    Kind::Rule => rendered.rules += 1,
                    Kind::Suggestion => rendered.suggestions += 1,
                }
                if cap.is_none_or(|cap| shown < cap) {
                    write_finding(&mut rendered.text, registry, &file.path, finding);
                    ids.entry(finding.id).or_insert(language);
                    shown += 1;
                }
            }
        }
        let total = if kind == Kind::Rule {
            rendered.rules
        } else {
            rendered.suggestions
        };
        if total > shown {
            append(
                &mut rendered.text,
                format_args!("... and {} more\n", total - shown),
            );
        }
    }
    write_legend(&mut rendered.text, registry, &ids);
    rendered
}

/// What a file's findings don't say: its notes, and why it couldn't be parsed.
fn write_notes(text: &mut String, file: &FileFindings) {
    for note in &file.notes {
        append(text, format_args!("{}: {note}\n", file.path));
    }
    if let Some(reason) = &file.unparsed {
        append(
            text,
            format_args!(
                "{}: can't be parsed, so most rules weren't checked: {reason}\n",
                file.path
            ),
        );
    }
}

/// Appends formatted text. Writing to a `String` can't fail: it only allocates.
pub fn append(text: &mut String, arguments: fmt::Arguments<'_>) {
    text.write_fmt(arguments)
        .expect("formatting into a String only fails if a Display impl fails, and ours don't");
}

fn kind_of(registry: &Registry, finding: &Finding) -> Kind {
    registry
        .find(finding.id)
        .map_or(Kind::Rule, |entry| entry.kind)
}

fn write_finding(text: &mut String, registry: &Registry, path: &str, finding: &Finding) {
    let (line, column, id) = (finding.line, finding.column, finding.id);
    append(text, format_args!("{path}:{line}:{column}: {id}"));
    if let Some(entry) = registry.find(id).filter(|entry| !entry.protects.is_empty()) {
        append(text, format_args!(" ({})", entry.protects.join(", ")));
    }
    append(text, format_args!(" {}\n", finding.message));
}

/// One line per ID shown: its title, and what to do instead, in the language of the first file
/// it was shown for.
fn write_legend(
    text: &mut String,
    registry: &Registry,
    ids: &BTreeMap<&'static str, Option<Language>>,
) {
    for (&id, &language) in ids {
        if let Some(entry) = registry.find(id) {
            append(
                text,
                format_args!("  {id} {}: {}\n", entry.title, entry.hint_for(language)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn files() -> Vec<FileFindings> {
        vec![FileFindings {
            unfollowed: Vec::new(),
            path: "src/a.zig".to_owned(),
            findings: vec![
                Finding::at(
                    "R11",
                    3,
                    101,
                    "line is 104 columns; the limit is 100".to_owned(),
                ),
                Finding::at(
                    "R11",
                    9,
                    101,
                    "line is 120 columns; the limit is 100".to_owned(),
                ),
                Finding::at("S1", 20, 1, "function is 50 lines".to_owned()),
            ],
            notes: Vec::new(),
            unparsed: None,
        }]
    }

    /// Each finding gets a line, each ID one legend line with its fix, and suggestions
    /// appear only when asked for, with the rule they protect.
    #[test]
    fn findings_render_with_one_legend_line_per_id() {
        let registry = registry::load().expect("the shipped registry is valid");
        let rules = render(&registry, &files(), Show::Rules, None);
        assert_eq!(rules.rules, 2);
        assert_eq!(rules.suggestions, 0);
        assert!(
            rules
                .text
                .contains("src/a.zig:3:101: R11 line is 104 columns")
        );
        assert_eq!(rules.text.matches("  R11 Lines are").count(), 1);
        assert!(!rules.text.contains("S1"));

        let all = render(&registry, &files(), Show::Both, None);
        assert_eq!(all.suggestions, 1);
        assert!(
            all.text
                .contains("src/a.zig:20:1: S1 (R4) function is 50 lines")
        );
    }

    #[test]
    fn a_cap_limits_lines_and_counts_the_rest() {
        let registry = registry::load().expect("the shipped registry is valid");
        let capped = render(&registry, &files(), Show::Rules, Some(1));
        assert_eq!(capped.rules, 2);
        assert!(capped.text.contains("... and 1 more"));
        assert!(!capped.text.contains(":9:"));
    }

    /// A file's notes, and why it wasn't parsed, come with the rules and not the suggestions.
    #[test]
    fn notes_come_with_the_rules() {
        let registry = registry::load().expect("the shipped registry is valid");
        let mut noted = files();
        noted[0].notes.push("over the baseline".to_owned());
        noted[0].unparsed = Some("line 2: no".to_owned());
        let rules = render(&registry, &noted, Show::Rules, Some(2)).text;
        assert!(rules.contains("src/a.zig: over the baseline\n"), "{rules}");
        assert!(rules.contains("weren't checked: line 2: no\n"), "{rules}");
        assert!(!rules.contains("more\n"), "{rules}");
        let advice = render(&registry, &noted, Show::Suggestions, None).text;
        assert!(!advice.contains("baseline"), "{advice}");
    }

    /// A hint written for Zig has another for Rust, chosen by the file.
    #[test]
    fn hints_are_in_the_files_language() {
        let registry = registry::load().expect("the shipped registry is valid");
        let hint = |path: &str| {
            let mut found = files();
            found[0].path = path.to_owned();
            found[0].findings = vec![Finding::at("S28", 1, 1, "reads".to_owned())];
            render(&registry, &found, Show::Both, None).text
        };
        assert!(hint("a.zig").contains("std.Io"));
        assert!(!hint("a.rs").contains("std.Io"));
    }
}
