//! `guardian init zig [<dir>]`: a new project with guardian's rules, or guardian's rules added
//! to an existing one. It writes AGENTS.md (which also opts the project in to the hooks), a
//! drop-in build.zig and a starter src/main.zig, CLAUDE.md, a .gitignore and the git pre-commit hook.
//! An existing file is never overwritten: it is kept, and said so.

use crate::agents;
use crate::registry::{Language, Registry};
use std::path::Path;
use std::process::{Command, ExitCode};

const BUILD: &str = include_str!("../templates/zig/build.zig");
const MAIN: &str = include_str!("../templates/zig/src/main.zig");
const GITIGNORE: &str = include_str!("../templates/zig/gitignore");
const CLAUDE: &str = include_str!("../templates/zig/CLAUDE.md");
const PRE_COMMIT: &str = include_str!("../templates/zig/githooks/pre-commit");

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    directory: Option<String>,
    check: bool,
    git: bool,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let usage = "usage: guardian init zig [<dir>] [--no-check] [--no-git]";
    let Some((language, rest)) = arguments.split_first() else {
        return Err(usage.to_owned());
    };
    if Language::from_name(language) != Some(Language::Zig) {
        return Err(format!("no template for `{language}`\n{usage}"));
    }
    let options = parse(rest).ok_or(usage)?;
    let directory = Path::new(options.directory.as_deref().unwrap_or("."));
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let name = scaffold(registry, directory)?;
    if options.git {
        set_up_git(directory)?;
    }
    eprintln!(
        "guardian: project `{name}` ready in {}",
        directory.display()
    );
    if !crate::hook::installed() {
        eprintln!(
            "guardian: the Claude Code hooks aren't installed for you yet: run `guardian hooks --install`."
        );
    }
    if options.check {
        eprintln!("guardian: zig build test");
        let passed = Command::new("zig")
            .args(["build", "test"])
            .current_dir(directory)
            .status();
        if !passed.is_ok_and(|status| status.success()) {
            return Err("zig build test failed; see above".to_owned());
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn parse(arguments: &[String]) -> Option<Options> {
    let mut options = Options {
        directory: None,
        check: true,
        git: true,
    };
    for argument in arguments {
        match argument.as_str() {
            "--no-check" => options.check = false,
            "--no-git" => options.git = false,
            flag if flag.starts_with('-') => return None,
            directory if options.directory.is_none() => {
                options.directory = Some(directory.to_owned());
            }
            _ => return None,
        }
    }
    Some(options)
}

/// Writes the template into `directory`, keeping every file already there. Returns the
/// project's name, from build.zig.zon.
fn scaffold(registry: &Registry, directory: &Path) -> Result<String, String> {
    // Note what exists before `zig init`, which writes a minimal build.zig of its own.
    let had_build = directory.join("build.zig").exists();
    let had_root = directory.join("src/root.zig").exists();
    let had_main = directory.join("src/main.zig").exists();
    if !directory.join("build.zig.zon").exists() {
        let status = Command::new("zig")
            .args(["init", "--minimal"])
            .current_dir(directory)
            .output();
        let status = status.map_err(|error| format!("zig: {error}"))?;
        if !status.status.success() {
            return Err(format!(
                "zig init --minimal failed:\n{}",
                String::from_utf8_lossy(&status.stderr)
            ));
        }
    }
    let manifest = std::fs::read_to_string(directory.join("build.zig.zon"))
        .map_err(|error| format!("build.zig.zon: {error}"))?;
    let name = project_name(&manifest).ok_or("couldn't read .name from build.zig.zon")?;
    if had_build {
        eprintln!("guardian: kept your build.zig");
    } else {
        write(directory, "build.zig", BUILD, true)?;
    }
    // The template is a program, src/main.zig. A project that already has src/root.zig is a
    // library, and gets no new src/main.zig.
    if !had_root && !had_main {
        write(directory, "src/main.zig", MAIN, false)?;
    }
    let rules = agents::render(registry, Language::Zig).map_err(|error| error.to_string())?;
    write(directory, "AGENTS.md", &rules, false)?;
    write(directory, "CLAUDE.md", CLAUDE, false)?;
    write(directory, ".gitignore", GITIGNORE, false)?;
    write(directory, ".githooks/pre-commit", PRE_COMMIT, false)?;
    make_executable(&directory.join(".githooks/pre-commit"))?;
    Ok(name)
}

/// The project name in `.name = .name,` or `.name = .@"name",`.
fn project_name(manifest: &str) -> Option<String> {
    let line = manifest
        .lines()
        .find(|line| line.trim_start().starts_with(".name"))?;
    let value = line.split_once('=')?.1.trim().trim_end_matches(',').trim();
    let name = value
        .strip_prefix(".@\"")
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| value.strip_prefix('.'))?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// Writes a file unless it exists, or always with `replace` (zig init's own build.zig).
fn write(directory: &Path, relative: &str, contents: &str, replace: bool) -> Result<(), String> {
    let path = directory.join(relative);
    if path.exists() && !replace {
        eprintln!("guardian: kept your {relative}");
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(&path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    std::fs::set_permissions(path, permissions)
        .map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// A repository, if the directory isn't in one already, with the pre-commit hook turned on.
fn set_up_git(directory: &Path) -> Result<(), String> {
    let inside = Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(directory)
        .output();
    if !inside.is_ok_and(|output| output.status.success()) {
        crate::git::run(directory, &["init", "--quiet"])?;
        eprintln!("guardian: created a git repository");
    }
    crate::git::run(directory, &["config", "core.hooksPath", ".githooks"])?;
    eprintln!("guardian: git pre-commit hook on (zig fmt and the rules on each commit)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_names_are_read_from_the_manifest() {
        assert_eq!(
            project_name(".{\n    .name = .kv_store,\n}").as_deref(),
            Some("kv_store")
        );
        assert_eq!(
            project_name("    .name = .@\"my-app\",\n").as_deref(),
            Some("my-app")
        );
        assert_eq!(project_name(".{ .version = \"0.0.0\" }"), None);
    }

    #[test]
    fn options_parse() {
        let arguments = |list: &[&str]| list.iter().map(|&a| a.to_owned()).collect::<Vec<_>>();
        let options = parse(&arguments(&["app", "--no-check"])).expect("valid");
        assert_eq!(
            options,
            Options {
                directory: Some("app".to_owned()),
                check: false,
                git: true
            }
        );
        assert!(parse(&arguments(&["a", "b"])).is_none());
        assert!(parse(&arguments(&["--bogus"])).is_none());
    }
}
