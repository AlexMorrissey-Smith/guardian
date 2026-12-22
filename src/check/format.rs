//! `guardian format`: whether the files that changed are laid out as their language's formatter
//! would lay them out, as `check` asks. The pre-commit hook runs it. It changes no file.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::{changed_builds, rust, zig};
use crate::git;
use crate::languages::rust::cargo;
use crate::project::Project;
use crate::registry::Language;
use std::process::ExitCode;

const USAGE: &str = "usage: guardian format [--changed=<ref>]";

pub fn command(arguments: &[String]) -> Result<ExitCode, String> {
    let base = base(arguments).ok_or(USAGE)?;
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    if !project.git {
        return Err("format needs a git repository, to know what changed".to_owned());
    }
    assert!(cwd.starts_with(&project.root), "a project holds the folder");
    assert_ne!(base, "", "it names a commit");
    let mut steps = String::new();
    let mut passed = zig::format(&project, base, &mut steps)?;
    if project.languages()?.contains(&Language::Rust) {
        let changed = git::changed(&project.root, base, &[".".to_owned()])?;
        for (root, _) in changed_builds(&project, base, &[Language::Rust], None)? {
            let build = cargo::prepare(&project.root, &root)?;
            let label = project.relative(&root).filter(|path| path != ".");
            let label = label.unwrap_or_default();
            passed &= rust::format(&project, &build, &changed, &label, &mut steps)?;
        }
    }
    assert!(passed || !steps.is_empty(), "a step says how it failed");
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The commit to compare with: the last one, unless the arguments name another.
fn base(arguments: &[String]) -> Option<&str> {
    let named = match arguments {
        [] => Some("HEAD"),
        [flag] => flag.strip_prefix("--changed="),
        _ => None,
    };
    assert!(!arguments.is_empty() || named.is_some(), "it has a default");
    named.filter(|base| !base.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_is_the_last_commit_or_the_one_named() {
        let of = |arguments: &[&str]| {
            let arguments: Vec<String> = arguments.iter().map(|&text| text.to_owned()).collect();
            base(&arguments).map(str::to_owned)
        };
        assert_eq!(of(&[]).as_deref(), Some("HEAD"));
        assert_eq!(of(&["--changed=main"]).as_deref(), Some("main"));
        assert_eq!(of(&["--changed="]), None);
        assert_eq!(of(&["src"]), None);
        assert_eq!(of(&["--changed=a", "--changed=b"]), None);
    }
}
