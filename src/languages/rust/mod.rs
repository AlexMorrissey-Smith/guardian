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
pub use ir::emit_ir;
pub use lexer::comments;
pub use mutants::mutants;

use crate::finding::Finding;
use crate::registry::{Language, Registry};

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
