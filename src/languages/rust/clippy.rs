//! Clippy, as `guardian check` runs it: the lint set and configuration come from the
//! registry, passed as flags and through `CLIPPY_CONF_DIR`, so a project needs no Clippy setup
//! of its own (a project's own `clippy.toml` wins). Each diagnostic becomes a finding with the
//! ID the registry gives its lint; a lint with none counts as R10, every check clean.
//!
//! Clippy honours `#[expect]` itself, so `// <ID> exception:` comments don't apply here.

use crate::finding::Finding;
use crate::project::Project;
use crate::registry::{Language, LintSettings, Registry};
use crate::report::FileFindings;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, ExitCode};

/// Where guardian writes its `clippy.toml` when the project has none.
const CONFIG_DIRECTORY: &str = ".guardian/clippy";

/// Runs Clippy on the workspace or package at `build_root`, and returns its findings by
/// project-relative path. An error means Clippy itself couldn't run.
pub fn run(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
) -> Result<Vec<FileFindings>, String> {
    let lints = registry
        .language(Language::Rust)
        .lints
        .as_ref()
        .ok_or("the registry has no lint settings for Rust")?;
    let mut command = Command::new("cargo");
    command
        .args(["clippy", "--all-targets", "--message-format=json"])
        .current_dir(build_root);
    if is_workspace(build_root) {
        command.arg("--workspace");
    }
    command.arg("--").args(flags(lints));
    if !has_own_config(build_root) {
        let directory = project.root.join(CONFIG_DIRECTORY);
        write_config(&directory, lints)?;
        command.env("CLIPPY_CONF_DIR", &directory);
    }
    let output = command
        .output()
        .map_err(|error| format!("cargo clippy: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let findings = parse(&stdout, lints);
    if findings.is_empty() && !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("cargo clippy failed:\n{}", stderr.trim_end()));
    }
    Ok(group(project, build_root, findings))
}

/// `guardian clippy`: Clippy with guardian's lint set, on the build around the working
/// directory. Fails on rule findings; suggestions are listed.
pub fn command(registry: &Registry) -> Result<ExitCode, String> {
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    let build_root = project.build_root(&cwd);
    if crate::languages::language_of_build(&build_root) != Some(Language::Rust) {
        return Err(format!("no Cargo.toml in {} or above it", cwd.display()));
    }
    let files = run(registry, &project, &build_root)?;
    let rendered = crate::report::render(registry, &files, crate::report::Show::Both, None);
    print!("{}", rendered.text);
    eprintln!(
        "guardian: Clippy: {} rule violation(s), {} suggestion(s).",
        rendered.rules, rendered.suggestions
    );
    Ok(if rendered.rules > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The lint levels as Clippy flags. Later flags win, so groups come first and denials last.
pub fn flags(lints: &LintSettings) -> Vec<String> {
    let levels = [
        ("-W", &lints.warn),
        ("-W", &lints.advice),
        ("-A", &lints.allow),
        ("-D", &lints.deny),
    ];
    levels
        .iter()
        .flat_map(|(flag, names)| {
            names
                .iter()
                .flat_map(move |name| [(*flag).to_owned(), name.clone()])
        })
        .collect()
}

fn is_workspace(build_root: &Path) -> bool {
    let manifest = std::fs::read_to_string(build_root.join("Cargo.toml")).unwrap_or_default();
    manifest.lines().any(|line| line.trim() == "[workspace]")
}

fn has_own_config(build_root: &Path) -> bool {
    build_root.join("clippy.toml").is_file() || build_root.join(".clippy.toml").is_file()
}

/// Lints that turn on a group of others. Cargo wants them at a lower priority, so a single
/// lint's level overrides its group's.
const GROUPS: [&str; 6] = [
    "clippy::all",
    "clippy::pedantic",
    "clippy::nursery",
    "clippy::restriction",
    "clippy::cargo",
    "rust_2018_idioms",
];

/// The `[lints]` table for a new project's Cargo.toml: the levels `check` passes as flags,
/// so `cargo clippy` and editors report the same. Advice lints stay out: they are
/// suggestions, which `check` reports without failing.
pub fn cargo_lints(lints: &LintSettings) -> String {
    let mut rust = String::new();
    let mut clippy = String::new();
    let levels = [
        ("warn", &lints.warn),
        ("deny", &lints.deny),
        ("allow", &lints.allow),
    ];
    for (level, names) in levels {
        for name in names {
            let value = if GROUPS.contains(&name.as_str()) {
                format!("{{ level = \"{level}\", priority = -1 }}")
            } else {
                format!("\"{level}\"")
            };
            let (table, key) = match name.strip_prefix("clippy::") {
                Some(short) => (&mut clippy, short),
                None => (&mut rust, name.as_str()),
            };
            table.push_str(key);
            table.push_str(" = ");
            table.push_str(&value);
            table.push('\n');
        }
    }
    format!(
        "# The rules the compiler and Clippy check, from guardian's registry. `guardian check`\n\
         # passes these same levels itself and fails on any warning. To waive one, use\n\
         # `#[expect(clippy::name, reason = \"R7 exception: ...\")]`, never `#[allow]`.\n\
         [lints.rust]\n{rust}\n[lints.clippy]\n{clippy}"
    )
}

/// The `clippy.toml` `check` uses when the project has none.
pub fn config_text(lints: &LintSettings) -> Result<String, String> {
    toml::to_string(&lints.config).map_err(|error| format!("clippy.toml: {error}"))
}

fn write_config(directory: &Path, lints: &LintSettings) -> Result<(), String> {
    let text = config_text(lints)?;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let path = directory.join("clippy.toml");
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// One diagnostic: the file relative to the build root, and the finding.
type Located = (String, Finding);

/// Reads Clippy's JSON messages. Each top-level warning or error with a primary span becomes
/// a finding; a lint Clippy reports for several targets (library and tests) is kept once.
pub fn parse(stdout: &str, lints: &LintSettings) -> Vec<Located> {
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value["reason"] != "compiler-message" {
            continue;
        }
        let Some(located) = finding(&value["message"], lints) else {
            continue;
        };
        let key = (
            located.0.clone(),
            located.1.line,
            located.1.column,
            located.1.id,
            located.1.message.clone(),
        );
        if seen.insert(key) {
            found.push(located);
        }
    }
    found
}

fn finding(message: &serde_json::Value, lints: &LintSettings) -> Option<Located> {
    let level = message["level"].as_str()?;
    if !matches!(level, "warning" | "error") {
        return None;
    }
    let span = message["spans"]
        .as_array()?
        .iter()
        .find(|span| span["is_primary"] == true)?;
    let file = span["file_name"].as_str()?;
    let line = usize::try_from(span["line_start"].as_u64()?).ok()?;
    let column = usize::try_from(span["column_start"].as_u64()?).ok()?;
    let code = message["code"]["code"].as_str();
    let id = code
        .and_then(|code| lints.ids.get(code))
        .and_then(|id| crate::registry::interned(id))
        .unwrap_or("R10");
    let text = message["message"].as_str()?;
    let shown = match code {
        Some(code) => format!("{text} ({code})"),
        None => text.to_owned(),
    };
    Some((
        file.to_owned(),
        Finding::at(id, line.max(1), column.max(1), shown),
    ))
}

/// Findings by project-relative path. Files outside the project (dependencies, the standard
/// library) are left out: they aren't the project's to fix.
fn group(project: &Project, build_root: &Path, found: Vec<Located>) -> Vec<FileFindings> {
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
                path,
                findings,
                notes: Vec::new(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn lints() -> LintSettings {
        let registry = registry::load().expect("the shipped registry is valid");
        let Some(lints) = registry.languages.rust.lints else {
            panic!("the registry has Rust lint settings");
        };
        lints
    }

    /// Groups come first and denials last, so a single lint can override its group.
    #[test]
    fn flags_order_groups_before_single_lints() {
        let flags = flags(&lints());
        assert_eq!(flags[..2], ["-W", "clippy::all"]);
        let pedantic = flags
            .iter()
            .position(|flag| flag == "clippy::pedantic")
            .expect("pedantic is on");
        let allowed = flags
            .iter()
            .position(|flag| flag == "clippy::too_many_lines")
            .expect("allowed");
        assert!(pedantic < allowed);
        assert_eq!(
            flags[flags.len() - 2..],
            ["-D", "unfulfilled_lint_expectations"]
        );
    }

    /// Clippy's JSON becomes findings with the registry's IDs, once each, and anything
    /// without a primary span (a summary) is skipped.
    #[test]
    fn diagnostics_map_to_ids() {
        let message = |code: &str, level: &str, line: u32| {
            serde_json::json!({
                "reason": "compiler-message",
                "message": {
                    "message": "used `unwrap()` on a `Result` value",
                    "level": level,
                    "code": { "code": code },
                    "spans": [{ "file_name": "src/lib.rs", "line_start": line, "column_start": 9, "is_primary": true }]
                }
            })
            .to_string()
        };
        let summary = serde_json::json!({
            "reason": "compiler-message",
            "message": { "message": "2 warnings emitted", "level": "warning", "code": null, "spans": [] }
        });
        let stdout = [
            message("clippy::unwrap_used", "warning", 3),
            message("clippy::unwrap_used", "warning", 3),
            message("clippy::integer_division", "warning", 7),
            message("clippy::needless_return", "warning", 9),
            summary.to_string(),
            "not json".to_owned(),
        ]
        .join("\n");
        let found = parse(&stdout, &lints());
        let ids: Vec<(&str, usize)> = found
            .iter()
            .map(|(_, finding)| (finding.id, finding.line))
            .collect();
        assert_eq!(ids, [("R7", 3), ("S5", 7), ("R10", 9)]);
        assert!(found[0].1.message.ends_with("(clippy::unwrap_used)"));
    }
}
