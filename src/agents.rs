//! Generates a language's AGENTS.md: `rules/core.md` merged with the language's own file,
//! with `{{placeholders}}` filled from the registry and the reference tables generated.
//!
//! Both files are split into sections at their `##` and `###` headings. The output follows
//! `core.md`: each section's core text, then the language's section with the same key. A
//! language section starting with `<!-- first -->` goes before the core text instead, and one
//! starting with `<!-- replace -->` takes the core text's place, for a rule whose meaning
//! changes in that language. A
//! language section with no counterpart in `core.md` travels with the one above it. A rule
//! section's heading is written from the registry, so a rule's title lives in one place.
//!
//! R3 exception: a generator; it allocates its output and exits.

use crate::registry::{self, Kind, Language, Registry};
use std::fmt;

const CORE: &str = include_str!("../rules/core.md");
const ZIG: &str = include_str!("../rules/zig.md");
const RUST: &str = include_str!("../rules/rust.md");
const PYTHON: &str = include_str!("../rules/python.md");
const TYPESCRIPT: &str = include_str!("../rules/typescript.md");
const SWIFT: &str = include_str!("../rules/swift.md");
const FIRST_MARKER: &str = "<!-- first -->";
const REPLACE_MARKER: &str = "<!-- replace -->";
/// More placeholders than this in one file means a runaway substitution.
const PLACEHOLDERS_MAX: usize = 1_000;

#[derive(Debug, PartialEq, Eq)]
pub enum AgentsError {
    UnknownPlaceholder(String),
    UnclosedPlaceholder,
    TooManyPlaceholders,
    UnmatchedSection(String),
    DuplicateSection(String),
    LanguagePreamble,
    UnknownId(String),
    RuleNotForLanguage(String),
    RuleMissing(String),
}

impl fmt::Display for AgentsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentsError::UnknownPlaceholder(key) => write!(formatter, "unknown {{{{{key}}}}}"),
            AgentsError::UnclosedPlaceholder => write!(formatter, "a `{{{{` is never closed"),
            AgentsError::TooManyPlaceholders => write!(formatter, "too many placeholders"),
            AgentsError::UnmatchedSection(key) => {
                write!(
                    formatter,
                    "the language file's first section, `{key}`, isn't in core.md"
                )
            }
            AgentsError::DuplicateSection(key) => {
                write!(formatter, "core.md has two sections called `{key}`")
            }
            AgentsError::LanguagePreamble => {
                write!(
                    formatter,
                    "the language file has text before its first heading"
                )
            }
            AgentsError::UnknownId(id) => write!(formatter, "section {id} isn't in the registry"),
            AgentsError::RuleNotForLanguage(id) => {
                write!(
                    formatter,
                    "section {id} is for a rule this language doesn't have"
                )
            }
            AgentsError::RuleMissing(id) => write!(formatter, "rule {id} has no section"),
        }
    }
}

/// The text a language adds to `core.md`.
fn language_text(language: Language) -> &'static str {
    match language {
        Language::Zig => ZIG,
        Language::Rust => RUST,
        Language::Python => PYTHON,
        Language::TypeScript => TYPESCRIPT,
        Language::Swift => SWIFT,
    }
}

pub fn render(registry: &Registry, language: Language) -> Result<String, AgentsError> {
    let core = substitute(registry, CORE, language)?;
    let own = substitute(registry, language_text(language), language)?;
    let core_document = split(&core);
    let own_document = split(&own);
    if !own_document.preamble.trim().is_empty() {
        return Err(AgentsError::LanguagePreamble);
    }
    check_unique(&core_document.sections)?;
    check_rules_covered(registry, &core_document.sections, language)?;
    let targets = assign_targets(&core_document.sections, &own_document.sections)?;
    assert_eq!(targets.len(), own_document.sections.len());

    let mut output = String::with_capacity(core.len() + own.len());
    output.push_str(core_document.preamble.trim());
    for (index, section) in core_document.sections.iter().enumerate() {
        // A rule some languages lack, such as SwiftUI's R26, is left out of the others,
        // and a language can't add text to a rule it lacks.
        let lacked = registry
            .find(section.key)
            .is_some_and(|entry| entry.checked_by(language).is_none());
        if lacked {
            if targets.iter().any(|target| target.core_index == index) {
                return Err(AgentsError::RuleNotForLanguage(section.key.to_owned()));
            }
            continue;
        }
        output.push_str("\n\n");
        write_heading(&mut output, registry, language, section)?;
        write_bodies(
            &mut output,
            section,
            index,
            &own_document.sections,
            &targets,
        );
    }
    output.push('\n');
    assert!(
        !prose_of(&output).contains("\n\n\n"),
        "parts are joined by exactly one blank line"
    );
    Ok(output)
}

/// The document without its fenced code blocks, where formatters may want two blank lines
/// (Python between a class and a function).
fn prose_of(document: &str) -> String {
    let mut prose = String::with_capacity(document.len());
    let mut in_code = false;
    for line in document.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            prose.push_str("```\n");
            continue;
        }
        if !in_code {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    prose
}

/// Replaces each `{{key}}` with its value from the registry.
fn substitute(
    registry: &Registry,
    source: &str,
    language: Language,
) -> Result<String, AgentsError> {
    let mut output = String::with_capacity(source.len());
    let mut rest = source;
    for _ in 0..PLACEHOLDERS_MAX {
        let Some(open) = rest.find("{{") else {
            output.push_str(rest);
            return Ok(output);
        };
        let close = rest[open..]
            .find("}}")
            .ok_or(AgentsError::UnclosedPlaceholder)?
            + open;
        output.push_str(&rest[..open]);
        output.push_str(&value(registry, &rest[open + 2..close], language)?);
        rest = &rest[close + 2..];
    }
    Err(AgentsError::TooManyPlaceholders)
}

fn value(registry: &Registry, key: &str, language: Language) -> Result<String, AgentsError> {
    let info = registry.language(language);
    let commands = &info.commands;
    let limits = &registry.limits;
    let text = match key {
        "name" => info.name.clone(),
        "comment" => info.comment.clone(),
        "file_comment" => info.file_comment.clone(),
        "check" => commands.check.clone(),
        "changed" => commands.changed.clone(),
        "advice" => commands.advice.clone(),
        "baseline" => commands.baseline.clone(),
        "unit" => commands.unit.clone(),
        "setup_prefixes" => code_list(&info.setup_prefixes),
        "function_lines_max" => limits.function_lines_max.to_string(),
        "function_lines_trivial" => limits.function_lines_trivial.to_string(),
        "line_columns_max" => limits.line_columns_max.to_string(),
        "assertions_per_function_min" => limits.assertions_per_function_min.to_string(),
        "proof_words_min" => limits.proof_words_min.to_string(),
        "stack_array_bytes_max" => limits.stack_array_bytes_max.to_string(),
        "rules_table" => table(registry, Kind::Rule, language),
        "suggestions_table" => table(registry, Kind::Suggestion, language),
        _ => return Err(AgentsError::UnknownPlaceholder(key.to_owned())),
    };
    Ok(text)
}

/// `init`, `deinit` or `test`, with each word as code.
fn code_list(words: &[String]) -> String {
    let quoted: Vec<String> = words.iter().map(|word| format!("`{word}`")).collect();
    match quoted.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
    }
}

/// The quick-reference table of rules, or of suggestions, that apply to the language.
fn table(registry: &Registry, kind: Kind, language: Language) -> String {
    let header: &[&str] = match kind {
        Kind::Rule => &["ID", "Rule", "Checked by"],
        Kind::Suggestion => &["ID", "Protects", "Fires on", "Found by"],
    };
    let mut rows: Vec<Vec<String>> = vec![header.iter().map(|&cell| cell.to_owned()).collect()];
    for entry in registry.entries.iter().filter(|entry| entry.kind == kind) {
        let Some(checked_by) = entry.checked_by(language) else {
            continue;
        };
        let mut row = vec![entry.id.clone()];
        if kind == Kind::Suggestion {
            row.push(entry.protects.join(", "));
        }
        row.push(entry.title.clone());
        row.push(checked_by.to_owned());
        rows.push(row.iter().map(|cell| cell.replace('|', "\\|")).collect());
    }
    padded_table(&rows)
}

/// A Markdown table with its columns lined up. The first row is the header.
fn padded_table(rows: &[Vec<String>]) -> String {
    let columns = rows[0].len();
    assert!(rows.iter().all(|row| row.len() == columns));
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |cells: &[String]| {
        let padded: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(cell, &width)| format!("{cell}{}", " ".repeat(width - cell.chars().count())))
            .collect();
        format!("| {} |", padded.join(" | "))
    };
    let rule: Vec<String> = widths.iter().map(|&width| "-".repeat(width)).collect();
    let mut lines = vec![line(&rows[0]), line(&rule)];
    lines.extend(rows[1..].iter().map(|row| line(row)));
    lines.join("\n")
}

#[derive(Debug)]
struct Section<'a> {
    /// The heading line, without its newline.
    heading: &'a str,
    /// What matches a core section to a language section: `R1`, `Workflow`.
    key: &'a str,
    /// Everything up to the next heading.
    body: &'a str,
}

#[derive(Debug)]
struct Document<'a> {
    preamble: &'a str,
    sections: Vec<Section<'a>>,
}

/// Splits Markdown at its `##` and `###` headings, ignoring any inside code fences.
fn split(source: &str) -> Document<'_> {
    let mut headings: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0;
    let mut in_fence = false;
    for line in source.split_inclusive('\n') {
        let text = line.trim_end_matches('\n');
        if text.starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence && (text.starts_with("## ") || text.starts_with("### ")) {
            headings.push((offset, offset + text.len()));
        }
        offset += line.len();
    }
    assert_eq!(offset, source.len());
    let ends = headings
        .iter()
        .skip(1)
        .map(|&(start, _)| start)
        .chain([source.len()]);
    let sections = headings
        .iter()
        .zip(ends)
        .map(|(&(start, end), body_end)| Section {
            heading: &source[start..end],
            key: section_key(&source[start..end]),
            body: &source[end..body_end],
        })
        .collect();
    let preamble_end = headings.first().map_or(source.len(), |&(start, _)| start);
    Document {
        preamble: &source[..preamble_end],
        sections,
    }
}

/// `### R1: No recursion` gives `R1`; `## 2. Workflow` gives `Workflow`.
fn section_key(heading: &str) -> &str {
    let title = heading.trim_start_matches('#').trim();
    let title = match title.split_once(". ") {
        Some((number, rest))
            if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) =>
        {
            rest
        }
        _ => title,
    };
    title.split_once(':').map_or(title, |(key, _)| key).trim()
}

fn check_unique(sections: &[Section<'_>]) -> Result<(), AgentsError> {
    for (index, section) in sections.iter().enumerate() {
        if sections[..index]
            .iter()
            .any(|earlier| earlier.key == section.key)
        {
            return Err(AgentsError::DuplicateSection(section.key.to_owned()));
        }
    }
    Ok(())
}

/// Every rule that applies to the language has a section in `core.md`.
fn check_rules_covered(
    registry: &Registry,
    sections: &[Section<'_>],
    language: Language,
) -> Result<(), AgentsError> {
    let rules = registry
        .entries
        .iter()
        .filter(|entry| entry.kind == Kind::Rule);
    for entry in rules.filter(|entry| entry.checked_by(language).is_some()) {
        if !sections.iter().any(|section| section.key == entry.id) {
            return Err(AgentsError::RuleMissing(entry.id.clone()));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct Target {
    /// The core section the language section is merged into.
    core_index: usize,
    /// True when the language section has no counterpart and travels, heading and all,
    /// with the one above it.
    attached: bool,
}

fn assign_targets(core: &[Section<'_>], own: &[Section<'_>]) -> Result<Vec<Target>, AgentsError> {
    let mut targets: Vec<Target> = Vec::with_capacity(own.len());
    for section in own {
        let matched = core
            .iter()
            .position(|candidate| candidate.key == section.key);
        let target = match (matched, targets.last()) {
            (Some(core_index), _) => Target {
                core_index,
                attached: false,
            },
            (None, Some(previous)) => Target {
                core_index: previous.core_index,
                attached: true,
            },
            (None, None) => return Err(AgentsError::UnmatchedSection(section.key.to_owned())),
        };
        targets.push(target);
    }
    Ok(targets)
}

/// Writes a rule's heading from the registry, and any other heading as written.
fn write_heading(
    output: &mut String,
    registry: &Registry,
    language: Language,
    section: &Section<'_>,
) -> Result<(), AgentsError> {
    if registry::id_kind(section.key).is_none() {
        output.push_str(section.heading.trim_end());
        return Ok(());
    }
    let id = section.key;
    let entry = registry
        .find(id)
        .ok_or_else(|| AgentsError::UnknownId(id.to_owned()))?;
    if entry.checked_by(language).is_none() {
        return Err(AgentsError::RuleNotForLanguage(id.to_owned()));
    }
    let level =
        &section.heading[..section.heading.len() - section.heading.trim_start_matches('#').len()];
    output.push_str(level);
    output.push(' ');
    output.push_str(id);
    output.push_str(": ");
    output.push_str(&entry.title);
    Ok(())
}

/// The core text of one section, with the language's text for it before and after.
fn write_bodies(
    output: &mut String,
    section: &Section<'_>,
    index: usize,
    own: &[Section<'_>],
    targets: &[Target],
) {
    let mine: Vec<(&Section<'_>, Target)> = own
        .iter()
        .zip(targets.iter().copied())
        .filter(|(_, target)| target.core_index == index)
        .collect();
    let marked =
        |candidate: &Section<'_>, marker: &str| candidate.body.trim_start().starts_with(marker);
    let first = |candidate: &Section<'_>| marked(candidate, FIRST_MARKER);
    let replaces = |candidate: &Section<'_>| marked(candidate, REPLACE_MARKER);
    for (own_section, _) in mine.iter().filter(|(s, t)| !t.attached && first(s)) {
        let body = own_section.body.trim_start();
        push_part(output, &body[FIRST_MARKER.len()..]);
    }
    let replacement = mine.iter().find(|(s, t)| !t.attached && replaces(s));
    match replacement {
        Some((own_section, _)) => {
            let body = own_section.body.trim_start();
            push_part(output, &body[REPLACE_MARKER.len()..]);
        }
        None => push_part(output, section.body),
    }
    let after = |candidate: &Section<'_>| !first(candidate) && !replaces(candidate);
    for (own_section, _) in mine.iter().filter(|(s, t)| !t.attached && after(s)) {
        push_part(output, own_section.body);
    }
    for (own_section, _) in mine.iter().filter(|(_, t)| t.attached) {
        push_part(output, own_section.heading);
        push_part(output, own_section.body);
    }
}

/// Appends a part after one blank line, unless it is empty.
fn push_part(output: &mut String, text: &str) {
    let text = text.trim_start_matches('\n').trim_end();
    if !text.is_empty() {
        output.push_str("\n\n");
        output.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zig() -> String {
        let registry = registry::load().expect("the shipped registry is valid");
        render(&registry, Language::Zig).expect("the Zig AGENTS.md renders")
    }

    #[test]
    fn section_key_strips_numbers_and_titles() {
        assert_eq!(section_key("### R1: No recursion"), "R1");
        assert_eq!(section_key("### R1"), "R1");
        assert_eq!(section_key("## 2. Workflow"), "Workflow");
        assert_eq!(section_key("## 10. Before you finish"), "Before you finish");
        assert_eq!(
            section_key("### Before you say you're done"),
            "Before you say you're done"
        );
    }

    /// A `##` line inside a code fence is code, not a heading.
    #[test]
    fn split_ignores_headings_in_code() {
        let document = split("intro\n## One\ntext\n```\n## not a heading\n```\n### Two\nend\n");
        let keys: Vec<&str> = document
            .sections
            .iter()
            .map(|section| section.key)
            .collect();
        assert_eq!(keys, ["One", "Two"]);
        assert_eq!(document.preamble, "intro\n");
        assert!(document.sections[0].body.contains("## not a heading"));
    }

    #[test]
    fn code_list_joins_with_or() {
        let words = |list: &[&str]| list.iter().map(|&word| word.to_owned()).collect::<Vec<_>>();
        assert_eq!(code_list(&words(&["a"])), "`a`");
        assert_eq!(code_list(&words(&["a", "b", "c"])), "`a`, `b` or `c`");
    }

    #[test]
    fn substitute_rejects_unknown_and_unclosed_placeholders() {
        let registry = registry::load().expect("the shipped registry is valid");
        let unknown = substitute(&registry, "a {{nope}} b", Language::Zig);
        assert_eq!(
            unknown,
            Err(AgentsError::UnknownPlaceholder("nope".to_owned()))
        );
        let unclosed = substitute(&registry, "a {{name b", Language::Zig);
        assert_eq!(unclosed, Err(AgentsError::UnclosedPlaceholder));
        let filled = substitute(&registry, "{{name}}: {{function_lines_max}}", Language::Zig);
        assert_eq!(filled, Ok("Zig: 60".to_owned()));
    }

    /// The Zig file merges into the core: titles come from the registry, `first` sections
    /// lead, rules that only C has are left out, and no placeholder survives.
    #[test]
    fn zig_renders_merged() {
        let text = zig();
        assert!(text.contains("### R1: No recursion; simple control flow"));
        assert!(text.contains("| R25 "));
        assert!(!text.contains("R21"));
        assert!(!text.contains("R23"));
        assert!(!text.contains("{{"));
        assert!(!text.contains(FIRST_MARKER));
        let toolchain = text
            .find("Run `zig version`")
            .expect("the Zig toolchain step is there");
        let read = text
            .find("Read the code around")
            .expect("the core step is there");
        assert!(toolchain < read);
        let core_r1 = text
            .find("No recursion, direct or indirect")
            .expect("core R1 text");
        let zig_r1 = text.find("@call(.always_tail").expect("Zig R1 text");
        assert!(core_r1 < zig_r1);
    }

    /// The Rust file merges the same way: its own sections land under the core ones, the
    /// Clippy exception form joins the comment form, and rules only C has are left out.
    #[test]
    fn rust_renders_merged() {
        let registry = registry::load().expect("the shipped registry is valid");
        let text = render(&registry, Language::Rust).expect("the Rust AGENTS.md renders");
        assert!(text.starts_with("# AGENTS.md: Rust engineering rules (guardian)"));
        assert!(text.contains("### R9: One level of pointers"));
        assert!(text.contains("#[expect(clippy::cast_possible_truncation"));
        assert!(!text.contains("R21"));
        assert!(!text.contains("| S11"));
        assert!(text.contains("| S23"));
        assert!(!text.contains("{{"));
        let toolchain = text
            .find("Run `rustc --version`")
            .expect("the Rust toolchain step");
        let read = text.find("Read the code around").expect("the core step");
        assert!(toolchain < read);
    }

    /// `docs/AGENTS.rust.md` is current. If this fails, regenerate it with
    /// `cargo run -- agents rust > docs/AGENTS.rust.md`.
    /// Python's file replaces the core text of rules whose meaning changes, keeps the rest,
    /// and writes exceptions with `#`.
    #[test]
    fn python_renders_with_replacements() {
        let registry = registry::load().expect("the shipped registry is valid");
        let text = render(&registry, Language::Python).expect("the Python AGENTS.md renders");
        assert!(text.starts_with("# AGENTS.md: Python engineering rules (guardian)"));
        assert!(!text.contains(REPLACE_MARKER));
        assert!(!text.contains(FIRST_MARKER));
        let r3 = &text[text.find("### R3:").expect("R3")..text.find("### R4:").expect("R4")];
        assert!(r3.contains("bounded memory"), "{r3}");
        let r3_body = r3.split_once('\n').expect("a heading line").1;
        assert!(
            !r3_body.contains("on the stack"),
            "the core R3 text is replaced: {r3}"
        );
        let r1 = &text[text.find("### R1:").expect("R1")..text.find("### R2:").expect("R2")];
        assert!(r1.contains("**Why:**"), "the core R1 text stays: {r1}");
        assert!(text.contains("`# <ID> exception: <reason>`"));
        assert!(
            !text.contains("`// ") && !text.contains("`//!"),
            "no C-style comments in Python's rules"
        );
    }

    /// Swift's file replaces the core text of rules whose meaning changes, adds `SwiftUI`'s
    /// layers, and is the only one with R26: a rule a language lacks is left out of its file.
    #[test]
    fn swift_renders_with_its_own_rules() {
        let registry = registry::load().expect("the shipped registry is valid");
        let text = render(&registry, Language::Swift).expect("the Swift AGENTS.md renders");
        assert!(text.starts_with("# AGENTS.md: Swift engineering rules (guardian)"));
        assert!(!text.contains(REPLACE_MARKER));
        assert!(!text.contains(FIRST_MARKER));
        let r3 = &text[text.find("### R3:").expect("R3")..text.find("### R4:").expect("R4")];
        assert!(r3.contains("holds in core code"), "{r3}");
        assert!(
            !r3.contains("**Why:**"),
            "the core R3 text is replaced: {r3}"
        );
        assert!(text.contains("### R26: Describing a view changes nothing"));
        assert!(text.contains("### R21: No undefined behavior"));
        assert!(text.contains("### SwiftUI"));
        assert!(!text.contains("```ts"));
        assert!(!text.contains("```rust"));
        for other in [
            Language::Zig,
            Language::Rust,
            Language::Python,
            Language::TypeScript,
        ] {
            let rendered = render(&registry, other).expect("renders");
            assert!(!rendered.contains("### R26"), "{other:?}");
            assert!(!rendered.contains("### R21"), "{other:?}");
        }
    }

    /// `docs/AGENTS.swift.md` is current. If this fails, regenerate it with
    /// `cargo run -- agents swift > docs/AGENTS.swift.md`.
    #[test]
    fn generated_swift_agents_is_current() {
        let registry = registry::load().expect("the shipped registry is valid");
        let committed = include_str!("../docs/AGENTS.swift.md");
        let current = render(&registry, Language::Swift).expect("the Swift AGENTS.md renders");
        assert!(
            committed == current,
            "docs/AGENTS.swift.md is stale: regenerate it"
        );
    }

    /// TypeScript's file replaces the core text of rules whose meaning changes, keeps the
    /// rest, and its examples are TypeScript.
    #[test]
    fn typescript_renders_with_replacements() {
        let registry = registry::load().expect("the shipped registry is valid");
        let text =
            render(&registry, Language::TypeScript).expect("the TypeScript AGENTS.md renders");
        assert!(text.starts_with("# AGENTS.md: TypeScript engineering rules (guardian)"));
        assert!(!text.contains(REPLACE_MARKER));
        assert!(!text.contains(FIRST_MARKER));
        let r9 = &text[text.find("### R9:").expect("R9")..text.find("### R10:").expect("R10")];
        assert!(r9.contains("dispatch the reader can follow"), "{r9}");
        assert!(
            !r9.contains("**Why:**"),
            "the core R9 text is replaced: {r9}"
        );
        let r1 = &text[text.find("### R1:").expect("R1")..text.find("### R2:").expect("R2")];
        assert!(r1.contains("**Why:**"), "the core R1 text stays: {r1}");
        assert!(text.contains("`// <ID> exception: <reason>`"));
        assert!(!text.contains("```python") && !text.contains("```rust"));
    }

    /// `docs/AGENTS.typescript.md` is current. If this fails, regenerate it with
    /// `cargo run -- agents typescript > docs/AGENTS.typescript.md`.
    #[test]
    fn generated_typescript_agents_is_current() {
        let registry = registry::load().expect("the shipped registry is valid");
        let committed = include_str!("../docs/AGENTS.typescript.md");
        let current =
            render(&registry, Language::TypeScript).expect("the TypeScript AGENTS.md renders");
        assert!(
            committed == current,
            "docs/AGENTS.typescript.md is stale: regenerate it"
        );
    }

    #[test]
    fn generated_python_agents_is_current() {
        let registry = registry::load().expect("the shipped registry is valid");
        let committed = include_str!("../docs/AGENTS.python.md");
        let current = render(&registry, Language::Python).expect("the Python AGENTS.md renders");
        assert!(
            committed == current,
            "docs/AGENTS.python.md is stale: regenerate it"
        );
    }

    #[test]
    fn generated_rust_agents_is_current() {
        let registry = registry::load().expect("the shipped registry is valid");
        let committed = include_str!("../docs/AGENTS.rust.md");
        let current = render(&registry, Language::Rust).expect("the Rust AGENTS.md renders");
        assert!(
            committed == current,
            "docs/AGENTS.rust.md is stale: regenerate it"
        );
    }

    /// `docs/AGENTS.zig.md` is what the generator produces now. If this fails, regenerate it
    /// with `cargo run -- agents zig > docs/AGENTS.zig.md`.
    #[test]
    fn generated_zig_agents_is_current() {
        let committed = include_str!("../docs/AGENTS.zig.md");
        assert!(
            committed == zig(),
            "docs/AGENTS.zig.md is stale: regenerate it"
        );
    }
}
