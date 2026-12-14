//! The rules registry: `rules/registry.toml`, compiled into the binary and parsed once at
//! startup. It is the one source both the generated AGENTS.md and the analyser read, so an
//! ID, a limit or a hint is written once.

use serde::{Deserialize, Serialize};
use std::fmt;

const SOURCE: &str = include_str!("../rules/registry.toml");

/// A rule (R) is a requirement: a finding fails the check. A suggestion (S) is advice.
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Rule,
    Suggestion,
}

/// What a finding costs if it stays, most first.
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// The program can misbehave: unhandled errors, undefined behaviour, races, failing
    /// checks, changes no test notices.
    Breaks,
    /// The code is harder to bound, test or change: length, recursion, globals.
    Structure,
    /// The code is harder to read: line length, names, conditions.
    Style,
}

/// What fixing a finding takes, least first.
#[derive(
    Debug, Deserialize, Serialize, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// A tool fixes it: the language's formatter.
    Auto,
    /// The same small edit at every site.
    Mechanical,
    /// It needs a decision.
    #[default]
    Design,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// `R1`, `S14`. An ID keeps one meaning in every language and is never reused.
    pub id: String,
    pub kind: Kind,
    /// The rule as one short line, for tables, headings and findings.
    pub title: String,
    /// What to do instead, as one line. The analyser prints it with each finding.
    pub hint: String,
    /// What breaking it costs: `guardian report` ranks by this first.
    pub tier: Tier,
    /// What fixing it takes, unless the language says otherwise.
    #[serde(default)]
    pub effort: Effort,
    /// Suggestions only: the rules this one protects.
    #[serde(default)]
    pub protects: Vec<String>,
    /// How each language checks the entry. None: the entry doesn't apply to that language.
    pub zig: Option<String>,
    pub rust: Option<String>,
    pub python: Option<String>,
    pub typescript: Option<String>,
    pub swift: Option<String>,
    pub c: Option<String>,
}

impl Entry {
    pub fn checked_by(&self, language: Language) -> Option<&str> {
        match language {
            Language::Zig => self.zig.as_deref(),
            Language::Rust => self.rust.as_deref(),
            Language::Python => self.python.as_deref(),
            Language::TypeScript => self.typescript.as_deref(),
            Language::Swift => self.swift.as_deref(),
        }
    }
}

/// The numbers the rules are written in terms of.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub function_lines_max: u32,
    /// S1 fires from here: 80% of `function_lines_max`.
    pub function_lines_near: u32,
    /// Functions this short don't count toward assertion density.
    pub function_lines_trivial: u32,
    pub line_columns_max: u32,
    /// The columns a tab counts as, toward `line_columns_max`, here and in the formatters.
    pub tab_columns: u32,
    pub assertions_per_function_min: u32,
    /// A proof that something can't happen needs at least this many words.
    pub proof_words_min: u32,
    pub stack_array_bytes_max: u32,
    /// S14 fires from here.
    pub stack_array_bytes_near: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commands {
    /// Everything before done: tests, changed lines, mutation testing, fuzzing.
    pub check: String,
    /// The rules on lines changed since HEAD, without the baseline.
    pub changed: String,
    /// The rules plus the suggestions.
    pub advice: String,
    /// Records today's violation counts.
    pub baseline: String,
    /// The project's own tests: guardian runs them, but the project owns them.
    pub unit: String,
    /// Fixes what the formatting step reports.
    pub format: String,
}

/// A compiler linter's settings, such as Clippy's: the lint levels guardian passes, its
/// configuration file, and the rule each lint checks.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LintSettings {
    pub warn: Vec<String>,
    pub deny: Vec<String>,
    pub allow: Vec<String>,
    /// Lints whose findings are suggestions: they never fail the check.
    pub advice: Vec<String>,
    /// The rule or suggestion each lint checks. A lint missing here counts as R10.
    pub ids: std::collections::BTreeMap<String, String>,
    /// The linter's configuration file, unless the project has its own.
    pub config: toml::Table,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageInfo {
    /// As written in prose: `Zig`.
    pub name: String,
    /// What starts a line comment, and a file-wide one (where exceptions are written).
    #[serde(default = "line_comment")]
    pub comment: String,
    #[serde(default = "file_comment")]
    pub file_comment: String,
    /// Function-name prefixes that mark setup code, which may allocate (R3).
    pub setup_prefixes: Vec<String>,
    pub commands: Commands,
    /// The effort a fix takes in this language, where it differs from the entry's.
    #[serde(default)]
    pub effort: std::collections::BTreeMap<String, Effort>,
    /// The compiler linter `guardian check` runs, for languages that have one.
    #[serde(default)]
    pub lints: Option<LintSettings>,
    /// The type checker `guardian check` runs, for languages that have one apart from the
    /// compiler.
    #[serde(default)]
    pub types: Option<TypeSettings>,
}

/// A type checker's settings: mypy's, for Python.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeSettings {
    /// Passed on every run, on top of the project's own configuration.
    pub flags: Vec<String>,
    /// The ID for an error code missing from `ids`.
    pub default: String,
    /// The rule or suggestion each error code checks.
    pub ids: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Languages {
    pub zig: LanguageInfo,
    pub rust: LanguageInfo,
    pub python: LanguageInfo,
    pub typescript: LanguageInfo,
    pub swift: LanguageInfo,
}

fn line_comment() -> String {
    "//".to_owned()
}

fn file_comment() -> String {
    "//!".to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub limits: Limits,
    pub languages: Languages,
    pub entries: Vec<Entry>,
}

impl Registry {
    pub fn language(&self, language: Language) -> &LanguageInfo {
        match language {
            Language::Zig => &self.languages.zig,
            Language::Rust => &self.languages.rust,
            Language::Python => &self.languages.python,
            Language::TypeScript => &self.languages.typescript,
            Language::Swift => &self.languages.swift,
        }
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        assert_ne!(id, "");
        self.entries.iter().find(|entry| entry.id == id)
    }
}

/// The languages guardian has rules for. TypeScript covers JavaScript too. C follows Swift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Zig,
    Rust,
    Python,
    TypeScript,
    Swift,
}

impl Language {
    pub const ALL: [Language; 5] = [
        Language::Zig,
        Language::Rust,
        Language::Python,
        Language::TypeScript,
        Language::Swift,
    ];

    pub fn from_name(name: &str) -> Option<Language> {
        match name {
            "zig" => Some(Language::Zig),
            "rust" => Some(Language::Rust),
            "python" => Some(Language::Python),
            "typescript" | "ts" => Some(Language::TypeScript),
            "swift" => Some(Language::Swift),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::Zig => "zig",
            Language::Rust => "rust",
            Language::Python => "python",
            Language::TypeScript => "typescript",
            Language::Swift => "swift",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    Parse(String),
    BadId(String),
    KindDoesNotMatchId(String),
    DuplicateId(String),
    EmptyText(String),
    RuleProtectsSomething(String),
    SuggestionProtectsNothing(String),
    ProtectsUnknownRule { id: String, protected: String },
    LimitOrder(&'static str),
    UnknownLintId { lint: String, id: String },
    AdviceNotSuggestion(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Parse(message) => write!(formatter, "registry.toml: {message}"),
            RegistryError::BadId(id) => write!(formatter, "registry: `{id}` is not an ID"),
            RegistryError::KindDoesNotMatchId(id) => {
                write!(formatter, "registry: {id}'s kind doesn't match its letter")
            }
            RegistryError::DuplicateId(id) => write!(formatter, "registry: {id} appears twice"),
            RegistryError::EmptyText(id) => write!(formatter, "registry: {id} has an empty text"),
            RegistryError::RuleProtectsSomething(id) => {
                write!(
                    formatter,
                    "registry: rule {id} has `protects`; only suggestions do"
                )
            }
            RegistryError::SuggestionProtectsNothing(id) => {
                write!(formatter, "registry: suggestion {id} protects no rule")
            }
            RegistryError::ProtectsUnknownRule { id, protected } => {
                write!(
                    formatter,
                    "registry: {id} protects {protected}, which isn't a rule"
                )
            }
            RegistryError::LimitOrder(what) => write!(formatter, "registry limits: {what}"),
            RegistryError::UnknownLintId { lint, id } => {
                write!(
                    formatter,
                    "registry: lint {lint} maps to {id}, which isn't an entry"
                )
            }
            RegistryError::AdviceNotSuggestion(lint) => {
                write!(
                    formatter,
                    "registry: advice lint {lint} doesn't map to a suggestion"
                )
            }
        }
    }
}

/// Parses and validates the compiled-in registry.
pub fn load() -> Result<Registry, RegistryError> {
    let registry: Registry =
        toml::from_str(SOURCE).map_err(|error| RegistryError::Parse(error.to_string()))?;
    validate(&registry.entries)?;
    validate_limits(&registry.limits)?;
    for language in Language::ALL {
        let info = registry.language(language);
        if let Some(lints) = &info.lints {
            validate_lints(&registry.entries, lints)?;
        }
        for id in info.effort.keys() {
            if registry.find(id).is_none() {
                return Err(RegistryError::UnknownLintId {
                    lint: format!("{} effort", info.name),
                    id: id.clone(),
                });
            }
        }
    }
    Ok(registry)
}

/// Every registry ID, as the `&'static str` findings carry. A test checks it holds them all.
const IDS: [&str; 51] = [
    "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R12", "R13", "R14", "R15",
    "R16", "R17", "R18", "R19", "R20", "R21", "R22", "R23", "R24", "R25", "R26", "S1", "S2", "S3",
    "S4", "S5", "S6", "S7", "S8", "S9", "S10", "S11", "S12", "S13", "S14", "S15", "S16", "S17",
    "S18", "S19", "S20", "S21", "S22", "S23", "S24", "S25",
];

/// The `&'static str` for a registry ID read at run time, such as from the lint table.
pub fn interned(id: &str) -> Option<&'static str> {
    IDS.iter().find(|known| **known == id).copied()
}

/// `R12` is a rule and `S3` a suggestion. Anything else isn't an ID.
pub fn id_kind(id: &str) -> Option<Kind> {
    let (letter, number) = id.split_at_checked(1)?;
    let digits_only = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    if !digits_only || number.starts_with('0') {
        return None;
    }
    match letter {
        "R" => Some(Kind::Rule),
        "S" => Some(Kind::Suggestion),
        _ => None,
    }
}

fn validate(entries: &[Entry]) -> Result<(), RegistryError> {
    for (index, entry) in entries.iter().enumerate() {
        let id = || entry.id.clone();
        let kind = id_kind(&entry.id).ok_or_else(|| RegistryError::BadId(id()))?;
        if kind != entry.kind {
            return Err(RegistryError::KindDoesNotMatchId(id()));
        }
        if entry.title.trim().is_empty() || entry.hint.trim().is_empty() {
            return Err(RegistryError::EmptyText(id()));
        }
        if entries[..index]
            .iter()
            .any(|earlier| earlier.id == entry.id)
        {
            return Err(RegistryError::DuplicateId(id()));
        }
        match entry.kind {
            Kind::Rule if !entry.protects.is_empty() => {
                return Err(RegistryError::RuleProtectsSomething(id()));
            }
            Kind::Suggestion if entry.protects.is_empty() => {
                return Err(RegistryError::SuggestionProtectsNothing(id()));
            }
            Kind::Rule | Kind::Suggestion => {}
        }
        for protected in &entry.protects {
            let is_rule = entries
                .iter()
                .any(|other| other.id == *protected && other.kind == Kind::Rule);
            if !is_rule {
                let protected = protected.clone();
                return Err(RegistryError::ProtectsUnknownRule {
                    id: id(),
                    protected,
                });
            }
        }
    }
    Ok(())
}

/// Each lint's ID is a registry entry, and each advice lint is a suggestion.
fn validate_lints(entries: &[Entry], lints: &LintSettings) -> Result<(), RegistryError> {
    for (lint, id) in &lints.ids {
        if !entries.iter().any(|entry| entry.id == *id) {
            return Err(RegistryError::UnknownLintId {
                lint: lint.clone(),
                id: id.clone(),
            });
        }
    }
    for lint in &lints.advice {
        let id = lints.ids.get(lint).map(String::as_str);
        if id.and_then(id_kind) != Some(Kind::Suggestion) {
            return Err(RegistryError::AdviceNotSuggestion(lint.clone()));
        }
    }
    Ok(())
}

fn validate_limits(limits: &Limits) -> Result<(), RegistryError> {
    if limits.function_lines_near >= limits.function_lines_max {
        return Err(RegistryError::LimitOrder(
            "function_lines_near must be below the max",
        ));
    }
    if limits.function_lines_trivial >= limits.function_lines_near {
        return Err(RegistryError::LimitOrder(
            "function_lines_trivial must be below near",
        ));
    }
    if limits.stack_array_bytes_near >= limits.stack_array_bytes_max {
        return Err(RegistryError::LimitOrder(
            "stack_array_bytes_near must be below the max",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: Kind, protects: &[&str]) -> Entry {
        Entry {
            id: id.to_owned(),
            kind,
            title: "title".to_owned(),
            hint: "hint".to_owned(),
            tier: Tier::Structure,
            effort: Effort::Design,
            protects: protects
                .iter()
                .map(|&protected| protected.to_owned())
                .collect(),
            zig: None,
            rust: None,
            python: None,
            typescript: None,
            swift: None,
            c: None,
        }
    }

    /// The registry that ships parses and passes validation.
    #[test]
    fn shipped_registry_loads() {
        let registry = load().expect("the shipped registry is valid");
        assert!(registry.find("R1").is_some());
        assert!(registry.find("S15").is_some());
        assert!(registry.find("R99").is_none());
    }

    /// The R4 and R11 titles state the numbers the limits hold, so they can't drift apart.
    #[test]
    fn titles_state_the_limits() {
        let registry = load().expect("the shipped registry is valid");
        let lines = registry.limits.function_lines_max.to_string();
        assert!(
            registry
                .find("R4")
                .expect("R4 exists")
                .title
                .contains(&lines)
        );
        let columns = registry.limits.line_columns_max.to_string();
        assert!(
            registry
                .find("R11")
                .expect("R11 exists")
                .title
                .contains(&columns)
        );
    }

    /// Every ID in the registry can be interned, so no finding falls back to a wrong ID.
    #[test]
    fn every_registry_id_is_interned() {
        let registry = load().expect("the shipped registry is valid");
        for entry in &registry.entries {
            assert_eq!(
                interned(&entry.id),
                Some(entry.id.as_str()),
                "{} is missing from IDS",
                entry.id
            );
        }
    }

    #[test]
    fn id_kind_accepts_a_letter_and_a_number_only() {
        assert_eq!(id_kind("R1"), Some(Kind::Rule));
        assert_eq!(id_kind("S23"), Some(Kind::Suggestion));
        for id in ["", "R", "R0", "R01", "X1", "R1a", "r1", "é1"] {
            assert_eq!(id_kind(id), None, "{id}");
        }
    }

    /// Each kind of broken registry is rejected with its own error.
    #[test]
    fn validate_rejects_broken_registries() {
        let rule = || entry("R1", Kind::Rule, &[]);
        assert_eq!(
            validate(&[rule(), entry("S1", Kind::Suggestion, &["R1"])]),
            Ok(())
        );
        assert_eq!(
            validate(&[rule(), rule()]),
            Err(RegistryError::DuplicateId("R1".to_owned()))
        );
        assert_eq!(
            validate(&[rule(), entry("S1", Kind::Suggestion, &["R2"])]),
            Err(RegistryError::ProtectsUnknownRule {
                id: "S1".to_owned(),
                protected: "R2".to_owned()
            })
        );
        assert_eq!(
            validate(&[entry("R1", Kind::Suggestion, &["R1"])]),
            Err(RegistryError::KindDoesNotMatchId("R1".to_owned()))
        );
        assert_eq!(
            validate(&[rule(), entry("S1", Kind::Suggestion, &[])]),
            Err(RegistryError::SuggestionProtectsNothing("S1".to_owned()))
        );
        assert_eq!(
            validate(&[entry("R2", Kind::Rule, &["R2"])]),
            Err(RegistryError::RuleProtectsSomething("R2".to_owned()))
        );
    }
}
