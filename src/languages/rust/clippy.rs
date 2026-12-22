//! Clippy, as `guardian check` runs it, in guardian's own target folder. A package with its own
//! `[lints]` runs at its own levels. Any other gets the registry's levels as flags, and its
//! configuration through `CLIPPY_CONF_DIR` unless the project has a `clippy.toml`. Flags apply
//! to a whole run, so a workspace with both kinds takes two runs, each naming its packages.
//! Either way each diagnostic becomes a finding with the ID the registry gives its lint; a lint
//! with none counts as R10, as every check is clean.
//!
//! guardian's levels are held only to lines that changed, like its other rules, so that a project
//! can take them up as it goes. What doesn't compile always counts, and so does everything at the
//! project's own levels, which it chose.
//!
//! Findings in the folders in `ignore` are left out. A lint denied in one stops cargo before the
//! packages that depend on it, so Clippy then runs again with no lint above a warning.
//!
//! Clippy honours `#[expect]` itself, so `// <ID> exception:` comments don't apply here.
//!
//! R3 exception: a short-lived tool, which allocates what each run needs.

use super::cargo::{Build, Package};
use crate::finding::Finding;
use crate::git::{self, ChangedLines};
use crate::project::Project;
use crate::registry::{Language, LintSettings, Registry};
use crate::report::{FileFindings, Located};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Where guardian writes its `clippy.toml` when the project has none.
const CONFIG_DIRECTORY: &str = ".guardian/rust/clippy";

/// What Clippy found, and whose levels it ran at.
#[derive(Debug)]
pub struct Linted {
    pub files: Vec<FileFindings>,
    pub levels: &'static str,
    /// Rule findings at guardian's levels on lines that didn't change, which aren't in `files`.
    pub unchanged: usize,
}

/// Runs Clippy on the whole build. `changed` has the project's changed lines. `log` names the
/// file each run's output goes to, with the run's number. An error means Clippy couldn't run.
pub fn run(
    registry: &Registry,
    project: &Project,
    build: &Build,
    changed: &BTreeMap<String, ChangedLines>,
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
    let mut older = Vec::new();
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
        let said = run.findings(&ignored, &log(number))?;
        let (counted, unchanged) = run.split(said, changed);
        found.extend(counted);
        older.extend(unchanged);
    }
    let files = crate::report::group(project, &build.workspace.root, dedup(found))
        .into_iter()
        .filter(|file| !file.path.starts_with(".guardian/"))
        .collect();
    let older = dedup(older).into_iter();
    Ok(Linted {
        files,
        levels,
        unchanged: older
            .filter(|(_, finding)| finding.id.starts_with('R'))
            .count(),
    })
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
    fn findings(&self, ignored: &[String], log: &Path) -> Result<Vec<Said>, String> {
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
            let kept = all.into_iter().filter(|found| !found.is_generated);
            let mut kept: Vec<Said> = kept.collect();
            kept.retain(|found| !is_left_out(&found.located.0));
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

    /// What counts, and what is on lines that didn't change.
    fn split(
        &self,
        said: Vec<Said>,
        changed: &BTreeMap<String, ChangedLines>,
    ) -> (Vec<Located>, Vec<Located>) {
        let counts = |found: &Said| {
            if !self.is_ours || !found.is_lint {
                return true;
            }
            let (file, finding) = &found.located;
            let path = self.build.workspace.root.join(file);
            let path = self.project.relative(&path);
            let lines = path.and_then(|path| changed.get(&path));
            lines.is_some_and(|lines| !git::keep_changed(vec![finding.clone()], lines).is_empty())
        };
        let count = said.len();
        let (counted, older): (Vec<Said>, Vec<Said>) = said.into_iter().partition(counts);
        assert!(self.is_ours || older.is_empty(), "its own levels hold it");
        assert_eq!(counted.len() + older.len(), count);
        let located = |found: Vec<Said>| found.into_iter().map(|one| one.located).collect();
        (located(counted), located(older))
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
        let stdout = crate::read::output(log)?;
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
    let path = crate::read::canonical(Path::new(manifest));
    let directory = crate::read::canonical(&build.place.directory);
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

/// The registry's `disallowed-methods`, as lines to add to a `clippy.toml` that holds `text`.
/// None when it names them all.
pub fn missing_bans(text: &str, lints: &LintSettings) -> Option<String> {
    let bans = lints.config.get("disallowed-methods")?.as_array()?;
    assert!(!bans.is_empty(), "the registry bans some");
    let path_of = |ban: &toml::Value| ban.get("path")?.as_str().map(str::to_owned);
    let is_named = |path: &String| text.contains(&format!("\"{path}\""));
    if bans.iter().filter_map(path_of).all(|path| is_named(&path)) {
        return None;
    }
    let added: Vec<String> = bans.iter().map(|ban| format!("    {ban},")).collect();
    assert_eq!(added.len(), bans.len(), "a line for each");
    Some(format!("disallowed-methods = [\n{}\n]", added.join("\n")))
}

fn write_config(directory: &Path, lints: &LintSettings) -> Result<(), String> {
    let text = config_text(lints)?;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let path = directory.join("clippy.toml");
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// What one of Clippy's messages says.
struct Said {
    located: Located,
    /// It is of code that another crate's macro wrote, which isn't the project's to fix.
    is_generated: bool,
    /// It is a lint, not an error of the compiler's own, which means nothing was built.
    is_lint: bool,
}

/// Reads Clippy's JSON messages. Each top-level warning or error with a primary span becomes
/// a finding.
fn parse(stdout: &str, lints: &LintSettings, is_member: impl Fn(&str) -> bool) -> Vec<Said> {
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
        if !shadows_unused(&value["message"]) {
            found.extend(finding(&value["message"], lints));
        }
    }
    found
}

/// Whether a lint is of a name such as `_timer` used again: that is held for what its drop does
/// and never read, so nothing can take one for the other.
fn shadows_unused(message: &serde_json::Value) -> bool {
    let is_shadowing = message["code"]["code"] == "clippy::shadow_unrelated";
    let text = message["message"].as_str().unwrap_or_default();
    is_shadowing && text.starts_with("`_")
}

/// Whether a lint is of what an attribute or a derive from another crate wrote, as for
/// `#[wasm_bindgen]`: it has no place of its own in the source, so its span is the whole
/// attribute. One about what the project wrote inside a macro has that code's span. Errors of
/// the compiler's own have an `E` code or none, and always count. So do the standard library's
/// macros, whose lints are about the derive itself.
fn is_generated(message: &serde_json::Value, span: &serde_json::Value) -> bool {
    let expansion = &span["expansion"];
    let name = expansion["macro_decl_name"].as_str().unwrap_or_default();
    let code = message["code"]["code"].as_str().unwrap_or_default();
    if !is_lint(code) || !name.starts_with("#[") {
        return false;
    }
    assert!(expansion.is_object(), "it has a name");
    let places = ["file_name", "byte_start", "byte_end"];
    let is_whole = places
        .iter()
        .all(|&place| span[place] == expansion["span"][place]);
    // A member of the workspace has a relative path.
    let source = expansion["def_site_span"]["file_name"].as_str();
    let is_foreign = source.is_some_and(|source| {
        let is_standard = source.starts_with("/rustc/") || source.contains("/rustlib/");
        Path::new(source).is_absolute() && !is_standard
    });
    is_whole && is_foreign
}

/// Whether this is a lint's name. The compiler's own errors have an `E` code, or none.
fn is_lint(code: &str) -> bool {
    code.starts_with(|first: char| first.is_ascii_lowercase())
}

fn finding(message: &serde_json::Value, lints: &LintSettings) -> Option<Said> {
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
    Some(Said {
        located: (
            file.to_owned(),
            Finding::at(id, line.max(1), column.max(1), shown),
        ),
        is_generated: is_generated(message, span),
        is_lint: code.is_some_and(is_lint),
    })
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

    /// The `clippy.toml` that guardian writes bans what drops an error, and what is missing from
    /// a project's own can be added to it as it is.
    #[test]
    fn a_configuration_without_the_bans_is_told_which() {
        let lints = lints();
        let written = config_text(&lints).expect("it is TOML");
        assert_eq!(missing_bans(&written, &lints), None);
        let own = "max-fn-params-bools = 2\n";
        let missing = missing_bans(own, &lints).expect("it bans nothing");
        let whole = format!("{own}{missing}\n");
        assert!(whole.parse::<toml::Table>().is_ok(), "{whole}");
        assert_eq!(missing_bans(&whole, &lints), None);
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

    /// `_timer` used again is no mistake; `timer` can be.
    #[test]
    fn a_name_that_is_never_read_may_shadow() {
        let message = |name: &str, code: &str| {
            serde_json::json!({
                "code": { "code": code },
                "message": format!("`{name}` shadows a previous, unrelated binding"),
            })
        };
        assert!(shadows_unused(&message(
            "_timer",
            "clippy::shadow_unrelated"
        )));
        assert!(!shadows_unused(&message(
            "timer",
            "clippy::shadow_unrelated"
        )));
        assert!(!shadows_unused(&message("_timer", "clippy::other")));
        assert!(!shadows_unused(&message("_timer", "E0554")));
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
        let said = parse(&stdout, &lints(), |manifest| manifest == "/p/Cargo.toml");
        assert!(said.iter().all(|said| !said.is_generated));
        let found = dedup(said.into_iter().map(|said| said.located).collect());
        let ids: Vec<(&str, usize)> = found
            .iter()
            .map(|(_, finding)| (finding.id, finding.line))
            .collect();
        assert_eq!(ids, [("R7", 3), ("S5", 7), ("R10", 9)]);
        assert!(found[0].1.message.ends_with("(clippy::unwrap_used)"));
    }

    /// A lint of a whole attribute from another crate is about code that its macro wrote.
    #[test]
    fn generated_code_is_told_apart() {
        let foreign = "/home/a/.cargo/registry/src/wasm-bindgen-macro/src/lib.rs";
        let is_left_out = |code: &str, name: &str, source: &str, byte_end: u32| {
            let own = serde_json::json!({
                "file_name": "src/lib.rs", "byte_start": 10, "byte_end": 25,
            });
            let span = serde_json::json!({
                "file_name": "src/lib.rs", "byte_start": 10, "byte_end": byte_end,
                "expansion": {
                    "macro_decl_name": name,
                    "span": own,
                    "def_site_span": { "file_name": source },
                },
            });
            is_generated(&serde_json::json!({ "code": { "code": code } }), &span)
        };
        let lint = "clippy::float_cmp";
        assert!(is_left_out(lint, "#[wasm_bindgen]", foreign, 25));
        assert!(is_left_out(lint, "#[derive(Parser)]", foreign, 25));
        assert!(
            !is_left_out(lint, "#[wasm_bindgen]", foreign, 20),
            "a part of it"
        );
        assert!(!is_left_out(lint, "#[ours]", "macros/src/lib.rs", 25));
        assert!(
            !is_left_out(lint, "vec!", foreign, 25),
            "its lints are about the call"
        );
        assert!(!is_left_out("E0308", "#[wasm_bindgen]", foreign, 25));
        let standard = "/rustc/0ef1/library/core/src/cmp.rs";
        assert!(!is_left_out(lint, "#[derive(PartialEq)]", standard, 25));
    }
}
