//! The project's settings, from `guardian.toml`. The file may be empty: it also marks a project
//! that follows guardian's rules.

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
