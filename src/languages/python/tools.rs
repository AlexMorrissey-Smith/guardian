//! The Python tools `guardian check` runs: Ruff, `ruff format`, mypy and the tests. They run
//! from the project's own environment, so they see its dependencies: `.venv` (made by
//! `uv sync` when the project has a `uv.lock` and no `.venv` yet), else the `python3` on
//! `PATH`. A tool the environment lacks is taken from `PATH`, then from `uv tool run`.
//! A tool guardian can't find fails the check: a missing check is not a clean one.
//!
//! Ruff and mypy honour `# noqa: <code>` and `# type: ignore[<code>]` themselves, so
//! `# <ID> exception:` comments don't waive their findings; `lint` checks that each
//! suppression names its code and carries such a comment.

use crate::finding::Finding;
use crate::project::Project;
use crate::registry::{Language, LintSettings, Registry, TypeSettings};
use crate::report::{FileFindings, Located};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where guardian keeps Ruff's and mypy's caches, inside the project's `.guardian`.
const RUFF_CACHE: &str = ".guardian/ruff-cache";
const MYPY_CACHE: &str = ".guardian/mypy-cache";
/// The virtual environments guardian looks for, in order.
const ENVIRONMENTS: [&str; 2] = [".venv", "venv"];
/// pytest's and unittest's exit status when they found no tests.
const NO_TESTS: i32 = 5;

/// The project's Python: the interpreter its tests and type checks run under.
#[derive(Debug)]
pub struct Environment {
    pub python: PathBuf,
    /// The environment's `bin` folder, for tools installed into it.
    bin: Option<PathBuf>,
}

impl Environment {
    /// Finds the project's environment, making it with `uv sync` when the project uses uv
    /// and has none yet.
    pub fn find(build_root: &Path) -> Result<Environment, String> {
        if let Some(found) = existing(build_root) {
            return Ok(found);
        }
        if build_root.join("uv.lock").is_file() && on_path("uv") {
            eprintln!("guardian: uv sync --frozen");
            let output = Command::new("uv")
                .args(["sync", "--frozen"])
                .current_dir(build_root)
                .output()
                .map_err(|error| format!("uv sync: {error}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!("uv sync --frozen failed:\n{}", stderr.trim_end()));
            }
            return existing(build_root).ok_or_else(|| "uv sync made no .venv".to_owned());
        }
        if on_path("python3") {
            return Ok(Environment {
                python: PathBuf::from("python3"),
                bin: None,
            });
        }
        Err("no Python: no .venv, no uv.lock, and no python3 on PATH".to_owned())
    }

    /// Whether the environment can import `module`.
    pub fn has_module(&self, module: &str) -> bool {
        assert!(module.chars().all(|c| c.is_alphanumeric() || c == '_'));
        let probe = format!(
            "import importlib.util, sys; sys.exit(importlib.util.find_spec('{module}') is None)"
        );
        Command::new(&self.python)
            .args(["-c", &probe])
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// The argv that runs a standalone tool: from the environment, `PATH` or `uv tool run`.
    fn tool(&self, name: &str) -> Option<Vec<String>> {
        let installed = self.bin.as_ref().map(|bin| bin.join(name));
        if let Some(path) = installed.filter(|path| path.is_file()) {
            return Some(vec![path.to_string_lossy().into_owned()]);
        }
        if on_path(name) {
            return Some(vec![name.to_owned()]);
        }
        on_path("uv").then(|| vec!["uv".into(), "tool".into(), "run".into(), name.to_owned()])
    }

    fn python_text(&self) -> String {
        self.python.to_string_lossy().into_owned()
    }

    /// The argv for the tests: pytest when the environment has it, else unittest, both under
    /// development mode with every warning an error.
    pub fn test_command(&self) -> Vec<String> {
        let runner: &[&str] = if self.has_module("pytest") {
            &["-m", "pytest", "-q"]
        } else {
            &["-m", "unittest", "discover"]
        };
        let mut argv = vec![self.python_text()];
        argv.extend(["-X", "dev", "-W", "error"].map(str::to_owned));
        argv.extend(runner.iter().map(|&part| part.to_owned()));
        argv
    }
}

/// `.venv` or `venv` in the build root, when it has an interpreter.
fn existing(build_root: &Path) -> Option<Environment> {
    ENVIRONMENTS.iter().find_map(|name| {
        let root = build_root.join(name);
        let (bin, python) = if cfg!(windows) {
            (
                root.join("Scripts"),
                root.join("Scripts").join("python.exe"),
            )
        } else {
            (root.join("bin"), root.join("bin").join("python"))
        };
        python.is_file().then_some(Environment {
            python,
            bin: Some(bin),
        })
    })
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| directory.join(name).is_file())
    })
}

/// The fuzz run for a build whose sources are `sources`: its `test_fuzz_*` tests, through
/// the same runner as the other tests. `fuzz::run` passes `FUZZ_RUNS`. None when there are no
/// fuzz tests, or no Python to run them (the test step has failed already).
pub fn fuzz_commands(build_root: &Path, sources: &[String]) -> Vec<crate::languages::FuzzCommand> {
    if !sources.iter().any(|text| text.contains("def test_fuzz_")) {
        return Vec::new();
    }
    let Ok(environment) = Environment::find(build_root) else {
        return Vec::new();
    };
    let mut argv = environment.test_command();
    argv.extend(["-k".to_owned(), "fuzz".to_owned()]);
    vec![crate::languages::FuzzCommand {
        name: String::new(),
        argv,
    }]
}

/// Whether the tests ran and passed. pytest and unittest both exit with 5 when they found
/// no tests, which passes, as `cargo test` with none does.
pub fn tests_passed(status: Option<i32>) -> bool {
    matches!(status, Some(0 | NO_TESTS))
}

/// Whether the project configures Ruff itself, in which case its settings replace guardian's
/// `config` (the rule selection still comes from guardian).
fn has_own_ruff_config(build_root: &Path) -> bool {
    build_root.join("ruff.toml").is_file()
        || build_root.join(".ruff.toml").is_file()
        || pyproject_has(build_root, "[tool.ruff")
}

fn pyproject_has(build_root: &Path, table: &str) -> bool {
    std::fs::read_to_string(build_root.join("pyproject.toml")).is_ok_and(|text| {
        text.lines()
            .any(|line| line.trim_start().starts_with(table))
    })
}

/// guardian's Ruff settings as `--config` options, when the project has none of its own.
/// `--isolated` keeps a user's own Ruff configuration (`~/.config/ruff`) out, so the check
/// gives the same answer on every machine.
fn ruff_config(build_root: &Path, lints: &LintSettings) -> Vec<String> {
    if has_own_ruff_config(build_root) {
        return Vec::new();
    }
    let mut options = vec!["--isolated".to_owned()];
    for (key, value) in &lints.config {
        options.extend(["--config".to_owned(), format!("{key} = {value}")]);
    }
    options
}

fn ruff_settings(registry: &Registry) -> Result<&LintSettings, String> {
    registry
        .language(Language::Python)
        .lints
        .as_ref()
        .ok_or_else(|| "the registry has no Ruff settings for Python".to_owned())
}

/// The `[tool.ruff]` and `[tool.mypy]` tables for a new project's pyproject.toml: the rule
/// selection and settings `check` passes itself, so Ruff, mypy and editors report the same.
/// Advice codes stay out: they are suggestions, which `check` reports without failing.
pub fn pyproject_tools(registry: &Registry) -> Result<String, String> {
    let lints = ruff_settings(registry)?;
    let types = registry
        .language(Language::Python)
        .types
        .as_ref()
        .ok_or("the registry has no mypy settings for Python")?;
    let mut ruff = toml::Table::new();
    for (key, value) in &lints.config {
        insert_dotted(&mut ruff, key, value.clone())?;
    }
    let codes = |codes: &[String]| {
        toml::Value::Array(codes.iter().cloned().map(toml::Value::String).collect())
    };
    insert_dotted(&mut ruff, "lint.select", codes(&lints.warn))?;
    insert_dotted(&mut ruff, "lint.ignore", codes(&lints.allow))?;
    let mut mypy = toml::Table::new();
    for flag in &types.flags {
        let flag = flag.trim_start_matches('-');
        match flag.split_once('=') {
            Some((name, value)) => {
                let entry = mypy
                    .entry(name.replace('-', "_"))
                    .or_insert_with(|| toml::Value::Array(Vec::new()));
                if let toml::Value::Array(values) = entry {
                    values.push(toml::Value::String(value.to_owned()));
                }
            }
            None => {
                mypy.insert(flag.replace('-', "_"), toml::Value::Boolean(true));
            }
        }
    }
    mypy.insert(
        "files".to_owned(),
        codes(&["src".to_owned(), "tests".to_owned()]),
    );
    let mut tool = toml::Table::new();
    tool.insert("ruff".to_owned(), toml::Value::Table(ruff));
    tool.insert("mypy".to_owned(), toml::Value::Table(mypy));
    let mut root = toml::Table::new();
    root.insert("tool".to_owned(), toml::Value::Table(tool));
    let text = toml::to_string(&root).map_err(|error| format!("pyproject.toml: {error}"))?;
    Ok(format!(
        "# The rules Ruff and mypy check, from guardian's registry. `guardian check` passes the same\n\
         # rule selection itself, and fails on any finding. To waive one, write\n\
         # `# noqa: <code>  # <ID> exception: <why>` or `# type: ignore[<code>]  # <ID> exception: <why>`.\n\
         {text}"
    ))
}

/// Sets `a.b.c` in `table`, making the tables on the way.
fn insert_dotted(table: &mut toml::Table, key: &str, value: toml::Value) -> Result<(), String> {
    let mut parts: Vec<&str> = key.split('.').collect();
    let last = parts.pop().ok_or("an empty key")?;
    let mut current = table;
    for part in parts {
        let entry = current
            .entry(part.to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        current = entry
            .as_table_mut()
            .ok_or_else(|| format!("`{key}`: `{part}` is not a table"))?;
    }
    current.insert(last.to_owned(), value);
    Ok(())
}

/// The argv for `ruff format --check`, with guardian's line length unless the project
/// configures Ruff itself.
pub fn format_command(
    registry: &Registry,
    environment: &Environment,
    build_root: &Path,
) -> Result<Vec<String>, String> {
    let lints = ruff_settings(registry)?;
    let mut argv = environment
        .tool("ruff")
        .ok_or("ruff isn't installed: add it with `uv add --dev ruff`")?;
    argv.extend(["format", "--check", "--cache-dir", RUFF_CACHE].map(str::to_owned));
    if !has_own_ruff_config(build_root) {
        argv.push("--isolated".to_owned());
        // The settings the formatter reads: line length, indentation and `format.*`.
        let formatting = lints
            .config
            .iter()
            .filter(|(key, _)| !key.starts_with("lint."));
        for (key, value) in formatting {
            argv.extend(["--config".to_owned(), format!("{key} = {value}")]);
        }
    }
    argv.push(".".to_owned());
    Ok(argv)
}

/// Runs `ruff check` with guardian's rule selection, and returns its findings by
/// project-relative path. An error means Ruff itself couldn't run.
pub fn ruff(
    registry: &Registry,
    environment: &Environment,
    project: &Project,
    build_root: &Path,
) -> Result<Vec<FileFindings>, String> {
    let lints = ruff_settings(registry)?;
    let argv = environment
        .tool("ruff")
        .ok_or("ruff isn't installed: add it with `uv add --dev ruff`")?;
    let selected: Vec<&str> = lints
        .warn
        .iter()
        .chain(&lints.advice)
        .map(String::as_str)
        .collect();
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .args([
            "check",
            "--output-format=json",
            "--no-fix",
            "--cache-dir",
            RUFF_CACHE,
        ])
        .args(["--select", &selected.join(",")])
        .args(["--ignore", &lints.allow.join(",")])
        .args(ruff_config(build_root, lints))
        .arg(".")
        .current_dir(build_root);
    let output = command
        .output()
        .map_err(|error| format!("{}: {error}", argv[0]))?;
    // Ruff exits 1 when it found something and 2 when it couldn't run.
    if output.status.code() == Some(2) || output.status.code().is_none() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ruff check failed:\n{}", stderr.trim_end()));
    }
    let found = parse_ruff(&String::from_utf8_lossy(&output.stdout), lints)?;
    Ok(crate::report::group(project, build_root, found))
}

/// Reads Ruff's JSON array of diagnostics.
pub fn parse_ruff(stdout: &str, lints: &LintSettings) -> Result<Vec<Located>, String> {
    let value: serde_json::Value =
        serde_json::from_str(stdout).map_err(|error| format!("ruff's output: {error}"))?;
    let diagnostics = value.as_array().ok_or("ruff's output isn't a list")?;
    Ok(diagnostics
        .iter()
        .filter_map(|diagnostic| {
            let file = diagnostic["filename"].as_str()?;
            let line = usize::try_from(diagnostic["location"]["row"].as_u64()?).ok()?;
            let column = usize::try_from(diagnostic["location"]["column"].as_u64()?).ok()?;
            // A syntax error has no code.
            let code = diagnostic["code"].as_str();
            let id = code.map_or("R10", |code| id_for_code(code, &lints.ids));
            let text = diagnostic["message"].as_str()?;
            let shown = match code {
                Some(code) => format!("{text} ({code})"),
                None => text.to_owned(),
            };
            Some((
                file.to_owned(),
                Finding::at(id, line.max(1), column.max(1), shown),
            ))
        })
        .collect())
}

/// The ID for a Ruff code: the `ids` key that is the longest prefix of it, else R10.
fn id_for_code(code: &str, ids: &std::collections::BTreeMap<String, String>) -> &'static str {
    ids.iter()
        .filter(|(prefix, _)| code.starts_with(prefix.as_str()))
        .max_by_key(|(prefix, _)| prefix.len())
        .and_then(|(_, id)| crate::registry::interned(id))
        .unwrap_or("R10")
}

/// Runs mypy with guardian's flags on the project's Python, and returns its errors by
/// project-relative path. An error means mypy itself couldn't run.
pub fn mypy(
    registry: &Registry,
    environment: &Environment,
    project: &Project,
    build_root: &Path,
) -> Result<Vec<FileFindings>, String> {
    let settings = registry
        .language(Language::Python)
        .types
        .as_ref()
        .ok_or("the registry has no mypy settings for Python")?;
    let mut argv = if environment.has_module("mypy") {
        vec![environment.python_text(), "-m".into(), "mypy".into()]
    } else {
        // A mypy from outside the environment reads its packages through the interpreter.
        let mut argv = environment
            .tool("mypy")
            .ok_or("mypy isn't installed: add it with `uv add --dev mypy`")?;
        argv.extend(["--python-executable".to_owned(), environment.python_text()]);
        argv
    };
    argv.extend(settings.flags.iter().cloned());
    argv.extend(
        [
            "--cache-dir",
            MYPY_CACHE,
            "--show-column-numbers",
            "--show-error-codes",
            "--no-error-summary",
            "--no-pretty",
            "--no-color-output",
        ]
        .map(str::to_owned),
    );
    argv.extend(mypy_targets(project, build_root)?);
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("{}: {error}", argv[0]))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let found = parse_mypy(&stdout, settings);
    // mypy exits 1 when it found errors and 2 when it couldn't run.
    if found.is_empty() && !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "mypy failed:\n{}{}",
            stdout.trim_end(),
            stderr.trim_end()
        ));
    }
    Ok(crate::report::group(project, build_root, found))
}

/// What mypy checks: nothing named when the project's own configuration says (`files`);
/// else each top-level file and folder holding the project's Python, so virtual
/// environments and other generated folders stay out.
fn mypy_targets(project: &Project, build_root: &Path) -> Result<Vec<String>, String> {
    let configured = build_root.join("mypy.ini").is_file()
        || build_root.join(".mypy.ini").is_file()
        || mypy_files_configured(build_root);
    if configured {
        return Ok(Vec::new());
    }
    let targets: BTreeSet<String> = build_sources(project, build_root)?
        .iter()
        .filter_map(|path| path.split('/').next())
        .map(str::to_owned)
        .collect();
    if targets.is_empty() {
        return Err("no Python files for mypy to check".to_owned());
    }
    Ok(targets.into_iter().collect())
}

/// The project's Python files under the build root, relative to it. Generated folders
/// (virtual environments, caches) and git-ignored files are left out.
pub fn build_sources(project: &Project, build_root: &Path) -> Result<Vec<String>, String> {
    let build = project
        .relative(build_root)
        .ok_or("the build root is outside the project")?;
    let (pathspec, prefix) = if build == "." {
        ("*.py".to_owned(), String::new())
    } else {
        (format!("{build}/*.py"), format!("{build}/"))
    };
    Ok(project
        .sources(&[pathspec])?
        .iter()
        .filter_map(|path| path.strip_prefix(&prefix))
        .map(str::to_owned)
        .collect())
}

/// Whether `[tool.mypy]` in pyproject.toml names the files to check.
fn mypy_files_configured(build_root: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(build_root.join("pyproject.toml")) else {
        return false;
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return false;
    };
    table
        .get("tool")
        .and_then(|tool| tool.get("mypy"))
        .is_some_and(|mypy| mypy.get("files").is_some() || mypy.get("packages").is_some())
}

/// Reads mypy's `path:line:column: error: message  [code]` lines. Notes are skipped.
pub fn parse_mypy(stdout: &str, settings: &TypeSettings) -> Vec<Located> {
    stdout
        .lines()
        .filter_map(|line| {
            let (location, rest) = line.split_once(": error: ")?;
            // `path:line:column`, or `path:line` for an error about a whole line. Read from
            // the right, so a Windows drive letter stays in the path.
            let (file, line_number, column) = mypy_location(location)?;
            let (text, code) = match rest.rsplit_once("  [") {
                Some((text, code)) => (text, code.strip_suffix(']')),
                None => (rest, None),
            };
            let id = code
                .and_then(|code| settings.ids.get(code))
                .unwrap_or(&settings.default);
            let id = crate::registry::interned(id).unwrap_or("R16");
            let shown = match code {
                Some(code) => format!("{text} [{code}]"),
                None => text.to_owned(),
            };
            Some((
                file.to_owned(),
                Finding::at(id, line_number.max(1), column.max(1), shown),
            ))
        })
        .collect()
}

fn mypy_location(location: &str) -> Option<(&str, usize, usize)> {
    let (before, last) = location.rsplit_once(':')?;
    let last = last.parse::<usize>().ok()?;
    match before.rsplit_once(':') {
        Some((file, line)) if !file.is_empty() && line.parse::<usize>().is_ok() => {
            Some((file, line.parse().ok()?, last))
        }
        _ => Some((before, last, 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    /// Ruff codes map to IDs by their longest matching prefix, and a code with none is R10.
    #[test]
    fn ruff_diagnostics_map_to_ids() {
        let registry = registry::load().expect("the shipped registry is valid");
        let lints = ruff_settings(&registry).expect("Ruff settings");
        let diagnostic = |code: Option<&str>, row: u32| {
            serde_json::json!({
                "code": code, "filename": "/project/src/a.py", "message": "m",
                "location": { "row": row, "column": 5 },
            })
        };
        let stdout = serde_json::Value::Array(vec![
            diagnostic(Some("ANN401"), 1),
            diagnostic(Some("ANN001"), 2),
            diagnostic(Some("BLE001"), 3),
            diagnostic(Some("T201"), 4),
            diagnostic(Some("F401"), 5),
            diagnostic(None, 6),
        ])
        .to_string();
        let found = parse_ruff(&stdout, lints).expect("parses");
        let ids: Vec<&str> = found.iter().map(|(_, finding)| finding.id).collect();
        assert_eq!(ids, ["R9", "R16", "R7", "S13", "R10", "R10"]);
        assert_eq!(found[0].1.message, "m (ANN401)");
    }

    /// mypy's error lines become findings; notes and summaries are skipped.
    #[test]
    fn mypy_errors_map_to_ids() {
        let registry = registry::load().expect("the shipped registry is valid");
        let settings = registry
            .languages
            .python
            .types
            .as_ref()
            .expect("mypy settings");
        let stdout = "\
src/a.py:3:5: error: Function is missing a type annotation  [no-untyped-def]
src/a.py:3:5: note: Use \"-> None\" if function does not return a value
C:\\project\\b.py:7:1: error: Unused \"type: ignore\" comment  [unused-ignore]
src/c.py:9:2: error: Something without a code
src/d.py:21: error: \"type: ignore\" comment without error code  [ignore-without-code]
Found 2 errors in 2 files
";
        let found = parse_mypy(stdout, settings);
        let summary: Vec<(&str, &str, usize)> = found
            .iter()
            .map(|(file, finding)| (file.as_str(), finding.id, finding.line))
            .collect();
        assert_eq!(
            summary,
            [
                ("src/a.py", "R16", 3),
                ("C:\\project\\b.py", "R10", 7),
                ("src/c.py", "R16", 9),
                ("src/d.py", "R10", 21)
            ]
        );
    }

    #[test]
    fn missing_tests_pass() {
        assert!(tests_passed(Some(0)));
        assert!(tests_passed(Some(NO_TESTS)));
        assert!(!tests_passed(Some(1)));
        assert!(!tests_passed(None));
    }
}
