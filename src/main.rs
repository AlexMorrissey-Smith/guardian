//! guardian: Power of Ten rules for Zig, Rust and C, checked by one analyser that runs on any
//! source tree. Nothing is copied into the project being checked.
//!
//! S13 exception: a command-line tool; it writes its output to stdout and errors to stderr.

mod agents;
mod registry;

use registry::Language;
use std::process::ExitCode;

const USAGE: &str = "\
usage: guardian agents <language> [--verify <path>]

  agents   Print the language's AGENTS.md. With --verify, check that <path> matches it.

languages: zig";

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
