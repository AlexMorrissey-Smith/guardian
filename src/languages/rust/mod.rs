//! Rust: comments from a lexer of its own, and the checks guardian makes from syntax on `syn`'s
//! tree.

mod checks;
mod errors;
mod expressions;
mod lexer;
mod visitor;

pub use lexer::{comments, nesting};

use crate::finding::Finding;
use crate::registry::{Language, Registry};

/// The file that marks the root of a package or a workspace.
pub const BUILD_FILE: &str = "Cargo.toml";
/// Where Cargo builds, beside `Cargo.toml`.
pub const TARGET: &str = "target";
/// syn's parser and its walk recurse as deep as the source nests, and a stack that runs out
/// ends the whole process. A file that nests deeper than this isn't parsed.
pub const NESTING_MAX: usize = 512;
/// Enough for `NESTING_MAX` in a debug build, where a `mod` nested 300 deep runs out of 8 MiB.
/// It is address space: only what the parse uses is touched.
const STACK_BYTES: usize = 64 * 1024 * 1024;

/// Test code by its file: under `tests/`, or named `tests.rs` or `*_tests.rs`, which by
/// convention hold a `#[cfg(test)]` module's tests.
pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.starts_with("tests/")
        || path.contains("/tests/")
        || name == "tests.rs"
        || name.ends_with("_tests.rs")
}

/// The syntax checks for one file, or why it couldn't be parsed: code that is half-written,
/// nested too deeply, or in syntax that isn't stable. Then only the checks that every language
/// shares apply.
pub fn check(registry: &Registry, path: &str, text: &str) -> Result<Vec<Finding>, String> {
    let deepest = lexer::nesting(text);
    if deepest.depth > NESTING_MAX {
        return Err(format!(
            "line {}: nested more than {NESTING_MAX} deep",
            deepest.line
        ));
    }
    // On a stack of its own: the caller's may be small, and a debug build runs out of 2 MiB at
    // 48 deep.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, || check_syntax(registry, path, text))
            .map_err(|error| format!("no thread to parse it on: {error}"))?
            .join()
            .expect("the checks don't panic on any source")
    })
}

fn check_syntax(registry: &Registry, path: &str, text: &str) -> Result<Vec<Finding>, String> {
    let file = syn::parse_file(text).map_err(|error| {
        let place = checks::place_of(error.span());
        format!("line {}: {error}", place.line)
    })?;
    let limits = &registry.limits;
    let settings = checks::Settings {
        function_lines_max: limits.function_lines_max,
        function_lines_near: limits.function_lines_near,
        function_lines_trivial: limits.function_lines_trivial,
        assertions_per_function_min: limits.assertions_per_function_min,
        proof_words_min: usize::try_from(limits.proof_words_min).expect("a u32 fits in usize"),
        setup_prefixes: registry.language(Language::Rust).setup_prefixes.clone(),
    };
    Ok(checks::check(&file, text, is_test_file(path), &settings))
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
