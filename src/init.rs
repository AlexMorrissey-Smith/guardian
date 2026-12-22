//! `guardian init <zig|rust> [<dir>]`: a new project with guardian's rules, or guardian's rules
//! added to an existing one. It writes AGENTS.md (which also opts the project in to the
//! hooks), CLAUDE.md, a .gitignore and the git pre-commit hook, and:
//!
//! - Zig: a drop-in build.zig and a starter src/main.zig.
//! - Rust: Cargo.toml with the `release-safe` profile and the registry's lints, clippy.toml,
//!   rustfmt.toml, a starter `src/main.rs` and `src/lib.rs`, and `tests/no_alloc.rs`.
//!
//! An existing file is never overwritten: it is kept, and said so. A project with git hooks of
//! its own keeps those too, and is told what to add to them. A project that already has
//! guardian's rules for another language keeps its AGENTS.md, and `guardian.toml` names both.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::agents;
use crate::languages::rust::clippy;
use crate::project::Project;
use crate::registry::{Language, Registry};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const ZIG_BUILD: &str = include_str!("../templates/zig/build.zig");
const ZIG_MAIN: &str = include_str!("../templates/zig/src/main.zig");
const ZIG_GITIGNORE: &str = include_str!("../templates/zig/gitignore");
const RUST_MANIFEST: &str = include_str!("../templates/rust/Cargo.toml");
const RUST_MAIN: &str = include_str!("../templates/rust/src/main.rs");
const RUST_LIB: &str = include_str!("../templates/rust/src/lib.rs");
const RUST_NO_ALLOC: &str = include_str!("../templates/rust/tests/no_alloc.rs");
const RUST_FMT: &str = include_str!("../templates/rust/rustfmt.toml");
const RUST_GITIGNORE: &str = include_str!("../templates/rust/gitignore");
/// One hook for every language.
const PRE_COMMIT: &str = include_str!("../templates/githooks/pre-commit");
const CLAUDE: &str = include_str!("../templates/CLAUDE.md");
/// The folder of the hook that guardian writes, as `core.hooksPath` names it.
const GUARDIAN_HOOKS: &str = ".githooks";
/// The hooks that a project may run around a commit or a push. git's own samples end in
/// `.sample`.
const GIT_HOOKS: [&str; 5] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-push",
];
const EXCEPTIONS_FILE: &str = crate::approved::FILE_DEFAULT;
const EXCEPTIONS: &str = include_str!("../templates/exceptions.md");
const RUST_EXCEPTIONS: &str = include_str!("../templates/rust/exceptions.md");
/// What an existing hook needs for the formatting; one from an earlier guardian has the last two.
const FORMAT_COMMANDS: [&str; 3] = ["guardian format", "zig fmt --check", "cargo fmt"];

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
    let has_code = ["src", "build.zig", "Cargo.toml"]
        .iter()
        .any(|path| directory.join(path).exists());
    let name = match language {
        Language::Zig => scaffold_zig(registry, directory)?,
        Language::Rust => scaffold_rust(registry, directory)?,
    };
    if has_code {
        eprintln!(
            "guardian: to approve each rule exception by hand, list them in {EXCEPTIONS_FILE}"
        );
    } else {
        write(directory, EXCEPTIONS_FILE, exceptions_list(language), false)?;
    }
    if options.git {
        set_up_git(language, directory)?;
    }
    if !crate::hook::installed() {
        eprintln!(
            "guardian: the Claude Code hooks aren't installed for you yet: run `guardian hooks \
             --install`."
        );
    }
    if options.check {
        run_tests(language, directory)?;
    }
    eprintln!(
        "guardian: project `{name}` set up in {}",
        directory.display()
    );
    Ok(ExitCode::SUCCESS)
}

/// Runs the project's tests as it stands, and says so if there are none.
fn run_tests(language: Language, directory: &Path) -> Result<(), String> {
    let argv: Vec<&str> = match language {
        Language::Zig => vec!["zig", "build", "test"],
        Language::Rust => vec!["cargo", "test", "--quiet"],
    };
    let shown = argv.join(" ");
    eprintln!("guardian: {shown}");
    let mut command = Command::new(argv[0]);
    command.args(&argv[1..]).current_dir(directory);
    let ran = command.stderr(Stdio::inherit()).output();
    let ran = ran.map_err(|error| format!("{shown}: {error}"))?;
    let printed = String::from_utf8_lossy(&ran.stdout);
    eprint!("{printed}");
    if !ran.status.success() {
        return Err(format!("{shown} failed; see above"));
    }
    if has_no_tests(&printed) {
        eprintln!(
            "guardian: no test ran. `guardian check` fails until one does, or {} says \
             `no_tests = true`",
            crate::config::FILE
        );
    }
    Ok(())
}

/// Whether `cargo test` printed that each of its programs has no test. Zig prints no count.
fn has_no_tests(printed: &str) -> bool {
    let counts = printed.lines().filter(|line| line.starts_with("running "));
    let counts: Vec<&str> = counts.collect();
    !counts.is_empty() && counts.iter().all(|&line| line == "running 0 tests")
}

/// The list of approved exceptions that a new project starts with: its template's own.
fn exceptions_list(language: Language) -> &'static str {
    match language {
        Language::Zig => EXCEPTIONS,
        Language::Rust => RUST_EXCEPTIONS,
    }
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
    write_shared(registry, Language::Zig, directory, ZIG_GITIGNORE)?;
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
    let (name, is_workspace) = if manifest_path.exists() {
        let manifest = std::fs::read_to_string(&manifest_path)
            .map_err(|error| format!("Cargo.toml: {error}"))?;
        eprintln!("guardian: kept your Cargo.toml");
        if !manifest.contains("[profile.release-safe]") {
            eprintln!(
                "guardian: it has no `release-safe` profile, so `guardian check` tests in dev only"
            );
        }
        let table: toml::Table = manifest
            .parse()
            .map_err(|error| format!("Cargo.toml: {error}"))?;
        let name = package_name(&table)
            .or_else(|| {
                table
                    .contains_key("workspace")
                    .then(|| "workspace".to_owned())
            })
            .ok_or("couldn't read [package] name from Cargo.toml")?;
        (name, table.contains_key("workspace"))
    } else {
        let name = crate_name(directory)?;
        let manifest = RUST_MANIFEST
            .replace("PROJECT_NAME", &name)
            .replace("LINTS\n", &clippy::cargo_lints(lints));
        write(directory, "Cargo.toml", &manifest, false)?;
        write(directory, "tests/no_alloc.rs", RUST_NO_ALLOC, false)?;
        // Only here: in a project with code, another layout would fail every file it has.
        write(directory, "rustfmt.toml", RUST_FMT, false)?;
        (name, false)
    };
    // A project that already has a crate root, or is a workspace, keeps its code as it is.
    let has_root = ["src/main.rs", "src/lib.rs"]
        .iter()
        .any(|path| directory.join(path).exists());
    if !has_root && !is_workspace {
        write(directory, "src/main.rs", RUST_MAIN, false)?;
        write(directory, "src/lib.rs", RUST_LIB, false)?;
    }
    write_clippy_config(directory, lints)?;
    write_shared(registry, Language::Rust, directory, RUST_GITIGNORE)?;
    Ok(name)
}

/// Writes `clippy.toml`. A project's own is kept, and Clippy reads no other, so what that one
/// leaves out of R7 is said.
fn write_clippy_config(
    directory: &Path,
    lints: &crate::registry::LintSettings,
) -> Result<(), String> {
    let own = [".clippy.toml", "clippy.toml"].map(|name| directory.join(name));
    let Some(own) = own.iter().find(|path| path.is_file()) else {
        return write(
            directory,
            "clippy.toml",
            &clippy::config_text(lints)?,
            false,
        );
    };
    let name = crate::read::inside(own, directory).display();
    eprintln!("guardian: kept your {name}");
    let text = std::fs::read_to_string(own).map_err(|error| format!("{name}: {error}"))?;
    if let Some(missing) = clippy::missing_bans(&text, lints) {
        eprintln!(
            "guardian: {name} doesn't ban the methods that drop an error (R7). To have Clippy \
             report them, add:\n{missing}"
        );
    }
    Ok(())
}

/// Makes sure the project is checked in `language`, and that the hooks act in it. An AGENTS.md
/// that was there already may be the project's own, which names no language; then
/// `guardian.toml` does. Or it may name only another language guardian has rules for; then
/// `guardian.toml` names both.
fn opt_in(language: Language, directory: &Path) -> Result<(), String> {
    let project = Project::containing(directory);
    let chosen = project.chosen_languages()?.unwrap_or_default();
    if chosen.contains(&language) {
        return Ok(());
    }
    let name = language.name();
    if directory.join(crate::config::FILE).exists() {
        eprintln!(
            "guardian: add \"{name}\" to `languages` in your {}, so guardian checks it",
            crate::config::FILE
        );
        return Ok(());
    }
    let mut names: Vec<String> = chosen
        .iter()
        .map(|found| format!("\"{}\"", found.name()))
        .collect();
    names.push(format!("\"{name}\""));
    let rules = if chosen.is_empty() {
        format!("`guardian agents {name}` prints the rules.")
    } else {
        "AGENTS.md has the rules for the first only.".to_owned()
    };
    let text = format!(
        "# The languages guardian checks here. {rules}\nlanguages = [{}]\n",
        names.join(", ")
    );
    write(directory, crate::config::FILE, &text, false)?;
    eprintln!(
        "guardian: {} has guardian check {name}{}",
        crate::config::FILE,
        if chosen.is_empty() { "" } else { " too" }
    );
    Ok(())
}

/// The files every project gets: the rules, CLAUDE.md, .gitignore and the pre-commit hook. A
/// hook that is there already is kept; if it checks no formatting, guardian says to add that.
fn write_shared(
    registry: &Registry,
    language: Language,
    directory: &Path,
    gitignore: &str,
) -> Result<(), String> {
    let rules = agents::render(registry, language).map_err(|error| error.to_string())?;
    write(directory, "AGENTS.md", &rules, false)?;
    opt_in(language, directory)?;
    write(directory, "CLAUDE.md", CLAUDE, false)?;
    add_ignores(directory, gitignore)?;
    if own_hooks(directory).is_some() {
        return Ok(()); // `set_up_git` says what to add to them.
    }
    let hook = directory.join(".githooks/pre-commit");
    if let Ok(existing) = std::fs::read_to_string(&hook)
        && !FORMAT_COMMANDS
            .iter()
            .any(|format| existing.contains(format))
    {
        let format = FORMAT_COMMANDS[0];
        eprintln!("guardian: add `{format}` to your .githooks/pre-commit");
    }
    write(directory, ".githooks/pre-commit", PRE_COMMIT, false)?;
    make_executable(&hook)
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

/// `[package] name` from a Cargo.toml.
fn package_name(manifest: &toml::Table) -> Option<String> {
    let name = manifest.get("package")?.get("name")?.as_str()?;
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
    std::fs::write(&path, contents).map_err(|error| format!("{}: {error}", path.display()))?;
    eprintln!("guardian: wrote {relative}");
    Ok(())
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

/// The folder that git takes the project's hooks from, if they are its own: one that
/// `core.hooksPath` names, or git's usual one with a hook in it. Pointing git at guardian's
/// folder would turn those hooks off without a word.
fn own_hooks(directory: &Path) -> Option<PathBuf> {
    if !directory.is_dir() {
        return None;
    }
    let chosen = crate::git::run(directory, &["config", "core.hooksPath"]).ok();
    let chosen = chosen.map(|path| path.trim().to_owned());
    if let Some(path) = chosen.filter(|path| !path.is_empty()) {
        return (path.trim_end_matches('/') != GUARDIAN_HOOKS).then(|| PathBuf::from(path));
    }
    let usual = crate::git::run(directory, &["rev-parse", "--git-path", "hooks"]).ok()?;
    let usual = PathBuf::from(usual.trim());
    let entries = std::fs::read_dir(directory.join(&usual)).ok()?;
    let mut names = entries.flatten().map(|entry| entry.file_name());
    let has_hook = names.any(|name| GIT_HOOKS.iter().any(|hook| name == *hook));
    assert!(!usual.as_os_str().is_empty(), "git names a folder");
    has_hook.then_some(usual)
}

/// What to say about hooks that were left alone, with what to add to them.
fn hooks_kept(folder: &Path) -> String {
    assert!(!folder.as_os_str().is_empty(), "git names a folder");
    let hook = folder.join("pre-commit");
    let text = format!(
        "guardian: git takes this project's hooks from `{}`, so they are left as they are. To \
         check each commit, add these lines to `{}`:\n    {}\n    guardian lint --changed=HEAD",
        folder.display(),
        hook.display(),
        FORMAT_COMMANDS[0]
    );
    assert!(text.contains("left as they are"));
    text
}

/// A repository, if the directory isn't in one already, with the pre-commit hook turned on
/// unless the project has hooks of its own.
fn set_up_git(language: Language, directory: &Path) -> Result<(), String> {
    let inside = Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(directory)
        .output();
    if !inside.is_ok_and(|output| output.status.success()) {
        crate::git::run(directory, &["init", "--quiet"])?;
        eprintln!("guardian: created a git repository");
    }
    if let Some(folder) = own_hooks(directory) {
        eprintln!("{}", hooks_kept(&folder));
        return Ok(());
    }
    crate::git::run(directory, &["config", "core.hooksPath", GUARDIAN_HOOKS])?;
    let formatter = match language {
        Language::Zig => "zig fmt",
        Language::Rust => "cargo fmt",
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
        std::fs::write(directory.join(".gitignore"), "/zig-out\n*.log").expect("write");
        add_ignores(&directory, ZIG_GITIGNORE).expect("added");
        let text = std::fs::read_to_string(directory.join(".gitignore")).expect("read");
        assert_eq!(text, "/zig-out\n*.log\n.zig-cache/\n.guardian/\n");
        add_ignores(&directory, ZIG_GITIGNORE).expect("added");
        assert_eq!(
            std::fs::read_to_string(directory.join(".gitignore")).expect("read"),
            text
        );
        std::fs::remove_dir_all(&directory).expect("temp directory");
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
            .replace("LINTS\n", &clippy::cargo_lints(lints));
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

    /// The Rust template's tabs are as wide as R11 counts them.
    #[test]
    fn rustfmt_tabs_match_the_registry() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let settings: toml::Table = RUST_FMT.parse().expect("rustfmt.toml parses");
        assert_eq!(settings["hard_tabs"].as_bool(), Some(true));
        let width = settings["tab_spaces"].as_integer();
        assert_eq!(width, Some(i64::from(registry.limits.tab_columns)));
    }

    #[test]
    fn the_hook_checks_formatting_then_the_rules() {
        assert!(PRE_COMMIT.ends_with("\nguardian format\nguardian lint --changed=HEAD\n"));
        assert!(PRE_COMMIT.contains(FORMAT_COMMANDS[0]));
    }

    #[test]
    fn a_run_of_no_tests_is_told_from_one_of_some() {
        assert!(has_no_tests("\nrunning 0 tests\n\nrunning 0 tests\n"));
        assert!(!has_no_tests("\nrunning 0 tests\n\nrunning 1 test\n"));
        assert!(!has_no_tests(""), "Zig says nothing");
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
