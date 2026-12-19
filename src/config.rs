//! The project's settings, from `guardian.toml`. The file may be empty: it also marks a project
//! that follows guardian's rules.

use crate::registry::Language;
use std::path::Path;

pub const FILE: &str = "guardian.toml";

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

/// The build command under `[section]`, such as `test = ["zig", "build", "unit"]`.
pub fn test_command(build_root: &Path, section: &str) -> Result<Option<Vec<String>>, String> {
    let Some(words) = nearest(build_root, section, "test")? else {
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
            "{FILE}: `[{section}] test` must be a list of words, such as [\"zig\", \"build\", \"unit\"]"
        )),
    }
}
