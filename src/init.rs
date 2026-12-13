//! `guardian init <zig|rust> [<dir>]`: a new project with guardian's rules, or guardian's rules
//! added to an existing one. Both write AGENTS.md (which also opts the project in to the hooks),
//! CLAUDE.md, a .gitignore and the git pre-commit hook, and then:
//!
//! - Zig: a drop-in build.zig and a starter src/main.zig.
//! - Rust: Cargo.toml with the `release-safe` profile and the registry's lints, clippy.toml,
//!   rustfmt.toml, a starter `src/main.rs` and `src/lib.rs`, and `tests/no_alloc.rs`.
//!
//! An existing file is never overwritten: it is kept, and said so.

use crate::agents;
use crate::languages::rust;
use crate::registry::{Language, Registry};
use std::path::Path;
use std::process::{Command, ExitCode};

const ZIG_BUILD: &str = include_str!("../templates/zig/build.zig");
const ZIG_MAIN: &str = include_str!("../templates/zig/src/main.zig");
const ZIG_GITIGNORE: &str = include_str!("../templates/zig/gitignore");
const ZIG_PRE_COMMIT: &str = include_str!("../templates/zig/githooks/pre-commit");
const RUST_MANIFEST: &str = include_str!("../templates/rust/Cargo.toml");
const RUST_MAIN: &str = include_str!("../templates/rust/src/main.rs");
const RUST_LIB: &str = include_str!("../templates/rust/src/lib.rs");
const RUST_NO_ALLOC: &str = include_str!("../templates/rust/tests/no_alloc.rs");
const RUST_FMT: &str = include_str!("../templates/rust/rustfmt.toml");
const RUST_GITIGNORE: &str = include_str!("../templates/rust/gitignore");
const RUST_PRE_COMMIT: &str = include_str!("../templates/rust/githooks/pre-commit");
const CLAUDE: &str = include_str!("../templates/zig/CLAUDE.md");

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    directory: Option<String>,
    check: bool,
    git: bool,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let usage = "usage: guardian init <zig|rust> [<dir>] [--no-check] [--no-git]";
    let Some((language_name, rest)) = arguments.split_first() else {
        return Err(usage.to_owned());
    };
    let Some(language) = Language::from_name(language_name) else {
        return Err(format!("no template for `{language_name}`\n{usage}"));
    };
    let options = parse(rest).ok_or(usage)?;
    let directory = Path::new(options.directory.as_deref().unwrap_or("."));
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let name = match language {
        Language::Zig => scaffold_zig(registry, directory)?,
        Language::Rust => scaffold_rust(registry, directory)?,
        Language::Python => return Err("guardian has no Python template yet".to_owned()),
    };
    if options.git {
        set_up_git(language, directory)?;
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
        let argv: &[&str] = match language {
            Language::Zig => &["zig", "build", "test"],
            Language::Rust => &["cargo", "test", "--quiet"],
            Language::Python => &["python", "-m", "pytest", "-q"],
        };
        let shown = argv.join(" ");
        eprintln!("guardian: {shown}");
        let passed = Command::new(argv[0])
            .args(&argv[1..])
            .current_dir(directory)
            .status();
        if !passed.is_ok_and(|status| status.success()) {
            return Err(format!("{shown} failed; see above"));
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

/// Writes the Zig template into `directory`, keeping every file already there. Returns the
/// project's name, from build.zig.zon.
fn scaffold_zig(registry: &Registry, directory: &Path) -> Result<String, String> {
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
        write(directory, "build.zig", ZIG_BUILD, true)?;
    }
    // The template is a program, src/main.zig. A project that already has src/root.zig is a
    // library, and gets no new src/main.zig.
    if !had_root && !had_main {
        write(directory, "src/main.zig", ZIG_MAIN, false)?;
    }
    write_shared(
        registry,
        Language::Zig,
        directory,
        ZIG_GITIGNORE,
        ZIG_PRE_COMMIT,
    )?;
    Ok(name)
}

/// Writes the Rust template into `directory`, keeping every file already there. Returns the
/// package's name: the existing Cargo.toml's, else one made from the directory's name.
fn scaffold_rust(registry: &Registry, directory: &Path) -> Result<String, String> {
    let lints = registry
        .language(Language::Rust)
        .lints
        .as_ref()
        .ok_or("the registry has no lint settings for Rust")?;
    let manifest_path = directory.join("Cargo.toml");
    let name = if manifest_path.exists() {
        let manifest = std::fs::read_to_string(&manifest_path)
            .map_err(|error| format!("Cargo.toml: {error}"))?;
        eprintln!("guardian: kept your Cargo.toml");
        if !manifest.contains("[profile.release-safe]") {
            eprintln!(
                "guardian: it has no `release-safe` profile, so `guardian check` tests in dev only"
            );
        }
        package_name(&manifest).ok_or("couldn't read [package] name from Cargo.toml")?
    } else {
        let name = crate_name(directory)?;
        let manifest = RUST_MANIFEST
            .replace("PROJECT_NAME", &name)
            .replace("LINTS\n", &rust::clippy::cargo_lints(lints));
        write(directory, "Cargo.toml", &manifest, false)?;
        write(directory, "tests/no_alloc.rs", RUST_NO_ALLOC, false)?;
        name
    };
    // A project that already has a crate root keeps it as it is.
    let has_root = ["src/main.rs", "src/lib.rs"]
        .iter()
        .any(|path| directory.join(path).exists());
    if !has_root {
        write(directory, "src/main.rs", RUST_MAIN, false)?;
        write(directory, "src/lib.rs", RUST_LIB, false)?;
    }
    write(
        directory,
        "clippy.toml",
        &rust::clippy::config_text(lints)?,
        false,
    )?;
    write(directory, "rustfmt.toml", RUST_FMT, false)?;
    write_shared(
        registry,
        Language::Rust,
        directory,
        RUST_GITIGNORE,
        RUST_PRE_COMMIT,
    )?;
    Ok(name)
}

/// The files every language gets: the rules, CLAUDE.md, .gitignore and the pre-commit hook.
fn write_shared(
    registry: &Registry,
    language: Language,
    directory: &Path,
    gitignore: &str,
    pre_commit: &str,
) -> Result<(), String> {
    let rules = agents::render(registry, language).map_err(|error| error.to_string())?;
    write(directory, "AGENTS.md", &rules, false)?;
    write(directory, "CLAUDE.md", CLAUDE, false)?;
    add_ignores(directory, gitignore)?;
    write(directory, ".githooks/pre-commit", pre_commit, false)?;
    make_executable(&directory.join(".githooks/pre-commit"))
}

/// Writes `.gitignore`, or adds to an existing one the template's lines it lacks, so build
/// output and guardian's own files stay out of commits.
fn add_ignores(directory: &Path, template: &str) -> Result<(), String> {
    let path = directory.join(".gitignore");
    let Ok(existing) = std::fs::read_to_string(&path) else {
        return write(directory, ".gitignore", template, false);
    };
    let present: Vec<&str> = existing.lines().map(str::trim).collect();
    let missing: Vec<&str> = template
        .lines()
        .filter(|line| {
            let bare = line.trim_matches('/');
            !present.iter().any(|have| have.trim_matches('/') == bare)
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut text = existing;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for line in &missing {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    eprintln!("guardian: added {} to your .gitignore", missing.join(", "));
    Ok(())
}

/// `[package] name` from a Cargo.toml.
fn package_name(manifest: &str) -> Option<String> {
    let table: toml::Table = manifest.parse().ok()?;
    let name = table.get("package")?.get("name")?.as_str()?;
    Some(name.to_owned())
}

/// A package name from the directory's name, as `cargo init` makes one: ASCII letters,
/// digits, `-` and `_`, with anything else turned into `-`, and not starting with a digit.
fn crate_name(directory: &Path) -> Result<String, String> {
    let absolute = directory
        .canonicalize()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let base = absolute
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("the directory has no name to call the package")?;
    let mut name: String = base
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() || name.starts_with(|character: char| character.is_ascii_digit()) {
        name.insert_str(0, "app-");
    }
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
fn set_up_git(language: Language, directory: &Path) -> Result<(), String> {
    let inside = Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(directory)
        .output();
    if !inside.is_ok_and(|output| output.status.success()) {
        crate::git::run(directory, &["init", "--quiet"])?;
        eprintln!("guardian: created a git repository");
    }
    crate::git::run(directory, &["config", "core.hooksPath", ".githooks"])?;
    let formatter = match language {
        Language::Zig => "zig fmt",
        Language::Rust => "cargo fmt",
        Language::Python => "ruff format",
    };
    eprintln!("guardian: git pre-commit hook on ({formatter} and the rules on each commit)");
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

    /// An existing .gitignore keeps its lines and gains the template's missing ones, matched
    /// with or without slashes.
    #[test]
    fn ignores_are_added_to_an_existing_gitignore() {
        let directory =
            std::env::temp_dir().join(format!("guardian-ignore-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp directory");
        std::fs::write(directory.join(".gitignore"), "target\n*.log").expect("write");
        add_ignores(&directory, RUST_GITIGNORE).expect("added");
        let text = std::fs::read_to_string(directory.join(".gitignore")).expect("read");
        assert_eq!(text, "target\n*.log\n/.guardian/\n");
        add_ignores(&directory, RUST_GITIGNORE).expect("added");
        assert_eq!(
            std::fs::read_to_string(directory.join(".gitignore")).expect("read"),
            text
        );
        std::fs::remove_dir_all(&directory).expect("temp directory");
    }

    #[test]
    fn package_names_are_read_from_the_manifest() {
        let manifest = "[package]\nname = \"kv-store\"\nversion = \"0.1.0\"\n";
        assert_eq!(package_name(manifest).as_deref(), Some("kv-store"));
        assert_eq!(package_name("[workspace]\nmembers = []\n"), None);
    }

    #[test]
    fn crate_names_come_from_the_directory() {
        let root = std::env::temp_dir().join(format!("guardian-init-{}", std::process::id()));
        for (base, expected) in [
            ("My App", "my-app"),
            ("2048", "app-2048"),
            ("kv_store", "kv_store"),
        ] {
            let directory = root.join(base);
            std::fs::create_dir_all(&directory).expect("temp directory");
            assert_eq!(crate_name(&directory).as_deref(), Ok(expected));
        }
        std::fs::remove_dir_all(&root).expect("temp directory");
    }

    /// The generated `[lints]` table parses, puts groups below single lints, and splits
    /// rustc's lints from Clippy's.
    #[test]
    fn rust_manifest_lints_come_from_the_registry() {
        let registry = crate::registry::load().expect("registry");
        let lints = registry
            .language(Language::Rust)
            .lints
            .as_ref()
            .expect("Rust lints");
        let manifest = RUST_MANIFEST
            .replace("PROJECT_NAME", "demo")
            .replace("LINTS\n", &rust::clippy::cargo_lints(lints));
        let table: toml::Table = manifest.parse().expect("the manifest parses");
        let clippy = &table["lints"]["clippy"];
        assert_eq!(clippy["pedantic"]["priority"].as_integer(), Some(-1));
        assert_eq!(clippy["unwrap_used"].as_str(), Some("warn"));
        assert_eq!(clippy["too_many_lines"].as_str(), Some("allow"));
        assert_eq!(table["lints"]["rust"]["unsafe_code"].as_str(), Some("deny"));
        assert!(
            clippy.get("print_stdout").is_none(),
            "advice lints stay out"
        );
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
