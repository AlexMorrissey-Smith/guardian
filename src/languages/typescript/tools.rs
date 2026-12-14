//! The TypeScript tools `guardian check` runs: the project's `test` script, `oxfmt --check`,
//! oxlint with `--type-aware`, and `tsc --noEmit`. Each comes from the project's
//! `node_modules/.bin` (the build root's, then the folders above it in the project, where a
//! workspace keeps them), else from `PATH`. A tool guardian can't find fails the check: a
//! missing check is not a clean one.
//!
//! guardian writes oxlint's and oxfmt's configuration to `.guardian/` from the registry, so
//! the project's own configuration can't loosen them. Both are given the files guardian
//! lints, by name, since they read ignore patterns relative to their configuration file,
//! which guardian keeps out of the way. oxlint and tsc honour
//! `// oxlint-disable-next-line <rule>` and `// @ts-expect-error` themselves, so
//! `// <ID> exception:` comments don't waive their findings; `lint` checks that each
//! directive names its rule and carries such a comment.

use crate::finding::Finding;
use crate::project::Project;
use crate::registry::{Language, LintSettings, Registry, TypeSettings};
use crate::report::{FileFindings, Located};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where guardian writes the tools' configuration, inside the project's `.guardian`.
const OXLINT_CONFIG: &str = ".guardian/oxlintrc.json";
const OXFMT_CONFIG: &str = ".guardian/oxfmtrc.json";
/// The project's own oxfmt configuration, which replaces guardian's.
const OXFMT_OWN_CONFIGS: [&str; 2] = [".oxfmtrc.json", ".oxfmtrc.jsonc"];
/// More folders above the build root than a project nests packages in.
const ANCESTORS_MAX: usize = 16;

/// The package manager a project uses, from its lockfile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl PackageManager {
    fn of(directory: &Path) -> Option<PackageManager> {
        [
            ("pnpm-lock.yaml", PackageManager::Pnpm),
            ("yarn.lock", PackageManager::Yarn),
            ("bun.lock", PackageManager::Bun),
            ("bun.lockb", PackageManager::Bun),
            ("package-lock.json", PackageManager::Npm),
        ]
        .into_iter()
        .find_map(|(lockfile, manager)| directory.join(lockfile).is_file().then_some(manager))
    }

    pub fn command(self) -> &'static str {
        match self {
            PackageManager::Npm => "npm",
            PackageManager::Pnpm => "pnpm",
            PackageManager::Yarn => "yarn",
            PackageManager::Bun => "bun",
        }
    }

    /// How to add a dev dependency, for messages.
    fn add_dev(self, package: &str) -> String {
        match self {
            PackageManager::Npm => format!("npm install --save-dev {package}"),
            PackageManager::Pnpm => format!("pnpm add --save-dev {package}"),
            PackageManager::Yarn => format!("yarn add --dev {package}"),
            PackageManager::Bun => format!("bun add --dev {package}"),
        }
    }
}

/// A project's Node setup: its package manager and the folders its tools are installed in.
#[derive(Debug)]
pub struct Environment {
    pub manager: PackageManager,
    /// `node_modules/.bin` folders, nearest first.
    bins: Vec<PathBuf>,
}

impl Environment {
    /// The setup of the build at `build_root`, in `project`. The lockfile may sit above the
    /// build root, in a workspace's root; with none, npm.
    pub fn find(project: &Project, build_root: &Path) -> Environment {
        let folders: Vec<&Path> = build_root
            .ancestors()
            .take(ANCESTORS_MAX)
            .take_while(|folder| folder.starts_with(&project.root))
            .collect();
        let manager = folders
            .iter()
            .find_map(|folder| PackageManager::of(folder))
            .unwrap_or(PackageManager::Npm);
        let bins = folders
            .iter()
            .map(|folder| folder.join("node_modules").join(".bin"))
            .filter(|bin| bin.is_dir())
            .collect();
        Environment { manager, bins }
    }

    /// The path of a tool: installed in the project, else on `PATH`.
    fn tool(&self, name: &str, package: &str) -> Result<String, String> {
        let installed = self
            .bins
            .iter()
            .map(|bin| bin.join(name))
            .find(|path| path.is_file());
        if let Some(path) = installed {
            return Ok(path.to_string_lossy().into_owned());
        }
        if on_path(name) {
            return Ok(name.to_owned());
        }
        Err(format!(
            "{name} isn't installed: add it with `{}`",
            self.manager.add_dev(package)
        ))
    }

    /// The argv for the project's `test` script.
    pub fn test_command(&self, build_root: &Path) -> Result<Vec<String>, String> {
        test_script(build_root)?;
        let manager = self.manager.command().to_owned();
        // `bun test` is Bun's own runner; `bun run test` is the script.
        Ok(match self.manager {
            PackageManager::Bun => vec![manager, "run".into(), "test".into()],
            PackageManager::Npm | PackageManager::Pnpm | PackageManager::Yarn => {
                vec![manager, "test".into()]
            }
        })
    }
}

/// The text of the project's `test` script.
fn test_script(build_root: &Path) -> Result<String, String> {
    let manifest = std::fs::read_to_string(build_root.join("package.json"))
        .map_err(|error| format!("package.json: {error}"))?;
    let manifest: serde_json::Value =
        serde_json::from_str(&manifest).map_err(|error| format!("package.json: {error}"))?;
    manifest["scripts"]["test"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "package.json has no `test` script: add one that runs the tests".into())
}

/// Whether a source holds a fuzz test: a `test`, `it` or `describe` whose name starts with
/// `fuzz`.
fn has_fuzz_test(text: &str) -> bool {
    ["test(", "it(", "describe("].iter().any(|call| {
        ["\"fuzz", "'fuzz", "`fuzz"]
            .iter()
            .any(|name| text.contains(&format!("{call}{name}")))
    })
}

/// The fuzz run for a build whose sources are `sources`: the `test` script, narrowed to the
/// tests named `fuzz…` when guardian knows the runner (node:test, Vitest, Jest), else whole.
/// `fuzz::run` passes `FUZZ_RUNS`. None when there are no fuzz tests or no `test` script.
pub fn fuzz_commands(build_root: &Path, sources: &[String]) -> Vec<crate::languages::FuzzCommand> {
    if !sources.iter().any(|text| has_fuzz_test(text)) {
        return Vec::new();
    }
    let project = Project::containing(build_root);
    let environment = Environment::find(&project, build_root);
    let (Ok(mut argv), Ok(script)) = (
        environment.test_command(build_root),
        test_script(build_root),
    ) else {
        return Vec::new();
    };
    let filter: &[&str] = if script.contains("vitest") || script.contains("jest") {
        &["-t", "^fuzz"]
    } else if script.contains("--test") {
        &["--test-name-pattern=^fuzz"]
    } else {
        &[]
    };
    if !filter.is_empty() {
        // npm passes arguments to a script only after `--`.
        if environment.manager == PackageManager::Npm {
            argv.push("--".to_owned());
        }
        argv.extend(filter.iter().map(|&part| part.to_owned()));
    }
    vec![crate::languages::FuzzCommand {
        name: String::new(),
        argv,
    }]
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| directory.join(name).is_file())
    })
}

/// The environment the tests run in: deprecations throw, on top of the user's own options.
pub fn test_environment() -> Vec<(String, String)> {
    let existing = std::env::var("NODE_OPTIONS").unwrap_or_default();
    let options = format!("{existing} --throw-deprecation").trim().to_owned();
    vec![("NODE_OPTIONS".to_owned(), options)]
}

fn lint_settings(registry: &Registry) -> Result<&LintSettings, String> {
    registry
        .language(Language::TypeScript)
        .lints
        .as_ref()
        .ok_or_else(|| "the registry has no oxlint settings for TypeScript".to_owned())
}

fn type_settings(registry: &Registry) -> Result<&TypeSettings, String> {
    registry
        .language(Language::TypeScript)
        .types
        .as_ref()
        .ok_or_else(|| "the registry has no tsc settings for TypeScript".to_owned())
}

/// The build's TypeScript and JavaScript files, relative to its root: the files guardian
/// lints, so git's ignores and build outputs are left out.
pub fn sources(project: &Project, build_root: &Path) -> Result<Vec<String>, String> {
    let relative = project
        .relative(build_root)
        .ok_or("the build root is outside the project")?;
    let found = project.sources(std::slice::from_ref(&relative))?;
    let prefix = if relative == "." {
        String::new()
    } else {
        format!("{relative}/")
    };
    Ok(found
        .into_iter()
        .filter(|path| crate::languages::detect(path) == Some(Language::TypeScript))
        .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
        .collect())
}

/// oxlint's configuration, from the registry: the categories and rules that fail the check
/// as errors, advice as warnings, and the rules turned off. Also what `guardian init` writes.
pub fn oxlint_config(registry: &Registry) -> Result<serde_json::Value, String> {
    let lints = lint_settings(registry)?;
    let is_category = |name: &str| !name.contains('/');
    let mut categories = serde_json::Map::new();
    let mut rules = serde_json::Map::new();
    for name in lints.warn.iter().chain(&lints.deny) {
        let target = if is_category(name) {
            &mut categories
        } else {
            &mut rules
        };
        target.insert(name.clone(), "error".into());
    }
    for name in &lints.advice {
        rules.insert(name.clone(), "warn".into());
    }
    for name in &lints.allow {
        rules.insert(name.clone(), "off".into());
    }
    let mut config = serde_json::Map::new();
    config.insert("categories".into(), categories.into());
    config.insert("rules".into(), rules.into());
    for (key, value) in &lints.config {
        let value = serde_json::to_value(value).map_err(|error| error.to_string())?;
        if key != "options" {
            config.insert(key.clone(), value);
            continue;
        }
        let options = value
            .as_object()
            .ok_or("oxlint's `options` isn't a table")?;
        let configured = config
            .get_mut("rules")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("oxlint's config has no rules")?;
        for (rule, option) in options {
            let level = configured
                .get(rule)
                .cloned()
                .unwrap_or_else(|| "error".into());
            configured.insert(rule.clone(), serde_json::json!([level, option]));
        }
    }
    Ok(config.into())
}

/// JSON as a new project's files hold it: indented with tabs, as oxfmt writes it, and ending
/// in a newline.
pub fn json_text(value: &serde_json::Value) -> Result<String, String> {
    use serde::Serialize;
    let mut bytes = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, formatter);
    value
        .serialize(&mut serializer)
        .map_err(|error| error.to_string())?;
    let mut text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text)
}

/// A new project's `tsconfig.json`: `template` with the flags `check` passes tsc written in
/// as compiler options, in place of its `"FLAGS": true` marker.
pub fn tsconfig(registry: &Registry, template: &str) -> Result<String, String> {
    let settings = type_settings(registry)?;
    let mut config: serde_json::Value =
        serde_json::from_str(template).map_err(|error| format!("tsconfig template: {error}"))?;
    let options = config["compilerOptions"]
        .as_object_mut()
        .ok_or("the tsconfig template has no compilerOptions")?;
    options.remove("FLAGS");
    for flag in &settings.flags {
        options.insert(flag.trim_start_matches('-').to_owned(), true.into());
    }
    json_text(&config)
}

/// oxfmt's configuration: lines as long as R11 allows, indented with tabs as wide as R11
/// counts them.
pub fn oxfmt_config(registry: &Registry) -> serde_json::Value {
    serde_json::json!({
        "printWidth": registry.limits.line_columns_max,
        "useTabs": true,
        "tabWidth": registry.limits.tab_columns,
    })
}

fn write_config(project: &Project, relative: &str, text: &str) -> Result<PathBuf, String> {
    let path = project.root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

/// The argv for `oxfmt --check` on `files`: the project's oxfmt configuration if it has one,
/// else guardian's.
pub fn format_command(
    registry: &Registry,
    environment: &Environment,
    project: &Project,
    build_root: &Path,
    files: &[String],
) -> Result<Vec<String>, String> {
    let mut argv = vec![environment.tool("oxfmt", "oxfmt")?, "--check".to_owned()];
    let has_own_config = OXFMT_OWN_CONFIGS
        .iter()
        .any(|name| build_root.join(name).is_file());
    if !has_own_config {
        let text = oxfmt_config(registry).to_string();
        let path = write_config(project, OXFMT_CONFIG, &text)?;
        argv.extend(["-c".to_owned(), path.to_string_lossy().into_owned()]);
    }
    argv.push("--".to_owned());
    argv.extend(files.iter().cloned());
    Ok(argv)
}

/// Runs oxlint with `--type-aware` and guardian's configuration on `files`, and returns its
/// findings by project-relative path. An error means oxlint itself couldn't run.
pub fn oxlint(
    registry: &Registry,
    environment: &Environment,
    project: &Project,
    build_root: &Path,
    files: &[String],
) -> Result<Vec<FileFindings>, String> {
    let lints = lint_settings(registry)?;
    let program = environment.tool("oxlint", "oxlint oxlint-tsgolint")?;
    let config = oxlint_config(registry)?;
    let config_text = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    let config_path = write_config(project, OXLINT_CONFIG, &config_text)?;
    let output = Command::new(&program)
        .args([
            "--type-aware",
            "--disable-nested-config",
            "-f",
            "json",
            "-c",
        ])
        .arg(&config_path)
        .arg("--")
        .args(files)
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let found = parse_oxlint(&stdout, lints).map_err(|reason| {
        // oxlint reports a setup problem, such as a missing tsgolint, as plain text.
        let stderr = String::from_utf8_lossy(&output.stderr);
        format!(
            "oxlint failed ({reason}):\n{}{}",
            stdout.trim_end(),
            stderr.trim_end()
        )
    })?;
    Ok(crate::report::group(project, build_root, found))
}

/// Reads oxlint's JSON report.
pub fn parse_oxlint(stdout: &str, lints: &LintSettings) -> Result<Vec<Located>, String> {
    let value: serde_json::Value =
        serde_json::from_str(stdout).map_err(|error| format!("its output: {error}"))?;
    let diagnostics = value["diagnostics"]
        .as_array()
        .ok_or("its output has no diagnostics list")?;
    Ok(diagnostics
        .iter()
        .filter_map(|diagnostic| {
            let file = diagnostic["filename"].as_str()?;
            let span = &diagnostic["labels"][0]["span"];
            let line = span["line"]
                .as_u64()
                .and_then(|line| usize::try_from(line).ok());
            let column = span["column"]
                .as_u64()
                .and_then(|column| usize::try_from(column).ok());
            let rule = diagnostic["code"].as_str().map(rule_name);
            let id = rule
                .as_deref()
                .map_or("R10", |rule| id_for_rule(rule, &lints.ids));
            let text = diagnostic["message"].as_str()?;
            let shown = match &rule {
                Some(rule) => format!("{text} ({rule})"),
                None => text.to_owned(),
            };
            let finding = Finding::at(
                id,
                line.unwrap_or(1).max(1),
                column.unwrap_or(1).max(1),
                shown,
            );
            Some((file.to_owned(), finding))
        })
        .collect())
}

/// oxlint's `typescript(no-floating-promises)` as the config writes it:
/// `typescript/no-floating-promises`.
fn rule_name(code: &str) -> String {
    match code.split_once('(') {
        Some((scope, rest)) => format!("{scope}/{}", rest.trim_end_matches(')')),
        None => code.to_owned(),
    }
}

/// The ID for a rule: the `ids` key that is the longest prefix of it, else R10.
fn id_for_rule(rule: &str, ids: &std::collections::BTreeMap<String, String>) -> &'static str {
    ids.iter()
        .filter(|(prefix, _)| rule.starts_with(prefix.as_str()))
        .max_by_key(|(prefix, _)| prefix.len())
        .and_then(|(_, id)| crate::registry::interned(id))
        .unwrap_or("R10")
}

/// Whether the build type-checks: it has a `tsconfig.json`.
pub fn has_tsconfig(build_root: &Path) -> bool {
    build_root.join("tsconfig.json").is_file()
}

/// Runs `tsc --noEmit` on the project's `tsconfig.json` with guardian's flags, and returns
/// its errors by project-relative path. An error means tsc itself couldn't run.
pub fn tsc(
    registry: &Registry,
    environment: &Environment,
    project: &Project,
    build_root: &Path,
) -> Result<Vec<FileFindings>, String> {
    let settings = type_settings(registry)?;
    let program = environment.tool("tsc", "typescript")?;
    let output = Command::new(&program)
        .args(["--noEmit", "--pretty", "false", "-p", "tsconfig.json"])
        .args(&settings.flags)
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let found = parse_tsc(&stdout, settings);
    if found.is_empty() && !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "tsc failed:\n{}{}",
            stdout.trim_end(),
            stderr.trim_end()
        ));
    }
    Ok(crate::report::group(project, build_root, found))
}

/// Reads tsc's `path(line,column): error TS1234: message` lines. A line without a place
/// (a configuration error) is reported on the first line of `tsconfig.json`.
pub fn parse_tsc(stdout: &str, settings: &TypeSettings) -> Vec<Located> {
    stdout
        .lines()
        .filter_map(|line| {
            // A configuration error has no place: `error TS5083: ...`.
            let (place, rest) = match line.strip_prefix("error ") {
                Some(rest) => ("", rest),
                None => line.split_once(": error ")?,
            };
            let (code, message) = rest.split_once(": ")?;
            let (file, line_number, column) =
                tsc_place(place).unwrap_or_else(|| ("tsconfig.json".to_owned(), 1, 1));
            let id = settings
                .ids
                .get(code)
                .map_or(settings.default.as_str(), String::as_str);
            let id = crate::registry::interned(id).unwrap_or("R16");
            let finding = Finding::at(id, line_number, column, format!("{message} ({code})"));
            Some((file, finding))
        })
        .collect()
}

/// `src/a.ts(3,5)` as its path, line and column.
fn tsc_place(place: &str) -> Option<(String, usize, usize)> {
    let (file, position) = place.strip_suffix(')')?.rsplit_once('(')?;
    let (line, column) = position.split_once(',')?;
    Some((
        file.to_owned(),
        line.parse::<usize>().ok()?.max(1),
        column.parse::<usize>().ok()?.max(1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_come_from_the_workspace() {
        let dir = crate::testing::TempDir::new("node-tools");
        dir.write("pnpm-lock.yaml", "");
        dir.write("node_modules/.bin/oxlint", "");
        dir.write("node_modules/.bin/tsc", "");
        dir.write("packages/a/node_modules/.bin/tsc", "");
        dir.write(
            "packages/a/package.json",
            "{\"scripts\": {\"test\": \"vitest\"}}",
        );
        dir.write("packages/b/package.json", "{\"name\": \"b\"}");
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        let a = dir.path().join("packages/a");
        let environment = Environment::find(&project, &a);
        assert_eq!(environment.manager, PackageManager::Pnpm);
        let tsc = environment.tool("tsc", "typescript").expect("installed");
        assert!(tsc.ends_with("packages/a/node_modules/.bin/tsc"));
        let oxlint = environment.tool("oxlint", "oxlint").expect("installed");
        assert_eq!(
            Path::new(&oxlint),
            dir.path().join("node_modules/.bin/oxlint")
        );
        let missing = environment.tool("guardian-no-such-tool", "nothing");
        assert!(missing.is_err_and(|reason| reason.contains("pnpm add --save-dev nothing")));
        assert_eq!(
            environment.test_command(&a).expect("a script"),
            ["pnpm", "test"]
        );
        let b = dir.path().join("packages/b");
        let reason = environment.test_command(&b).expect_err("no script");
        assert!(reason.contains("no `test` script"));
    }

    #[test]
    fn tsconfig_takes_the_registry_flags() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let template =
            "{\"compilerOptions\": {\"noEmit\": true, \"FLAGS\": true}, \"include\": [\"src\"]}";
        let text = tsconfig(&registry, template).expect("renders");
        let config: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let options = &config["compilerOptions"];
        assert_eq!(options["strict"], true);
        assert_eq!(options["noUncheckedIndexedAccess"], true);
        assert_eq!(options["noEmit"], true);
        assert!(options.get("FLAGS").is_none());
        assert_eq!(config["include"][0], "src");
    }

    #[test]
    fn oxlint_output_is_read() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let lints = lint_settings(&registry).expect("settings");
        let stdout = r#"{ "diagnostics": [
            {"message": "Promises must be awaited", "code": "typescript(no-floating-promises)", "severity": "error", "filename": "src/a.ts", "labels": [{"span": {"offset": 1, "length": 2, "line": 12, "column": 5}}]},
            {"message": "Unexpected any", "code": "typescript(no-unsafe-call)", "severity": "error", "filename": "src/a.ts", "labels": [{"span": {"line": 3, "column": 1}}]},
            {"message": "Something new", "code": "unicorn(no-thing)", "severity": "error", "filename": "src/b.ts", "labels": []}
        ], "number_of_files": 2 }"#;
        let found = parse_oxlint(stdout, lints).expect("parses");
        let ids: Vec<(&str, usize, &str)> = found
            .iter()
            .map(|(file, finding)| (file.as_str(), finding.line, finding.id))
            .collect();
        assert_eq!(
            ids,
            [
                ("src/a.ts", 12, "R7"),
                ("src/a.ts", 3, "R9"),
                ("src/b.ts", 1, "R10")
            ]
        );
        assert!(
            found[0]
                .1
                .message
                .ends_with("(typescript/no-floating-promises)")
        );
    }

    #[test]
    fn tsc_output_is_read() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let settings = type_settings(&registry).expect("settings");
        let stdout = "src/index.ts(2,12): error TS2532: Object is possibly 'undefined'.\n\
                      src/a b.ts(7,1): error TS2322: Type 'string' is not assignable to type 'number'.\n\
                      error TS5083: Cannot read file 'base.json'.\n\
                      \x20 a continuation line\n";
        let found = parse_tsc(stdout, settings);
        let ids: Vec<(&str, usize, usize, &str)> = found
            .iter()
            .map(|(file, finding)| (file.as_str(), finding.line, finding.column, finding.id))
            .collect();
        assert_eq!(
            ids,
            [
                ("src/index.ts", 2, 12, "R22"),
                ("src/a b.ts", 7, 1, "R16"),
                ("tsconfig.json", 1, 1, "R16"),
            ]
        );
    }

    #[test]
    fn oxlint_config_comes_from_the_registry() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let config = oxlint_config(&registry).expect("renders");
        assert_eq!(config["categories"]["correctness"], "error");
        assert_eq!(config["rules"]["typescript/no-explicit-any"], "error");
        assert_eq!(config["rules"]["eslint/no-console"], "warn");
        let floating = &config["rules"]["typescript/no-floating-promises"];
        assert_eq!(floating[0], "error");
        assert_eq!(
            floating[1]["allowForKnownSafeCalls"][0]["package"],
            "node:test"
        );
    }
}
