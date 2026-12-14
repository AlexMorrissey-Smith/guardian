//! What `guardian report` adds to the findings themselves: the files where findings and
//! change meet (hotspots), the exception comments and what they still waive, how far the
//! baseline has come down, and the function each surviving mutant is in.

use crate::finding::Finding;
use crate::languages;
use crate::lint;
use crate::registry::{Kind, Language, Registry, Tier, id_kind};
use crate::report::FileFindings;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// The window of history a hotspot's churn is counted over.
pub const CHURN_SINCE: &str = "90.days.ago";
/// A file changed fewer times than this in the window isn't hot, whatever it holds.
const HOT_COMMITS_MIN: usize = 2;
/// A reason shorter than this many words doesn't say why.
const REASON_WORDS_MIN: usize = 4;
/// Reasons that name no cause.
const EMPTY_REASONS: [&str; 10] = [
    "needed",
    "intentional",
    "ok",
    "fine",
    "legacy",
    "todo",
    "temporary",
    "hack",
    "required",
    "necessary",
];
/// Lines that hand an exception to a tool's own ignore comment, which guardian's lint can't
/// judge stale: `swift-format-ignore`, `noqa`, `eslint-disable`.
const TOOL_IGNORES: [&str; 4] = ["ignore", "noqa", "eslint-disable", "allow("];

/// An `<ID> exception: <reason>` comment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Exception {
    pub path: String,
    pub line: usize,
    pub id: &'static str,
    pub reason: String,
    /// It waives a finding the per-file rules make today.
    pub used: bool,
    /// Unused, it is stale: the per-file rules check its ID in this language, it feeds no
    /// tool's own ignore comment, and it isn't in the comments before the first line of
    /// code, where it would be a policy for the whole file.
    pub can_go_stale: bool,
}

impl Exception {
    /// Too short, or a word that names no cause.
    pub fn is_weak(&self) -> bool {
        let words = self.reason.split_whitespace().count();
        let bare = self
            .reason
            .trim_end_matches(['.', '*', '/'])
            .trim()
            .to_lowercase();
        words < REASON_WORDS_MIN || EMPTY_REASONS.contains(&bare.as_str())
    }

    /// It waives nothing the per-file rules find, and they are what would find it.
    pub fn is_stale(&self) -> bool {
        !self.used && self.can_go_stale
    }
}

/// One file linted for the report: its findings, and its exception comments.
#[derive(Debug)]
pub struct Audited {
    pub file: FileFindings,
    pub exceptions: Vec<Exception>,
}

/// Lints a file as `lint` does, and reads its exception comments, marking each one that
/// waived a finding.
pub fn audit_file(registry: &Registry, root: &Path, path: &str) -> Audited {
    let mut file = FileFindings {
        path: path.to_owned(),
        findings: Vec::new(),
        notes: Vec::new(),
    };
    let Some(language) = languages::detect(path) else {
        return Audited {
            file,
            exceptions: Vec::new(),
        };
    };
    let text = match lint::read(&root.join(path)) {
        Ok(text) => text,
        Err(error) => {
            file.notes.push(error);
            return Audited {
                file,
                exceptions: Vec::new(),
            };
        }
    };
    let linted = languages::lint_waived(registry, language, path, &text);
    let mut exceptions = exception_comments(registry, language, path, &text, &linted.comments);
    file.findings = linted.findings;
    for exception in &mut exceptions {
        exception.used = linted
            .waived
            .iter()
            .any(|(finding, comment)| finding.id == exception.id && *comment == exception.line);
    }
    Audited { file, exceptions }
}

/// The `<ID> exception: <reason>` comments in a file, none marked used yet. Only real
/// comments count: a marker in a string is text.
fn exception_comments(
    registry: &Registry,
    language: Language,
    path: &str,
    text: &str,
    comments: &[languages::Comment<'_>],
) -> Vec<Exception> {
    const MARKER: &str = " exception:";
    const COMMENTS: [&str; 4] = ["//", "#", "/*", "*"];
    let first_code = text.lines().position(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !COMMENTS.iter().any(|comment| trimmed.starts_with(comment))
    });
    let mut found = Vec::new();
    for comment in comments {
        let (index, line) = (comment.line - 1, comment.text);
        for (at, _) in line.match_indices(MARKER) {
            let before = &line[..at];
            let start = before
                .rfind(|character: char| !character.is_ascii_alphanumeric())
                .map_or(0, |found_at| found_at + 1);
            // Docs that quote a marker in backticks show it; they don't use it.
            let in_code_span = before.matches('`').count() % 2 == 1;
            let Some(id) = crate::registry::interned(&before[start..]) else {
                continue;
            };
            if in_code_span {
                continue;
            }
            if id_kind(id).is_none() {
                continue;
            }
            let reason = line[at + MARKER.len()..]
                .trim()
                .trim_end_matches("*/")
                .trim()
                .to_owned();
            let lint_checks = registry
                .find(id)
                .and_then(|entry| entry.checked_by(language))
                .is_some_and(|how| how.contains("`lint`"));
            let tool_ignore = TOOL_IGNORES.iter().any(|ignore| line.contains(ignore));
            found.push(Exception {
                path: path.to_owned(),
                line: index + 1,
                id,
                reason,
                used: false,
                can_go_stale: lint_checks
                    && !tool_ignore
                    && first_code.is_some_and(|first| index >= first),
            });
        }
    }
    found
}

/// How far the baseline has come down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct BaselineProgress {
    /// The violations it records.
    pub recorded: usize,
    /// Recorded violations that are gone: `guardian baseline` would lower the counts.
    pub fixed: usize,
}

/// The baseline's counts against today's rule findings.
pub fn baseline_progress(
    baseline: &crate::baseline::Baseline,
    files: &[FileFindings],
) -> BaselineProgress {
    let mut today: HashMap<(&str, &str), usize> = HashMap::new();
    for file in files {
        for finding in &file.findings {
            if id_kind(finding.id) == Some(Kind::Rule) {
                *today.entry((finding.id, file.path.as_str())).or_default() += 1;
            }
        }
    }
    let mut progress = BaselineProgress::default();
    for ((id, path), &count) in baseline {
        let now = today
            .get(&(id.as_str(), path.as_str()))
            .copied()
            .unwrap_or(0);
        progress.recorded += count;
        progress.fixed += count.saturating_sub(now);
    }
    progress
}

/// A file where findings and recent change meet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Hotspot {
    pub path: String,
    /// Findings weighted by tier: breaks 3, structure 2, style 1.
    pub weight: usize,
    pub findings: usize,
    pub commits: usize,
}

/// Commits in the last `CHURN_SINCE` that touched each file. Empty outside git.
pub fn churn(root: &Path) -> BTreeMap<String, usize> {
    let since = format!("--since={CHURN_SINCE}");
    let listed = crate::git::run(root, &["log", &since, "--format=", "--name-only"]);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for path in listed.unwrap_or_default().lines() {
        if !path.trim().is_empty() {
            *counts.entry(path.to_owned()).or_default() += 1;
        }
    }
    counts
}

/// Files ranked by weighted findings times commits, most first; a file with fewer than
/// `HOT_COMMITS_MIN` recent commits isn't a hotspot, however many findings it has.
pub fn hotspots(
    findings: &[(String, Tier)],
    churn: &BTreeMap<String, usize>,
    count: usize,
) -> Vec<Hotspot> {
    let mut by_file: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (path, tier) in findings {
        let weight = match tier {
            Tier::Breaks => 3,
            Tier::Structure => 2,
            Tier::Style => 1,
        };
        let entry = by_file.entry(path.as_str()).or_default();
        entry.0 += weight;
        entry.1 += 1;
    }
    let mut ranked: Vec<Hotspot> = by_file
        .into_iter()
        .filter_map(|(path, (weight, found))| {
            let commits = churn
                .get(path)
                .copied()
                .filter(|&commits| commits >= HOT_COMMITS_MIN)?;
            Some(Hotspot {
                path: path.to_owned(),
                weight,
                findings: found,
                commits,
            })
        })
        .collect();
    ranked.sort_by(|a, b| {
        (b.weight * b.commits)
            .cmp(&(a.weight * a.commits))
            .then_with(|| a.path.cmp(&b.path))
    });
    ranked.truncate(count);
    ranked
}

/// The function each place is in, by the mutants of its file: `(path, line, column)` to the
/// name on the function's first line. Places in no function are left out.
pub fn functions_at(
    root: &Path,
    places: &[(String, usize, usize)],
) -> HashMap<(String, usize, usize), String> {
    let mut by_path: BTreeMap<&str, Vec<(usize, usize)>> = BTreeMap::new();
    for (path, line, column) in places {
        by_path.entry(path).or_default().push((*line, *column));
    }
    let mut named = HashMap::new();
    for (path, wanted) in by_path {
        let (Some(language), Ok(text)) = (languages::detect(path), lint::read(&root.join(path)))
        else {
            continue;
        };
        let mutants = languages::mutants(language, path, &text);
        let lines: Vec<&str> = text.lines().collect();
        for (line, column) in wanted {
            let at = mutants
                .iter()
                .find(|mutant| mutant.line == line && mutant.column == column)
                .or_else(|| mutants.iter().find(|mutant| mutant.line == line));
            let Some((first, _)) = at.and_then(|mutant| mutant.function) else {
                continue;
            };
            let Some(declaration) = first.checked_sub(1).and_then(|index| lines.get(index)) else {
                continue;
            };
            if let Some(name) = function_name(declaration) {
                named.insert((path.to_owned(), line, column), name);
            }
        }
    }
    named
}

/// The name a function's first line declares: after `fn`, `func`, `def` or `function`, or
/// Swift's `init`.
fn function_name(line: &str) -> Option<String> {
    const KEYWORDS: [&str; 4] = ["fn ", "func ", "def ", "function "];
    for keyword in KEYWORDS {
        let Some((before, after)) = line.split_once(keyword) else {
            continue;
        };
        if before.ends_with(|character: char| character.is_alphanumeric() || character == '_') {
            continue;
        }
        let name: String = after
            .trim_start()
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        if !name.is_empty() {
            return Some(name);
        }
    }
    line.split_whitespace()
        .any(|word| word.starts_with("init(") || word == "init")
        .then(|| "init".to_owned())
}

/// The rule findings of a file, for checks that only count rules.
pub fn rules_of(findings: &[Finding]) -> impl Iterator<Item = &Finding> {
    findings
        .iter()
        .filter(|finding| id_kind(finding.id) == Some(Kind::Rule))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exception(reason: &str, used: bool, lint_checks: bool) -> Exception {
        Exception {
            path: "a.rs".to_owned(),
            line: 1,
            id: "R4",
            reason: reason.to_owned(),
            used,
            can_go_stale: lint_checks,
        }
    }

    #[test]
    fn exceptions_are_weak_or_stale() {
        assert!(exception("needed", true, true).is_weak());
        assert!(exception("Legacy.", true, true).is_weak());
        assert!(!exception("one table of every opcode, read top to bottom", true, true).is_weak());
        assert!(exception("one table of every opcode", false, true).is_stale());
        assert!(!exception("one table of every opcode", false, false).is_stale());
        assert!(!exception("one table of every opcode", true, true).is_stale());
    }

    #[test]
    fn exception_comments_are_found_and_matched() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let text = "\
//! R3 exception: a developer tool, which allocates freely
// R6 exception: the counter is the program's one clock, read everywhere
var counter: u32 = 0;
// R6 exception: nothing here
const fixed: u32 = 1;
const text = \"not an R99 exception: at all\";
";
        let dir = crate::testing::TempDir::new("audit-exceptions");
        dir.write("a.zig", text);
        let audited = audit_file(&registry, dir.path(), "a.zig");
        let summary: Vec<(usize, &str, bool, bool)> = audited
            .exceptions
            .iter()
            .map(|found| (found.line, found.id, found.used, found.is_stale()))
            .collect();
        assert_eq!(
            summary,
            [
                (1, "R3", false, false),
                (2, "R6", true, false),
                (4, "R6", false, true)
            ],
            "a file-wide exception is policy, never stale"
        );
        assert!(audited.exceptions[2].is_weak());
        assert!(
            audited
                .file
                .findings
                .iter()
                .all(|finding| finding.id != "R6")
        );
    }

    #[test]
    fn baseline_progress_counts_what_is_gone() {
        let mut baseline = crate::baseline::Baseline::new();
        baseline.insert(("R4".to_owned(), "a.zig".to_owned()), 3);
        baseline.insert(("R6".to_owned(), "b.zig".to_owned()), 2);
        let files = vec![FileFindings {
            path: "a.zig".to_owned(),
            findings: vec![Finding::at("R4", 1, 1, String::new())],
            notes: Vec::new(),
        }];
        assert_eq!(
            baseline_progress(&baseline, &files),
            BaselineProgress {
                recorded: 5,
                fixed: 4
            }
        );
    }

    #[test]
    fn hotspots_weigh_findings_by_churn() {
        let findings = vec![
            ("a.rs".to_owned(), Tier::Style),
            ("a.rs".to_owned(), Tier::Style),
            ("b.rs".to_owned(), Tier::Breaks),
            ("c.rs".to_owned(), Tier::Breaks),
        ];
        let churn = BTreeMap::from([
            ("a.rs".to_owned(), 10),
            ("b.rs".to_owned(), 2),
            ("c.rs".to_owned(), 1),
        ]);
        let ranked: Vec<(String, usize)> = hotspots(&findings, &churn, 5)
            .into_iter()
            .map(|hotspot| (hotspot.path, hotspot.weight * hotspot.commits))
            .collect();
        assert_eq!(ranked, [("a.rs".to_owned(), 20), ("b.rs".to_owned(), 6)]);
    }

    #[test]
    fn function_names_come_from_the_first_line() {
        assert_eq!(
            function_name("    pub fn push(self: *Self) void {").as_deref(),
            Some("push")
        );
        assert_eq!(
            function_name("\tpublic func loadout(for target: Double) -> Loadout {").as_deref(),
            Some("loadout")
        );
        assert_eq!(
            function_name("    def parse(self, text):").as_deref(),
            Some("parse")
        );
        assert_eq!(
            function_name("export function main(): number {").as_deref(),
            Some("main")
        );
        assert_eq!(
            function_name("\tpublic init(barWeight: Double) {").as_deref(),
            Some("init")
        );
        assert_eq!(function_name("let refn x = 1"), None);
    }
}
