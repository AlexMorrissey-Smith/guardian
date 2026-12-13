//! The rules registry: `rules/registry.toml`, compiled into the binary and parsed once at
//! startup. It is the one source both the generated AGENTS.md and the analyser read, so an
//! ID, a limit or a hint is written once.

use serde::Deserialize;
use std::fmt;

const SOURCE: &str = include_str!("../rules/registry.toml");

/// A rule (R) is a requirement: a finding fails the check. A suggestion (S) is advice.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Rule,
    Suggestion,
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
    /// Suggestions only: the rules this one protects.
    #[serde(default)]
    pub protects: Vec<String>,
    /// How each language checks the entry. None: the entry doesn't apply to that language.
    pub zig: Option<String>,
    #[expect(
        dead_code,
        reason = "read once guardian has Rust's rules; parsed now so IDs stay unique"
    )]
    pub rust: Option<String>,
    #[expect(
        dead_code,
        reason = "read once guardian has C's rules; parsed now so IDs stay unique"
    )]
    pub c: Option<String>,
}

impl Entry {
    pub fn checked_by(&self, language: Language) -> Option<&str> {
        match language {
            Language::Zig => self.zig.as_deref(),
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
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageInfo {
    /// As written in prose: `Zig`.
    pub name: String,
    /// Function-name prefixes that mark setup code, which may allocate (R3).
    pub setup_prefixes: Vec<String>,
    pub commands: Commands,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Languages {
    pub zig: LanguageInfo,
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
        }
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        assert_ne!(id, "");
        self.entries.iter().find(|entry| entry.id == id)
    }
}

/// The languages guardian has rules for. Rust and C follow once Zig's analyser is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Zig,
}

impl Language {
    pub fn from_name(name: &str) -> Option<Language> {
        match name {
            "zig" => Some(Language::Zig),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::Zig => "zig",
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
        }
    }
}

/// Parses and validates the compiled-in registry.
pub fn load() -> Result<Registry, RegistryError> {
    let registry: Registry =
        toml::from_str(SOURCE).map_err(|error| RegistryError::Parse(error.to_string()))?;
    validate(&registry.entries)?;
    validate_limits(&registry.limits)?;
    Ok(registry)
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
            protects: protects
                .iter()
                .map(|&protected| protected.to_owned())
                .collect(),
            zig: None,
            rust: None,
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
