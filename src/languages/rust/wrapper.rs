//! guardian as the compiler cargo calls for a workspace's own crates (`RUSTC_WORKSPACE_WRAPPER`),
//! which is how one cargo command gives every test build guardian's arguments. `cargo rustc`
//! gives them to one target only, and cargo locks the folder it builds in, so a command for each
//! target runs one at a time, however many are started.
//!
//! Nothing runs the programs, so they get no object code and aren't linked: an empty file
//! stands for each, which cargo looks for.
//!
//! What the call graph reads is taken out of a crate's IR as soon as the crate is compiled, and
//! the IR goes: that of a large workspace, all there at once, was 25 GB.
//!
//! R3 exception: a short-lived tool, which allocates what the compiler is given.

use super::digest;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Holds the arguments to add, and says that guardian is called as the compiler. Cargo doesn't
/// see it change: other arguments need another target folder.
const VARIABLE: &str = "GUARDIAN_RUSTC_ARGUMENTS";
/// Between the arguments: one can hold a space, and none holds this.
const SEPARATOR: char = '\u{1f}';
const EMIT: &str = "--emit=";

/// Has `command`, a cargo command, call guardian for the compiler, to add `arguments`.
pub fn wrap(command: &mut Command, arguments: &[&str]) -> Result<(), String> {
    assert!(!arguments.is_empty(), "there is something to add");
    assert_eq!(command.get_program(), "cargo", "only cargo has wrappers");
    assert!(arguments.iter().all(|word| !word.contains(SEPARATOR)));
    let guardian = std::env::current_exe().map_err(|error| format!("guardian itself: {error}"))?;
    command.env("RUSTC_WORKSPACE_WRAPPER", guardian);
    command.env(VARIABLE, arguments.join(&SEPARATOR.to_string()));
    Ok(())
}

/// Runs the compiler that cargo names, if cargo called guardian for it.
pub fn run() -> Option<ExitCode> {
    let added = std::env::var(VARIABLE).ok()?;
    let mut given = std::env::args_os().skip(1);
    let compiler = given.next()?;
    let given: Vec<_> = given.collect();
    let words: Vec<_> = given.iter().map(|word| word.to_string_lossy()).collect();
    assert!(!added.is_empty(), "`wrap` has something to add");
    assert_eq!(words.len(), given.len());
    // A build script that runs guardian passes the variable on, but names no compiler.
    if !Path::new(&compiler).is_absolute() && compiler != "rustc" {
        return None;
    }
    let mut command = Command::new(&compiler);
    let executable = is_test(&words).then(|| output(&words)).flatten();
    assert!(executable.as_ref().is_none_or(|path| path.is_absolute()));
    if is_test(&words) {
        // Without a known name there can be no file in the program's place.
        let given = given.iter().zip(&words);
        command.args(given.map(|(given, word)| match &executable {
            Some(_) => unlinked(word).map_or_else(|| given.clone(), OsString::from),
            None => given.clone(),
        }));
        command.args(added.split(SEPARATOR));
    } else {
        command.args(&given);
    }
    let cleared = executable.as_deref().map_or(Ok(()), digest::clear);
    if let Err(error) = cleared {
        eprintln!("guardian: {error}");
        return Some(ExitCode::FAILURE);
    }
    let status = match command.status() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("guardian: {}: {error}", compiler.to_string_lossy());
            return Some(ExitCode::FAILURE);
        }
    };
    if status.success()
        && let Some(executable) = executable
    {
        if let Err(error) = std::fs::write(&executable, "") {
            eprintln!("guardian: {}: {error}", executable.display());
            return Some(ExitCode::FAILURE);
        }
        if let Err(error) = digest::current(&executable) {
            // The call graph reads it again, and says so if it can't.
            eprintln!("guardian: {error}");
        }
    }
    let code = status.code().and_then(|code| u8::try_from(code).ok());
    Some(code.map_or(ExitCode::FAILURE, ExitCode::from))
}

/// cargo's `--emit=dep-info,link` without the program. None for any other argument.
fn unlinked(word: &str) -> Option<String> {
    let kinds = word.strip_prefix(EMIT)?.split(',');
    let kept: Vec<&str> = kinds.filter(|kind| *kind != "link").collect();
    assert!(!kept.is_empty(), "cargo asks for the files a crate reads");
    Some(format!("{EMIT}{}", kept.join(",")))
}

/// The executable that the compiler is to write: cargo gives its folder, the crate's name and
/// what comes after it. None where it doesn't.
fn output(words: &[impl AsRef<str>]) -> Option<PathBuf> {
    assert!(!words.is_empty(), "cargo asks something of the compiler");
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    let after = |name: &str| {
        let at = words.iter().position(|word| *word == name)?;
        words.get(at + 1).copied()
    };
    let suffix = words
        .iter()
        .find_map(|word| word.strip_prefix("extra-filename="))?;
    let folder = Path::new(after("--out-dir")?);
    let name = format!("{}{suffix}", after("--crate-name")?);
    assert!(!name.contains('/'), "a name, not a path");
    folder.is_absolute().then(|| folder.join(name))
}

/// Whether the compiler is to build a crate's tests: with the test harness, or, for a target
/// with its own `main`, with `--cfg test`.
fn is_test(words: &[impl AsRef<str>]) -> bool {
    assert!(!words.is_empty(), "cargo asks something of the compiler");
    let mut previous = "";
    for word in words {
        let word = word.as_ref();
        if word == "--test" || (previous == "--cfg" && word == "test") {
            return true;
        }
        previous = word;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builds_are_told_apart() {
        assert!(is_test(&["--crate-name", "demo", "--test"]));
        assert!(is_test(&["--crate-type", "bin", "--cfg", "test"]));
        assert!(!is_test(&["--crate-name", "test", "--crate-type", "lib"]));
        assert!(!is_test(&["--cfg", "feature=\"test\"", "test"]));
        assert!(!is_test(&["-vV"]));
    }

    #[test]
    fn the_program_is_left_out() {
        let without = unlinked("--emit=dep-info,link");
        assert_eq!(without.as_deref(), Some("--emit=dep-info"));
        assert_eq!(unlinked("--error-format=json"), None);
    }

    #[test]
    fn the_executable_is_the_one_cargo_names() {
        let words = [
            "--crate-name",
            "it",
            "--test",
            "-C",
            "extra-filename=-1a2b",
            "--out-dir",
            "/t/deps",
        ];
        assert_eq!(output(&words), Some(PathBuf::from("/t/deps/it-1a2b")));
        assert_eq!(output(&words[..5]), None);
        assert_eq!(output(&["-vV"]), None);
    }

    #[test]
    fn arguments_keep_their_spaces() {
        let mut command = Command::new("cargo");
        wrap(&mut command, &["-C", "a b"]).expect("the test has a path");
        let given = command.get_envs().find(|(name, _)| *name == VARIABLE);
        let given = given.and_then(|(_, value)| value).expect("it is set");
        let given = given.to_string_lossy();
        assert_eq!(given.split(SEPARATOR).collect::<Vec<_>>(), ["-C", "a b"]);
    }
}
