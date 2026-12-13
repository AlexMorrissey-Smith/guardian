//! `cargo xtask tidy`: runs the checks in `lint.rs` over files, applies the baseline, and serves
//! the Claude Code hook.
//!
//!   tidy [--advice] [path...]     Lint; exit 1 on rule violations. Default paths: src tests tools.
//!   tidy --write-baseline [path...]  Record current counts in tidy-baseline.txt.
//!   tidy --changed[=ref] [path...]  Only lines changed since `ref` (default HEAD); no baseline.
//!   tidy --hook                   Claude Code `PostToolUse` hook; reads JSON on stdin. After an
//!                                 edit it lints that file; after a shell command, the lines
//!                                 changed since HEAD.
//!
//! `--advice` leaves out suggestions for files under `tools/` unless they are named.
//!
//! When tidy-baseline.txt exists, a file fails only when a rule's count rises above it.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: file and process plumbing; failures come back as `Failure` values.

use crate::Failure;
use crate::changed;
use crate::lint::{self, Check, Finding};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const BASELINE_PATH: &str = "tidy-baseline.txt";
const DEFAULT_PATHS: [&str; 3] = ["src", "tests", "tools"];
const DIRECTORIES_SKIPPED: [&str; 3] = ["target", ".git", "mutants.out"];
/// Bounds the directory walk (R2): more files than any project here will have.
const FILES_MAX: usize = 100_000;
const HOOK_INPUT_BYTES_MAX: u64 = 4 * 1024 * 1024;
/// The last report of the hook that runs after shell commands, so it doesn't repeat itself.
const BASH_HOOK_STATE_PATH: &str = "target/tidy-bash-hook.txt";

/// Allowed violation counts, keyed by (rule, path).
type Baseline = BTreeMap<(String, String), u32>;

#[derive(Debug)]
struct FileFindings {
    path: String,
    findings: Vec<Finding>,
    /// First and last line of each function, for `--changed`.
    function_lines: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Show {
    Rules,
    Suggestions,
}

#[derive(Debug, Default)]
struct Totals {
    shown: u32,
    /// Rules whose count fell below the baseline, which can then be lowered.
    improved: u32,
}

pub fn run(arguments: &[String]) -> Result<ExitCode, Failure> {
    let flag = arguments.first().map(String::as_str);
    if flag == Some("--hook") {
        return run_hook();
    }
    let is_advice = flag == Some("--advice");
    let is_write_baseline = flag == Some("--write-baseline");
    let changed_base = flag.and_then(|flag| match flag {
        "--changed" => Some("HEAD"),
        _ => flag.strip_prefix("--changed="),
    });
    let path_start = usize::from(is_advice || is_write_baseline || changed_base.is_some());
    let roots: Vec<&str> = match &arguments[path_start..] {
        [] => DEFAULT_PATHS.to_vec(),
        paths => paths.iter().map(String::as_str).collect(),
    };
    if is_write_baseline {
        return write_baseline(&lint_paths(&roots)?);
    }
    // New code meets every rule, even in an old file, so `--changed` ignores the baseline.
    let (files, baseline) = if let Some(base) = changed_base {
        (lint_changed(base, &roots)?, Baseline::new())
    } else {
        (lint_paths(&roots)?, read_baseline()?)
    };
    let mut output = String::new();
    let mut totals = Totals::default();
    for file in &files {
        let file_totals = render_file(&mut output, file, &baseline, Show::Rules);
        totals.shown += file_totals.shown;
        totals.improved += file_totals.improved;
        if is_advice && shows_suggestions(&file.path, &roots) {
            render_file(&mut output, file, &baseline, Show::Suggestions);
        }
    }
    eprint!("{output}");
    if totals.improved > 0 {
        eprintln!("tidy: counts fell below {BASELINE_PATH}; lock them in with --write-baseline.");
    }
    if totals.shown > 0 {
        eprintln!(
            "tidy: {} violation(s). Fix them, or add `// <ID> exception: <why>`.",
            totals.shown
        );
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// The template's own tools: their suggestions are noise in a project's advice, so they show
/// only when a file under `tools/` is named on the command line.
fn shows_suggestions(path: &str, named: &[&str]) -> bool {
    !path.starts_with("tools/") || named.contains(&path)
}

/// The files under `roots`, keeping only findings on lines changed since `base`.
fn lint_changed(base: &str, roots: &[&str]) -> Result<Vec<FileFindings>, Failure> {
    let changes = changed::read_changes(base)?;
    let mut files = lint_paths(roots)?;
    for file in &mut files {
        let findings = std::mem::take(&mut file.findings);
        let changed_file = changes.get(&file.path);
        file.findings = changed::keep_changed(findings, &file.function_lines, changed_file);
    }
    Ok(files)
}

fn lint_paths(roots: &[&str]) -> Result<Vec<FileFindings>, Failure> {
    let paths = collect_files(roots)?;
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let display = path.to_string_lossy().replace('\\', "/");
        files.push(lint_file(&path, display)?);
    }
    Ok(files)
}

fn lint_file(path: &Path, display: String) -> Result<FileFindings, Failure> {
    let source = std::fs::read_to_string(path)?;
    // tidy sees one file at a time, so it can't follow `#[cfg(test)] mod tests;` to its file.
    // Test modules in their own file are recognized by name instead.
    let file_name = display.rsplit('/').next().unwrap_or_default();
    let is_test_file = display.starts_with("tests/")
        || display.contains("/tests/")
        || file_name == "tests.rs"
        || file_name.ends_with("_tests.rs");
    let linted = lint::lint_file_source(&source, is_test_file).map_err(|error| Failure::Parse {
        path: display.clone(),
        line: error.span().start().line,
        message: error.to_string(),
    })?;
    Ok(FileFindings {
        path: display,
        findings: linted.findings,
        function_lines: linted.function_lines,
    })
}

/// Every `.rs` file under the roots, sorted. Walks with an explicit stack (R1).
fn collect_files(roots: &[&str]) -> Result<Vec<PathBuf>, Failure> {
    let mut stack: Vec<PathBuf> = roots
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    let mut files = Vec::new();
    for _ in 0..FILES_MAX {
        let Some(path) = stack.pop() else {
            files.sort();
            return Ok(files);
        };
        if path.is_file() {
            if is_linted_file(&path) {
                files.push(path);
            }
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        if name.is_some_and(|name| DIRECTORIES_SKIPPED.contains(&name.as_str())) {
            continue;
        }
        for entry in std::fs::read_dir(&path)? {
            stack.push(entry?.path());
        }
    }
    Err(Failure::Usage(format!(
        "more than {FILES_MAX} paths under {roots:?}"
    )))
}

fn is_linted_file(path: &Path) -> bool {
    let is_rust = path.extension().is_some_and(|extension| extension == "rs");
    let in_skipped = path.components().any(|component| {
        let text = component.as_os_str().to_string_lossy();
        DIRECTORIES_SKIPPED.contains(&text.as_ref())
    });
    is_rust && !in_skipped
}

fn read_baseline() -> Result<Baseline, Failure> {
    let text = match std::fs::read_to_string(BASELINE_PATH) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Baseline::new()),
        Err(error) => return Err(error.into()),
    };
    let mut baseline = Baseline::new();
    for line in text
        .lines()
        .filter(|line| !(line.is_empty() || line.starts_with('#')))
    {
        // Format: "<count> <rule> <path>". The path comes last so it may contain spaces.
        let mut fields = line.splitn(3, ' ');
        let count = fields.next().and_then(|count| count.parse::<u32>().ok());
        let rule = fields.next();
        let path = fields.next().filter(|path| !path.is_empty());
        let (Some(count), Some(rule), Some(path)) = (count, rule, path) else {
            return Err(Failure::Usage(format!(
                "{BASELINE_PATH}: bad line `{line}`"
            )));
        };
        baseline.insert((rule.to_owned(), path.to_owned()), count);
    }
    Ok(baseline)
}

fn rule_counts(findings: &[Finding]) -> BTreeMap<Check, u32> {
    let mut counts = BTreeMap::new();
    for finding in findings
        .iter()
        .filter(|finding| !finding.check.is_suggestion())
    {
        *counts.entry(finding.check).or_insert(0) += 1;
    }
    counts
}

fn write_baseline(files: &[FileFindings]) -> Result<ExitCode, Failure> {
    let mut text = String::from("# Violations allowed per file.\n");
    text.push_str("# Regenerate with: cargo xtask tidy --write-baseline\n");
    text.push_str("# <count> <rule> <path>\n");
    let mut total: u32 = 0;
    for file in files {
        for (check, count) in rule_counts(&file.findings) {
            writeln!(text, "{count} {check:?} {}", file.path).expect("writing to a String");
            total += count;
        }
    }
    std::fs::write(BASELINE_PATH, text)?;
    eprintln!("tidy: wrote {BASELINE_PATH} allowing {total} existing violation(s).");
    Ok(ExitCode::SUCCESS)
}

/// Writes one file's rule violations (those above its baseline) or its suggestions.
fn render_file(
    output: &mut String,
    file: &FileFindings,
    baseline: &Baseline,
    show: Show,
) -> Totals {
    let mut totals = Totals::default();
    let counts = rule_counts(&file.findings);
    for (check, count) in &counts {
        let key = (format!("{check:?}"), file.path.clone());
        let allowed = baseline.get(&key).copied().unwrap_or(0);
        totals.improved += u32::from(*count < allowed);
    }
    for finding in &file.findings {
        let key = (format!("{:?}", finding.check), file.path.clone());
        let allowed = baseline.get(&key).copied().unwrap_or(0);
        let count = counts.get(&finding.check).copied().unwrap_or(0);
        let is_shown = match show {
            Show::Rules => !finding.check.is_suggestion() && count > allowed,
            Show::Suggestions => finding.check.is_suggestion(),
        };
        if is_shown {
            let Finding {
                line,
                check,
                message,
            } = finding;
            writeln!(output, "{}:{line}: {check:?}: {message}", file.path)
                .expect("writing to a String never fails");
            totals.shown += 1;
        }
    }
    totals
}

/// Claude Code `PostToolUse` hook. Rule violations go to stderr with exit status 2, which Claude
/// Code shows to the agent. Suggestions alone go back as `additionalContext`.
fn run_hook() -> Result<ExitCode, Failure> {
    let mut input = String::new();
    std::io::stdin()
        .take(HOOK_INPUT_BYTES_MAX)
        .read_to_string(&mut input)?;
    let Ok(event) = serde_json::from_str::<serde_json::Value>(&input) else {
        return Ok(ExitCode::SUCCESS); // Not a tool event; nothing to lint.
    };
    if event["tool_name"].as_str() == Some("Bash") {
        return Ok(run_bash_hook());
    }
    let Some(file_path) = event["tool_input"]["file_path"].as_str() else {
        return Ok(ExitCode::SUCCESS);
    };
    let project = std::env::var("CLAUDE_PROJECT_DIR").unwrap_or_else(|_| ".".to_owned());
    let path = Path::new(file_path);
    let Ok(relative) = path.strip_prefix(&project) else {
        return Ok(ExitCode::SUCCESS); // Outside the project.
    };
    if !is_linted_file(relative) {
        return Ok(ExitCode::SUCCESS);
    }
    let file = lint_file(path, relative.to_string_lossy().replace('\\', "/"))?;
    let baseline = read_baseline()?;
    let mut rules = String::new();
    let mut suggestions = String::new();
    let totals = render_file(&mut rules, &file, &baseline, Show::Rules);
    render_file(&mut suggestions, &file, &baseline, Show::Suggestions);
    if totals.shown > 0 {
        eprint!("{rules}{suggestions}");
        eprintln!("tidy: fix these R violations (AGENTS.md), or add an exception.");
        return Ok(ExitCode::from(2));
    }
    if suggestions.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    let output = serde_json::json!({ "hookSpecificOutput": {
        "hookEventName": "PostToolUse",
        "additionalContext": format!("tidy suggestions (advice, not rules):\n{suggestions}"),
    }});
    writeln!(std::io::stdout(), "{output}")?;
    Ok(ExitCode::SUCCESS)
}

/// After a shell command, which may have edited files any way it liked: the rules on every line
/// changed since `HEAD`. It reports only when the report differs from the last one, so an
/// unrelated command doesn't repeat it; the Stop hook and the pre-commit hook still enforce it.
fn run_bash_hook() -> ExitCode {
    let roots: Vec<&str> = DEFAULT_PATHS
        .iter()
        .copied()
        .filter(|root| Path::new(root).exists())
        .collect();
    // Outside a git repository there is nothing to compare against.
    let Ok(files) = lint_changed("HEAD", &roots) else {
        return ExitCode::SUCCESS;
    };
    let mut report = String::new();
    for file in &files {
        render_file(&mut report, file, &Baseline::new(), Show::Rules);
    }
    let previous = std::fs::read_to_string(BASH_HOOK_STATE_PATH).unwrap_or_default();
    if previous == report {
        return ExitCode::SUCCESS;
    }
    let saved = Path::new(BASH_HOOK_STATE_PATH)
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(BASH_HOOK_STATE_PATH, &report));
    if let Err(error) = saved {
        // Without the state the hook still works; it just repeats itself.
        eprintln!("tidy: could not save {BASH_HOOK_STATE_PATH} ({error})");
    }
    if report.is_empty() {
        return ExitCode::SUCCESS;
    }
    eprint!("{report}");
    eprintln!("tidy: a command changed code that breaks these rules (AGENTS.md); fix them first.");
    ExitCode::from(2)
}
