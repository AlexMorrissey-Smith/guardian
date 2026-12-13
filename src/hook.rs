//! `guardian hook`: Claude Code's hooks, for every project at once. Install it once, in
//! `~/.claude/settings.json`, for `PostToolUse` (matcher `Edit|MultiEdit|Write|Bash`) and
//! `Stop`. It acts only in projects that opted in (see `Project::opted_in`), found from the
//! edited file, so a session started in a parent folder is covered too.
//!
//! - After an edit: the rules on the edited file, with the baseline. Rule findings go to the
//!   agent as an error (exit status 2); suggestions go back as a note (`additionalContext`).
//! - After a shell command, which can edit files any way it likes: the rules on lines changed
//!   since HEAD, only when that report changed since the last one.
//! - On stop: block once while source changed since the last passing `guardian check`. A
//!   second stop in a row is let through, so an agent can stop to ask a question.

use crate::check;
use crate::languages;
use crate::lint;
use crate::project::Project;
use crate::registry::Registry;
use crate::report::{self, Show};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// A hook's input is a small JSON object; more than this isn't one.
const INPUT_BYTES_MAX: u64 = 4 * 1024 * 1024;
/// Findings shown per kind before "... and N more": enough to act on, not a flood.
const FINDINGS_SHOWN_MAX: usize = 30;
const BASH_STATE: &str = ".guardian/bash-hook-report.txt";
/// Claude Code treats this exit status as "show stderr to the agent, and stop to fix it".
const BLOCKING_EXIT: u8 = 2;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Input {
    hook_event_name: String,
    tool_name: String,
    #[serde(rename = "tool_input")]
    tool: ToolInput,
    cwd: Option<PathBuf>,
    stop_hook_active: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ToolInput {
    file_path: Option<PathBuf>,
}

pub fn command(registry: &Registry) -> Result<ExitCode, String> {
    let mut text = String::new();
    std::io::stdin()
        .take(INPUT_BYTES_MAX)
        .read_to_string(&mut text)
        .map_err(|error| format!("hook input: {error}"))?;
    // Anything that isn't a hook event has nothing to check.
    let Ok(input) = serde_json::from_str::<Input>(&text) else {
        return Ok(ExitCode::SUCCESS);
    };
    let cwd = input
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    match (input.hook_event_name.as_str(), input.tool_name.as_str()) {
        ("Stop", _) if !input.stop_hook_active => Ok(stop(&cwd)),
        ("PostToolUse", "Bash") => Ok(after_bash(registry, &cwd)),
        ("PostToolUse", _) => match &input.tool.file_path {
            Some(path) => Ok(after_edit(registry, &cwd.join(path))),
            None => Ok(ExitCode::SUCCESS),
        },
        _ => Ok(ExitCode::SUCCESS),
    }
}

fn after_edit(registry: &Registry, path: &Path) -> ExitCode {
    let Some(project) = path.parent().and_then(Project::opted_in) else {
        return ExitCode::SUCCESS;
    };
    let Some(relative) = project
        .relative(path)
        .filter(|relative| languages::detect(relative).is_some())
    else {
        return ExitCode::SUCCESS;
    };
    let linted = vec![lint::lint_file(registry, &project.root, &relative)];
    let files = match lint::with_baseline(&project, linted) {
        Ok((files, _)) => files,
        Err(error) => return block(&format!("guardian: {error}\n")),
    };
    let rules = report::render(registry, &files, Show::Rules, Some(FINDINGS_SHOWN_MAX));
    let suggestions = report::render(
        registry,
        &files,
        Show::Suggestions,
        Some(FINDINGS_SHOWN_MAX),
    );
    if rules.rules > 0 || !files.iter().all(|file| file.notes.is_empty()) {
        return block(&format!(
            "{}guardian: fix these rule violations (AGENTS.md), or add an exception.\n{}",
            rules.text, suggestions.text
        ));
    }
    if suggestions.suggestions > 0 {
        let context = format!(
            "guardian suggestions (advice, not rules):\n{}",
            suggestions.text
        );
        let output = serde_json::json!({
            "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": context }
        });
        println!("{output}");
    }
    ExitCode::SUCCESS
}

fn after_bash(registry: &Registry, cwd: &Path) -> ExitCode {
    let Some(project) = Project::opted_in(cwd).filter(|project| project.git) else {
        return ExitCode::SUCCESS;
    };
    // Outside a repository git can answer for, there is nothing to compare against.
    let Ok(files) = lint::changed(registry, &project, "HEAD", &[".".to_owned()]) else {
        return ExitCode::SUCCESS;
    };
    let rendered = report::render(registry, &files, Show::Rules, Some(FINDINGS_SHOWN_MAX));
    let state = project.root.join(BASH_STATE);
    if std::fs::read_to_string(&state).is_ok_and(|previous| previous == rendered.text) {
        return ExitCode::SUCCESS;
    }
    // Without the state the hook still works; it just repeats itself.
    let saved = std::fs::create_dir_all(project.root.join(".guardian"))
        .and_then(|()| std::fs::write(&state, &rendered.text));
    if let Err(error) = saved {
        eprintln!("guardian: {}: {error}", state.display());
    }
    if rendered.rules == 0 {
        return ExitCode::SUCCESS;
    }
    block(&format!(
        "{}guardian: a command changed code that breaks these rules (AGENTS.md); fix them first.\n",
        rendered.text
    ))
}

fn stop(cwd: &Path) -> ExitCode {
    let Some(project) = Project::opted_in(cwd).filter(|project| project.git) else {
        return ExitCode::SUCCESS;
    };
    let report = check::read_report(&project.root);
    if report.as_ref().is_some_and(|report| {
        report.passed && report.fingerprint == check::fingerprint(&project.root)
    }) {
        return ExitCode::SUCCESS;
    }
    let failed = report.as_ref().is_some_and(|report| !report.passed);
    let since = report.map_or_else(
        || check::default_base(&project.root),
        |report| report.commit,
    );
    let changed = check::changed_sources(&project.root, &since);
    if changed.is_empty() && !failed {
        return ExitCode::SUCCESS;
    }
    let output =
        serde_json::json!({ "decision": "block", "reason": stop_reason(&changed, failed) });
    println!("{output}");
    ExitCode::SUCCESS
}

fn stop_reason(changed: &[String], failed: bool) -> String {
    let report = check::REPORT;
    let first = if failed {
        format!("The last `guardian check` failed (see {report}).")
    } else {
        format!(
            "Source changed since the last passing `guardian check`: {}.",
            changed.join(", ")
        )
    };
    format!(
        "{first} Before you call the work done, run `guardian check`, deal with what it reports, \
         and quote {report} in your summary. If you are stopping to ask the user something \
         instead, say so and stop again."
    )
}

fn block(message: &str) -> ExitCode {
    eprint!("{message}");
    ExitCode::from(BLOCKING_EXIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hook inputs parse with unknown fields ignored and missing ones defaulted.
    #[test]
    fn inputs_parse_leniently() {
        let text = r#"{"hook_event_name":"PostToolUse","tool_name":"Edit",
            "tool_input":{"file_path":"/p/src/a.zig","old_string":"x"},"session_id":"s"}"#;
        let input: Input = serde_json::from_str(text).expect("a PostToolUse event parses");
        assert_eq!(input.tool_name, "Edit");
        assert_eq!(
            input.tool.file_path.as_deref(),
            Some(Path::new("/p/src/a.zig"))
        );
        assert!(!input.stop_hook_active);
        let stop: Input =
            serde_json::from_str(r#"{"hook_event_name":"Stop","stop_hook_active":true}"#)
                .expect("a Stop event parses");
        assert!(stop.stop_hook_active);
    }

    #[test]
    fn stop_reasons_name_the_cause() {
        assert!(stop_reason(&["src/a.zig".to_owned()], false).contains("src/a.zig"));
        assert!(stop_reason(&[], true).starts_with("The last `guardian check` failed"));
    }
}
