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
//! A line that ends with `<!-- detail -->`, and the code examples of a rule, are left out of
//! AGENTS.md, which is loaded in every session. `guardian explain <ID>` prints them.
//!
//! R3 exception: a generator; it allocates its output and exits.

use crate::project::Project;
use crate::registry::{self, Kind, Language, Registry};
use crate::report::append;
use std::fmt;
use std::process::ExitCode;

const CORE: &str = include_str!("../rules/core.md");
const ZIG: &str = include_str!("../rules/zig.md");
const RUST: &str = include_str!("../rules/rust.md");
const FIRST_MARKER: &str = "<!-- first -->";
const REPLACE_MARKER: &str = "<!-- replace -->";
const DETAIL_MARKER: &str = " <!-- detail -->";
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
    }
}

/// How much of the rules to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extent {
    /// What AGENTS.md has.
    Short,
    /// With the detail and the examples.
    Full,
}

/// The language's AGENTS.md.
pub fn render(registry: &Registry, language: Language) -> Result<String, AgentsError> {
    compose(registry, language, Extent::Short)
}

/// `guardian explain [<ID or section>]`: one rule in full, or all of them, for the languages of
/// the project it is run in.
pub fn explain_command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let wanted = match arguments {
        [] => None,
        [wanted] if !wanted.starts_with('-') => Some(wanted.as_str()),
        _ => return Err("usage: guardian explain [<ID or section>]".to_owned()),
    };
    let cwd = std::env::current_dir().map_err(|error| format!("working directory: {error}"))?;
    let languages = Project::containing(&cwd).languages()?;
    let mut output = String::new();
    for language in languages {
        output.push_str(&explain(registry, language, wanted)?);
    }
    if output.is_empty() {
        let wanted = wanted.unwrap_or("the rules");
        return Err(format!(
            "nothing here is called `{wanted}`: try `guardian explain R7`"
        ));
    }
    print!("{output}");
    Ok(ExitCode::SUCCESS)
}

/// What the full text says about `wanted`, in one language; nothing if it has no such section.
fn explain(
    registry: &Registry,
    language: Language,
    wanted: Option<&str>,
) -> Result<String, String> {
    let text = compose(registry, language, Extent::Full).map_err(|error| error.to_string())?;
    assert!(!text.contains(DETAIL_MARKER), "the marks are for this file");
    let Some(wanted) = wanted else {
        return Ok(text);
    };
    let name = &registry.language(language).name;
    let mut output = String::new();
    let id = wanted.to_uppercase();
    if let Some(entry) = registry.find(&id)
        && entry.kind == Kind::Suggestion
        && entry.checked_by(language).is_some()
    {
        let (title, hint) = (&entry.title, entry.hint_for(Some(language)));
        let rules = entry.protects.join(", ");
        append(
            &mut output,
            format_args!("### {id}: {title} ({name})\n\n{hint} It protects {rules}.\n\n"),
        );
    }
    let document = split(&text);
    let sections = document.sections.iter();
    for section in sections.filter(|section| section.key.eq_ignore_ascii_case(wanted)) {
        let (heading, body) = (section.heading, section.body.trim());
        append(
            &mut output,
            format_args!("{heading} ({name})\n\n{body}\n\n"),
        );
    }
    assert!(output.is_empty() || output.ends_with("\n\n"));
    Ok(output)
}

/// The source with its details, or without them and the rules' examples.
fn cut_to(source: &str, extent: Extent) -> String {
    if extent == Extent::Full {
        return source.replace(DETAIL_MARKER, "");
    }
    let mut output = String::with_capacity(source.len());
    let mut in_code = false;
    let mut in_rule = false;
    for line in source.lines() {
        let is_fence = line.starts_with("```");
        let is_example = in_code || is_fence;
        in_code ^= is_fence;
        if !is_example && (line.starts_with("## ") || line.starts_with("### ")) {
            in_rule = registry::id_kind(section_key(line)).is_some();
        }
        let is_left_out = line.ends_with(DETAIL_MARKER) || is_example && in_rule;
        // What stood around a part that is left out has one blank line between it, not two.
        let is_extra = !is_example && line.is_empty() && output.ends_with("\n\n");
        if !is_left_out && !is_extra {
            output.push_str(line);
            output.push('\n');
        }
    }
    assert!(!in_code, "each example in the rules is closed");
    assert!(output.len() <= source.len() + 1);
    output
}

fn compose(registry: &Registry, language: Language, extent: Extent) -> Result<String, AgentsError> {
    let core = substitute(registry, &cut_to(CORE, extent), language)?;
    let own = cut_to(language_text(language), extent);
    let own = substitute(registry, &own, language)?;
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
        // A rule the language lacks, such as R21 in Zig, is left out, and a language can't add
        // text to one.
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
    markdown_table(&rows)
}

/// A Markdown table, unpadded: spaces that only line columns up would be read in every session.
/// The first row is the header.
fn markdown_table(rows: &[Vec<String>]) -> String {
    let columns = rows[0].len();
    assert!(rows.iter().all(|row| row.len() == columns));
    let line = |cells: &[String]| format!("| {} |", cells.join(" | "));
    let mut lines = vec![line(&rows[0]), format!("|{}", " --- |".repeat(columns))];
    lines.extend(rows[1..].iter().map(|row| line(row)));
    assert_eq!(lines.len(), rows.len() + 1);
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
    /// lead, retired rules are left out, and no placeholder survives.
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

    fn rust() -> String {
        let registry = registry::load().expect("the shipped registry is valid");
        render(&registry, Language::Rust).expect("the Rust AGENTS.md renders")
    }

    /// The Rust file merges the same way: the toolchain step leads, a rule with no Rust value
    /// is left out of the table, and no placeholder survives.
    #[test]
    fn rust_renders_merged() {
        let text = rust();
        assert!(text.starts_with("# AGENTS.md: Rust engineering rules (guardian)"));
        assert!(text.contains("### R9: "));
        assert!(text.contains("#[expect(clippy::cast_possible_truncation"));
        assert!(
            !text.contains("detail"),
            "the marks and what they mark are out"
        );
        assert!(!text.contains("enum Operation"), "so are the examples");
        assert!(text.contains("### R21: "));
        assert!(!text.contains("| S11"));
        assert!(text.contains("| S23"));
        assert!(!text.contains("{{"));
        assert!(!text.contains(FIRST_MARKER));
        let toolchain = text
            .find("Run `rustc --version`")
            .expect("the Rust toolchain step is there");
        let read = text
            .find("Read the code around")
            .expect("the core step is there");
        assert!(toolchain < read);
    }

    /// What AGENTS.md leaves out is there when asked for, a rule or a section at a time.
    #[test]
    fn rules_are_explained_in_full() {
        let registry = registry::load().expect("the shipped registry is valid");
        let of = |wanted| explain(&registry, Language::Rust, Some(wanted));
        let rule = of("r9").expect("it is a rule");
        assert!(rule.starts_with("### R9: "), "{rule}");
        assert!(rule.contains("enum Operation"), "{rule}");
        assert!(!rule.contains("### R10"), "{rule}");
        let suggestion = of("S7").expect("it is a suggestion");
        assert!(suggestion.contains("It protects R15."), "{suggestion}");
        assert!(of("tools").is_ok_and(|text| text.contains("callgraph")));
        assert_eq!(of("R99"), Ok(String::new()));
        let all = explain(&registry, Language::Rust, None).expect("it renders");
        assert!(all.len() > rust().len());
    }

    /// The text as it was before an editor lined its tables up.
    fn unpadded(text: &str) -> String {
        let mut squeezed = text.to_owned();
        // Each pass takes a quarter off a row of dashes, and a formatter makes them wide.
        for _ in 0..40 {
            squeezed = squeezed.replace("  ", " ").replace("----", "---");
        }
        squeezed
    }

    /// `docs/AGENTS.rust.md` is current. If this fails, regenerate it with
    /// `cargo run -- agents rust > docs/AGENTS.rust.md`.
    #[test]
    fn generated_rust_agents_is_current() {
        let committed = include_str!("../docs/AGENTS.rust.md");
        assert!(
            unpadded(committed) == unpadded(&rust()),
            "docs/AGENTS.rust.md is stale: regenerate it"
        );
    }

    /// `docs/AGENTS.zig.md` is what the generator produces now. If this fails, regenerate it
    /// with `cargo run -- agents zig > docs/AGENTS.zig.md`.
    #[test]
    fn generated_zig_agents_is_current() {
        let committed = include_str!("../docs/AGENTS.zig.md");
        assert!(
            unpadded(committed) == unpadded(&zig()),
            "docs/AGENTS.zig.md is stale: regenerate it"
        );
    }
}
