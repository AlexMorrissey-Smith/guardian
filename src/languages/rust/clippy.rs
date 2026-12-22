//! Clippy, as `guardian check` runs it, in guardian's own target folder. A package with its own
//! `[lints]` runs at its own levels. Any other gets the registry's levels as flags, and its
//! configuration through `CLIPPY_CONF_DIR` unless the project has a `clippy.toml`. Flags apply
//! to a whole run, so a workspace with both kinds takes two runs, each naming its packages.
//! Either way each diagnostic becomes a finding with the ID the registry gives its lint; a lint
//! with none counts as R10, as every check is clean.
//!
//! Findings in the folders in `ignore` are left out. A lint denied in one stops cargo before the
//! packages that depend on it, so Clippy then runs again with no lint above a warning.
//!
//! Clippy honours `#[expect]` itself, so `// <ID> exception:` comments don't apply here.
//!
//! R3 exception: a short-lived tool, which allocates what each run needs.

use super::cargo::{Build, Package};
use crate::finding::Finding;
use crate::project::Project;
use crate::registry::{Language, LintSettings, Registry};
use crate::report::{FileFindings, Located};
use std::collections::BTreeSet;
use std::path::Path;

/// Where guardian writes its `clippy.toml` when the project has none.
const CONFIG_DIRECTORY: &str = ".guardian/rust/clippy";

/// What Clippy found, and whose levels it ran at.
#[derive(Debug)]
pub struct Linted {
    pub files: Vec<FileFindings>,
    pub levels: &'static str,
}

/// Runs Clippy on the whole build. `log` names the file each run's output goes to, with the
/// run's number. An error means Clippy itself couldn't run.
pub fn run(
    registry: &Registry,
    project: &Project,
    build: &Build,
    log: impl Fn(usize) -> std::path::PathBuf,
) -> Result<Linted, String> {
    let lints = registry
        .language(Language::Rust)
        .lints
        .as_ref()
        .ok_or("the registry has no lint settings for Rust")?;
    let packages = &build.workspace.packages;
    let (own, ours): (Vec<&Package>, Vec<&Package>) =
        packages.iter().partition(|package| package.has_own_lints);
    let levels = match (own.is_empty(), ours.is_empty()) {
        (true, _) => "guardian's levels",
        (false, true) => "the project's own levels",
        (false, false) => "the project's own levels where it has `[lints]`, guardian's elsewhere",
    };
    let ignored = crate::config::ignored(&project.root)?;
    let mut found = Vec::new();
    for (number, (group, is_ours)) in [(&ours, true), (&own, false)].into_iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        let run = Run {
            project,
            build,
            lints,
            packages: group,
            is_ours,
        };
        found.extend(run.findings(&ignored, &log(number))?);
    }
    let files = crate::report::group(project, &build.workspace.root, dedup(found))
        .into_iter()
        .filter(|file| !file.path.starts_with(".guardian/"))
        .collect();
    Ok(Linted { files, levels })
}

/// Clippy over some of a build's packages, or all of them.
struct Run<'a> {
    project: &'a Project,
    build: &'a Build,
    lints: &'a LintSettings,
    packages: &'a [&'a Package],
    /// At guardian's levels, not the project's own.
    is_ours: bool,
}

/// What Clippy printed, and whether it succeeded.
struct Ran {
    stdout: String,
    ok: bool,
}

impl Run<'_> {
    /// What it finds outside the folders in `ignore`. What stops cargo in one of those hides
    /// what depends on it, so then it runs again with no lint above a warning.
    fn findings(&self, ignored: &[String], log: &Path) -> Result<Vec<Located>, String> {
        let is_left_out = |file: &str| {
            let path = self.build.workspace.root.join(file);
            let path = self.project.relative(&path);
            path.is_some_and(|path| crate::config::is_in(ignored, &path))
        };
        let attempt = |is_capped: bool| {
            let ran = self.clippy(is_capped, log)?;
            let all = parse(&ran.stdout, self.lints, |manifest| {
                is_member(self.build, manifest)
            });
            let count = all.len();
            let mut kept = all;
            kept.retain(|(file, _)| !is_left_out(file));
            let is_cut_short = !ran.ok && kept.len() < count;
            Ok::<_, String>((kept, is_cut_short))
        };
        let (kept, is_cut_short) = attempt(false)?;
        if !is_cut_short {
            return Ok(kept);
        }
        let (kept_again, is_still_cut_short) = attempt(true)?;
        if is_still_cut_short && kept_again.is_empty() {
            return Err(format!(
                "code in a folder in `ignore` doesn't compile, so Clippy can't check what depends \
                 on it; see {}",
                log.display()
            ));
        }
        Ok(kept_again)
    }

    fn arguments(&self, is_capped: bool) -> Vec<String> {
        assert!(!self.packages.is_empty(), "there is something to lint");
        let workspace = &self.build.workspace;
        let mut arguments: Vec<String> = ["clippy", "--all-targets", "--message-format=json"]
            .into_iter()
            .chain(workspace.locking().iter().copied())
            .map(str::to_owned)
            .collect();
        if self.packages.len() == workspace.packages.len() {
            arguments.extend(workspace.scope().iter().map(|&scope| scope.to_owned()));
        } else {
            for package in self.packages {
                arguments.extend(["-p".to_owned(), package.name.clone()]);
            }
        }
        if self.is_ours || is_capped {
            arguments.push("--".to_owned());
        }
        if self.is_ours {
            arguments.extend(flags(self.lints));
        }
        if is_capped {
            arguments.extend(["--cap-lints".to_owned(), "warn".to_owned()]);
        }
        arguments
    }

    /// One run, whose whole output goes to `log`. An error means Clippy itself couldn't run.
    fn clippy(&self, is_capped: bool, log: &Path) -> Result<Ran, String> {
        let place = &self.build.place;
        let arguments = self.arguments(is_capped);
        let shown: Vec<&str> = arguments.iter().map(String::as_str).collect();
        // With no flags of guardian's, this is the project's own `cargo clippy`, so it builds
        // where the project's tests do, and its Clippy output is already there. guardian's flags
        // would rebuild that output, so those runs build in `.guardian/`.
        let target = if self.is_ours || is_capped {
            Some(place.lint_target.as_path())
        } else {
            place.test_target.as_deref()
        };
        let mut command = self.build.command(target, &shown);
        if self.is_ours && !has_own_config(&self.build.workspace.root) {
            let directory = self.project.root.join(CONFIG_DIRECTORY);
            write_config(&directory, self.lints)?;
            command.env("CLIPPY_CONF_DIR", &directory);
        }
        let ended = crate::process::run_logged(&mut command, log, crate::process::idle_limit());
        let stdout = std::fs::read_to_string(log).unwrap_or_default();
        let ok = match ended {
            crate::process::Ended::Exited(status) => status.success(),
            crate::process::Ended::Silent(idle) => {
                return Err(format!(
                    "cargo clippy printed nothing for {} minute(s), and was stopped",
                    idle.as_secs() / 60
                ));
            }
            crate::process::Ended::NotRun(error) => return Err(format!("cargo clippy: {error}")),
        };
        if !ok && parse(&stdout, self.lints, |_| true).is_empty() {
            let tail: Vec<&str> = stdout.lines().rev().take(20).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return Err(format!("cargo clippy failed:\n{}", tail.join("\n")));
        }
        Ok(Ran { stdout, ok })
    }
}

/// Whether `manifest`, an absolute path from Clippy's output, is one of the workspace's own
/// packages. Clippy lints path dependencies too, such as a vendored crate, which isn't the
/// project's code to fix.
fn is_member(build: &Build, manifest: &str) -> bool {
    // Both sides as the system names them, since a temporary folder can have two names.
    let path = std::fs::canonicalize(manifest).unwrap_or_else(|_| manifest.into());
    let directory = &build.place.directory;
    let directory = std::fs::canonicalize(directory).unwrap_or_else(|_| directory.clone());
    let Ok(relative) = path.strip_prefix(&directory) else {
        return false;
    };
    let packages = &build.workspace.packages;
    packages.iter().any(|package| package.manifest == relative)
}

/// A lint Clippy reports for several targets or runs (library and tests) is kept once.
fn dedup(found: Vec<Located>) -> Vec<Located> {
    let mut seen = BTreeSet::new();
    found
        .into_iter()
        .filter(|(file, finding)| {
            seen.insert((
                file.clone(),
                finding.line,
                finding.column,
                finding.id,
                finding.message.clone(),
            ))
        })
        .collect()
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

/// Reads Clippy's JSON messages. Each top-level warning or error with a primary span becomes
/// a finding.
pub fn parse(stdout: &str, lints: &LintSettings, is_member: impl Fn(&str) -> bool) -> Vec<Located> {
    let mut found = Vec::new();
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value["reason"] != "compiler-message" {
            continue;
        }
        if !value["manifest_path"].as_str().is_some_and(&is_member) {
            continue;
        }
        let Some(located) = finding(&value["message"], lints) else {
            continue;
        };
        found.push(located);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn lints() -> LintSettings {
        let registry = registry::load().expect("the shipped registry is valid");
        registry
            .languages
            .rust
            .lints
            .expect("the registry has Rust lint settings")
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
                "manifest_path": "/p/Cargo.toml",
                "message": {
                    "message": "used `unwrap()` on a `Result` value",
                    "level": level,
                    "code": { "code": code },
                    "spans": [{
                        "file_name": "src/lib.rs",
                        "line_start": line,
                        "column_start": 9,
                        "is_primary": true
                    }]
                }
            })
            .to_string()
        };
        let summary = serde_json::json!({
            "reason": "compiler-message",
            "message": {
                "message": "2 warnings emitted",
                "level": "warning",
                "code": null,
                "spans": []
            }
        });
        let mut vendored = serde_json::from_str::<serde_json::Value>(&message(
            "clippy::unwrap_used",
            "warning",
            11,
        ))
        .expect("the message is JSON");
        vendored["manifest_path"] = "/p/vendor/v/Cargo.toml".into();
        let stdout = [
            vendored.to_string(),
            message("clippy::unwrap_used", "warning", 3),
            message("clippy::unwrap_used", "warning", 3),
            message("clippy::integer_division", "warning", 7),
            message("clippy::needless_return", "warning", 9),
            summary.to_string(),
            "not json".to_owned(),
        ]
        .join("\n");
        let found = dedup(parse(&stdout, &lints(), |manifest| {
            manifest == "/p/Cargo.toml"
        }));
        let ids: Vec<(&str, usize)> = found
            .iter()
            .map(|(_, finding)| (finding.id, finding.line))
            .collect();
        assert_eq!(ids, [("R7", 3), ("S5", 7), ("R10", 9)]);
        assert!(found[0].1.message.ends_with("(clippy::unwrap_used)"));
    }
}
