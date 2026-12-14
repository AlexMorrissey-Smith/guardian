//! Rust: comments from a lexer of its own, and the checks guardian makes from syntax on
//! `syn`'s tree, ported from rust-guardrails.

mod checks;
pub mod clippy;
mod errors;
mod fuzz;
mod ir;
mod lexer;
mod mutants;

pub use fuzz::{fuzz_commands, has_release_safe};
pub use ir::{emit_ir, target_directory, workspace_members};
pub use lexer::comments;
pub use mutants::mutants;

use crate::finding::Finding;
use crate::registry::{Language, Registry};
use std::path::{Path, PathBuf};

/// How many folders above a file are searched for its package's `Cargo.toml`.
const PACKAGE_DEPTH_MAX: usize = 64;

/// The package a file belongs to: the nearest `Cargo.toml` above it, up to `root`, that
/// names a `[package]`. None for a file outside every package.
pub fn package_of(root: &Path, file: &Path) -> Option<String> {
    let mut directory = file.parent();
    for _ in 0..PACKAGE_DEPTH_MAX {
        let current = directory?;
        let manifest = std::fs::read_to_string(current.join("Cargo.toml")).unwrap_or_default();
        let table: Option<toml::Table> = toml::from_str(&manifest).ok();
        let name = table
            .as_ref()
            .and_then(|table| table.get("package"))
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str);
        if let Some(name) = name {
            return Some(name.to_owned());
        }
        if current == root {
            return None;
        }
        directory = current.parent();
    }
    None
}

/// Cargo's arguments that select the packages `files` belong to: `-p <name>` for each, or
/// `--workspace` when a file belongs to none. A file in a package the workspace leaves out
/// (a vendored crate) is left out too: its tests aren't the workspace's, and Cargo refuses
/// `-p` for it. Nothing at all when every file is in such a package.
pub fn package_arguments(root: &Path, files: &[&PathBuf]) -> Vec<String> {
    let members = workspace_members(root);
    let mut packages: Vec<String> = Vec::with_capacity(files.len());
    for file in files {
        let Some(package) = package_of(root, file) else {
            return vec!["--workspace".to_owned()];
        };
        let outside = members
            .as_ref()
            .is_some_and(|members| !members.contains(&package));
        if !outside && !packages.contains(&package) {
            packages.push(package);
        }
    }
    packages
        .into_iter()
        .flat_map(|package| ["-p".to_owned(), package])
        .collect()
}

/// Test code by its file: under `tests/`, or named `tests.rs` or `*_tests.rs`, which by
/// convention hold a `#[cfg(test)]` module's tests.
pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.starts_with("tests/")
        || path.contains("/tests/")
        || name == "tests.rs"
        || name.ends_with("_tests.rs")
}

/// The syntax checks for one file. A file `syn` can't parse (unstable syntax, or code that
/// doesn't compile) gets none: only the checks every language shares.
pub fn check(registry: &Registry, path: &str, text: &str) -> Vec<Finding> {
    let limits = &registry.limits;
    let settings = checks::Settings {
        function_lines_max: limits.function_lines_max,
        function_lines_near: limits.function_lines_near,
        function_lines_trivial: limits.function_lines_trivial,
        assertions_per_function_min: limits.assertions_per_function_min,
        proof_words_min: usize::try_from(limits.proof_words_min).expect("a u32 fits in usize"),
        setup_prefixes: registry.language(Language::Rust).setup_prefixes.clone(),
    };
    checks::check(text, is_test_file(path), &settings).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_files_are_recognized_by_path() {
        assert!(is_test_file("tests/cli.rs"));
        assert!(is_test_file("crates/a/tests/it.rs"));
        assert!(is_test_file("src/tests.rs"));
        assert!(is_test_file("src/lint_tests.rs"));
        assert!(!is_test_file("src/lint.rs"));
        assert!(!is_test_file("src/contests.rs"));
    }
}
