//! guardian: Power of Ten rules for Zig, Rust, Python, TypeScript and Swift, checked by one
//! analyser that runs on any source tree. Nothing is copied into the project being checked.
//!
//! S13 exception: a command-line tool; it writes its output to stdout and errors to stderr.

use guardian::registry::{self, Language};
use guardian::{agents, callgraph, check, fuzz, hook, init, lint, mutate, triage};
use std::process::ExitCode;

const USAGE: &str = "\
usage: guardian <command> [options]

  init <zig|rust|python|typescript|swift> [<dir>] [--no-check] [--no-git]
           A project with guardian's rules: AGENTS.md, the build files, starter code
           and the git pre-commit hook. Existing files are kept, never overwritten.
  hooks [--install]
           Shows the Claude Code hooks guardian needs in your user settings; --install adds
           them, keeping everything else, after backing the file up.
  lint [--advice] [--changed[=<ref>]] [<path>...]
           The rules, per file. --advice adds the suggestions. --changed keeps only
           lines changed since <ref> (default HEAD) and untracked files, with no baseline.
  baseline [<path>...]
           Record today's rule violations in guardian-baseline.txt.
  check [--base=<ref>]
           Everything before calling work done: the tests in debug and safe builds, and
           every rule on lines changed since the last passing check. Writes
           .guardian/check-report.txt.
  report [--refresh] [--json]
           Everything guardian knows, ranked as a plan of work: the rules over the whole
           project, fresh, and the last check's steps, findings grouped by cause, and what
           changed since the last report. Writes .guardian/report.md and a snapshot in
           .guardian/history/. --refresh runs check first; --json prints it all as JSON.
  callgraph
           Recursion across files, stack arrays and the deepest call chain: from the
           compiler's LLVM IR for Zig and Rust, from the source for the others.
  mutate [--changed[=<ref>]] [--workers <n>] [<file>...]
           Mutation testing: one-token changes the tests should notice. --changed keeps
           only functions changed since <ref>, in files changed since it.
  fuzz [--runs <n>]
           Runs the fuzz tests for <n> inputs each (default 100000).
  clippy   Clippy with guardian's lint set, on a Cargo project. Its rule findings fail;
           a lint guardian doesn't map to a rule counts as R10.
  hook     Claude Code's PostToolUse and Stop hook; reads the event on stdin.
  agents <zig|rust|python|typescript|swift> [--verify <path>]
           Print the language's AGENTS.md. With --verify, check that <path> matches it.

languages: zig, rust, python, typescript (and javascript), swift";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("guardian: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(arguments: &[String]) -> Result<ExitCode, String> {
    let registry = registry::load().map_err(|error| error.to_string())?;
    match arguments.split_first() {
        Some((command, rest)) if command == "lint" => lint::command(&registry, rest),
        Some((command, rest)) if command == "baseline" => lint::baseline_command(&registry, rest),
        Some((command, rest)) if command == "check" => check::command(&registry, rest),
        Some((command, rest)) if command == "report" => triage::command(&registry, rest),
        Some((command, rest)) if command == "callgraph" => callgraph::command(&registry, rest),
        Some((command, rest)) if command == "mutate" => mutate::command(&registry, rest),
        Some((command, rest)) if command == "fuzz" => fuzz::command(rest),
        Some((command, _)) if command == "hook" => hook::command(&registry),
        Some((command, _)) if command == "clippy" => {
            guardian::languages::rust::clippy::command(&registry)
        }
        Some((command, rest)) if command == "hooks" => hook::hooks_command(rest),
        Some((command, rest)) if command == "init" => init::command(&registry, rest),
        Some((command, rest)) if command == "agents" => agents_command(&registry, rest),
        Some((command, _)) if !matches!(command.as_str(), "help" | "--help" | "-h") => {
            Err(format!("unknown command `{command}`\n{USAGE}"))
        }
        Some(_) | None => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn agents_command(registry: &registry::Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let (language, verify) = match arguments {
        [language] => (language, None),
        [language, flag, path] if flag == "--verify" => (language, Some(path)),
        _ => return Err(USAGE.to_owned()),
    };
    let language = Language::from_name(language)
        .ok_or_else(|| format!("no rules for `{language}`\n{USAGE}"))?;
    let text = agents::render(registry, language).map_err(|error| error.to_string())?;
    let Some(path) = verify else {
        print!("{text}");
        return Ok(ExitCode::SUCCESS);
    };
    let existing = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    if existing == text {
        return Ok(ExitCode::SUCCESS);
    }
    let name = language.name();
    eprintln!("guardian: {path} is out of date; run `guardian agents {name} > {path}`");
    Ok(ExitCode::FAILURE)
}
