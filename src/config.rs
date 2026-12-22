//! The project's settings, from `guardian.toml`. The file may be empty: it also marks a project
//! that follows guardian's rules.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::registry::Language;
use std::path::Path;

pub const FILE: &str = "guardian.toml";
/// Tests that catch fewer than half of the changes made to the code hardly check it.
const SCORE_MIN_DEFAULT: u32 = 50;

/// The settings in `directory`; empty when it has no file.
pub fn read(directory: &Path) -> Result<toml::Table, String> {
    let text = match std::fs::read_to_string(directory.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(error) => return Err(format!("{FILE}: {error}")),
    };
    text.parse().map_err(|error| format!("{FILE}: {error}"))
}

/// The languages the project in `directory` wants checked, as `languages = ["zig"]`. None when
/// the file doesn't say.
pub fn languages(directory: &Path) -> Result<Option<Vec<Language>>, String> {
    let Some(value) = read(directory)?.remove("languages") else {
        return Ok(None);
    };
    let names: Option<Vec<&str>> = value
        .as_array()
        .and_then(|names| names.iter().map(toml::Value::as_str).collect());
    let Some(names) = names.filter(|names| !names.is_empty()) else {
        return Err(format!(
            "{FILE}: `languages` must be a list of names, such as [\"zig\"]"
        ));
    };
    let mut languages = Vec::new();
    for name in names {
        let language = Language::from_name(name)
            .ok_or_else(|| format!("{FILE}: `languages` names `{name}`, which has no rules"))?;
        if !languages.contains(&language) {
            languages.push(language);
        }
    }
    Ok(Some(languages))
}

/// The folders the project leaves out of every check, root-relative, as
/// `ignore = ["tests/fixtures"]`: sources that break the rules on purpose. Each ends in `/`.
pub fn ignored(directory: &Path) -> Result<Vec<String>, String> {
    let Some(value) = read(directory)?.remove("ignore") else {
        return Ok(Vec::new());
    };
    let folders: Option<Vec<String>> = value.as_array().and_then(|folders| {
        folders
            .iter()
            .map(|folder| {
                let folder = folder.as_str()?.trim_matches('/');
                (!folder.is_empty() && !folder.contains("..")).then(|| format!("{folder}/"))
            })
            .collect()
    });
    folders.ok_or_else(|| {
        format!("{FILE}: `ignore` must be a list of folders, such as [\"tests/fixtures\"]")
    })
}

/// Whether the root-relative `path` is in one of these folders, as `ignored` gives them.
pub fn is_in(folders: &[String], path: &str) -> bool {
    folders
        .iter()
        .any(|folder| path.starts_with(folder.as_str()))
}

/// What the nearest `guardian.toml` at or above `build_root` has under `[section]` with this name.
pub fn nearest(
    build_root: &Path,
    section: &str,
    name: &str,
) -> Result<Option<toml::Value>, String> {
    let Some(folder) = build_root
        .ancestors()
        .find(|folder| folder.join(FILE).is_file())
    else {
        return Ok(None);
    };
    let table = read(folder)?;
    let settings = table.get(section);
    Ok(settings.and_then(|settings| settings.get(name)).cloned())
}

/// Whether `check` works out stack bounds for Rust, as `stack = true` under `[callgraph.rust]`.
pub fn wants_stack_bounds(build_root: &Path) -> Result<bool, String> {
    let rust = nearest(build_root, "callgraph", "rust")?;
    match rust.as_ref().and_then(|rust| rust.get("stack")) {
        None => Ok(false),
        Some(toml::Value::Boolean(wanted)) => Ok(*wanted),
        Some(_) => Err(format!(
            "{FILE}: `[callgraph.rust] stack` must be true or false"
        )),
    }
}

/// Whether the project says it has nothing to build, as `no_build = true`: then `check` passes
/// without running a test.
pub fn expects_no_build(directory: &Path) -> Result<bool, String> {
    let found = read(directory)?.remove("no_build");
    boolean(found.as_ref(), "no_build").map(|wanted| wanted.unwrap_or(false))
}

/// Whether the project says that it has no tests to run here, as `no_tests = true`: then `check`
/// doesn't fail for want of one.
pub fn expects_no_tests(directory: &Path) -> Result<bool, String> {
    let found = read(directory)?.remove("no_tests");
    boolean(found.as_ref(), "no_tests").map(|wanted| wanted.unwrap_or(false))
}

/// Whether cargo-nextest runs Rust's tests, as `nextest = false` under `[check.rust]`. None when
/// the project doesn't say.
pub fn wants_nextest(build_root: &Path) -> Result<Option<bool>, String> {
    let rust = nearest(build_root, "check", "rust")?;
    let found = rust.as_ref().and_then(|rust| rust.get("nextest"));
    boolean(found, "[check.rust] nextest")
}

/// The most that guardian's own Rust builds may take on disk, in bytes, as
/// `gigabytes_max = 20` under `[builds]`. None for no limit.
pub fn build_bytes_max(directory: &Path) -> Result<Option<u64>, String> {
    let Some(value) = nearest(directory, "builds", "gigabytes_max")? else {
        return Ok(None);
    };
    let gigabytes = value.as_integer().and_then(|size| u64::try_from(size).ok());
    let bytes = gigabytes.and_then(|size| size.checked_mul(1 << 30));
    match bytes.filter(|&bytes| bytes > 0) {
        Some(bytes) => Ok(Some(bytes)),
        None => Err(format!(
            "{FILE}: `[builds] gigabytes_max` must be a whole number above 0"
        )),
    }
}

/// The least share of a change's mutants, in percent, that the tests must catch for `check` to
/// pass, as `score_min = 80` under `[mutate]`. 0 for none.
pub fn mutation_score_min(build_root: &Path) -> Result<u32, String> {
    let Some(value) = nearest(build_root, "mutate", "score_min")? else {
        return Ok(SCORE_MIN_DEFAULT);
    };
    let score = value
        .as_integer()
        .and_then(|score| u32::try_from(score).ok());
    match score.filter(|&score| score <= 100) {
        Some(score) => Ok(score),
        None => Err(format!(
            "{FILE}: `[mutate] score_min` must be from 0 to 100"
        )),
    }
}

fn boolean(found: Option<&toml::Value>, name: &str) -> Result<Option<bool>, String> {
    assert!(!name.is_empty(), "the message names the setting");
    match found {
        None => Ok(None),
        Some(toml::Value::Boolean(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{FILE}: `{name}` must be true or false")),
    }
}

/// The build command under `[section]`, such as `test = ["zig", "build", "unit"]`. Rust's is
/// under `[section.rust]`, since one project can have both languages.
pub fn test_command(
    language: Language,
    build_root: &Path,
    section: &str,
) -> Result<Option<Vec<String>>, String> {
    let (found, table, example) = match language {
        Language::Zig => (
            nearest(build_root, section, "test")?,
            section.to_owned(),
            "[\"zig\", \"build\", \"unit\"]",
        ),
        Language::Rust => (
            nearest(build_root, section, "rust")?.and_then(|rust| rust.get("test").cloned()),
            format!("{section}.rust"),
            "[\"cargo\", \"test\", \"--lib\"]",
        ),
    };
    let Some(words) = found else {
        return Ok(None);
    };
    let command: Option<Vec<String>> = words.as_array().and_then(|parts| {
        parts
            .iter()
            .map(|part| part.as_str().map(str::to_owned))
            .collect()
    });
    match command {
        Some(command) if !command.is_empty() => Ok(Some(command)),
        _ => Err(format!(
            "{FILE}: `[{table}] test` must be a list of words, such as {example}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_bounds_are_asked_for() {
        let folder = std::env::temp_dir().join(format!("guardian-config-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("the temp folder is writable");
        let read = |text: &str| {
            std::fs::write(folder.join(FILE), text).expect("it is writable");
            wants_stack_bounds(&folder)
        };
        assert_eq!(read(""), Ok(false));
        assert_eq!(read("[callgraph.rust]\nstack = true\n"), Ok(true));
        assert_eq!(read("[callgraph.rust]\nstack = false\n"), Ok(false));
        assert!(read("[callgraph.rust]\nstack = \"yes\"\n").is_err());
        std::fs::remove_dir_all(&folder).expect("it was made above");
    }

    #[test]
    fn the_lowest_score_is_a_percentage() {
        let dir = crate::testing::TempDir::new("config-score");
        assert_eq!(mutation_score_min(dir.path()), Ok(50));
        for (text, expected) in [
            ("0", Some(0)),
            ("100", Some(100)),
            ("101", None),
            ("-1", None),
        ] {
            dir.write(FILE, &format!("[mutate]\nscore_min = {text}\n"));
            assert_eq!(mutation_score_min(dir.path()).ok(), expected);
        }
    }

    #[test]
    fn builds_and_nextest_are_read() {
        let dir = crate::testing::TempDir::new("config-builds");
        let place = dir.path();
        assert_eq!(expects_no_build(place), Ok(false));
        assert_eq!(expects_no_tests(place), Ok(false));
        assert_eq!(wants_nextest(place), Ok(None));
        assert_eq!(build_bytes_max(place), Ok(None));
        dir.write(
            FILE,
            "no_build = true\nno_tests = true\n\
             [check.rust]\nnextest = false\n[builds]\ngigabytes_max = 2\n",
        );
        assert_eq!(expects_no_build(place), Ok(true));
        assert_eq!(expects_no_tests(place), Ok(true));
        assert_eq!(wants_nextest(place), Ok(Some(false)));
        assert_eq!(build_bytes_max(place), Ok(Some(2 << 30)));
        dir.write(FILE, "no_build = 1\n[builds]\ngigabytes_max = 0\n");
        assert!(expects_no_build(place).is_err());
        assert!(build_bytes_max(place).is_err());
    }
}
