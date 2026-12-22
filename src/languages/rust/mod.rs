//! Rust: comments from a lexer of its own, and the checks guardian makes from syntax on `syn`'s
//! tree.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

pub mod cargo;
mod checks;
pub mod clippy;
pub mod combine;
pub mod digest;
mod errors;
mod expressions;
pub mod fuzz;
pub mod inputs;
mod lexer;
mod loops;
pub mod mutants;
pub mod nextest;
pub mod programs;
pub mod reach;
mod sources;
mod tested;
mod visitor;
pub mod wrapper;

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

/// The most lines one attribute is read over.
const ATTRIBUTE_LINES_MAX: usize = 32;

/// The reason of each `#[expect(...)]` or `#![expect(...)]`, with the 1-based line the
/// attribute starts on. Only the attribute's own text is read, not what it applies to.
pub fn expect_reasons(text: &str) -> Vec<(usize, &str)> {
    const MARKER: &str = "reason = \"";
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("#[expect(") && !trimmed.starts_with("#![expect(") {
            continue;
        }
        let end = lines.len().min(index + ATTRIBUTE_LINES_MAX);
        for part in &lines[index..end] {
            if let Some(at) = part.find(MARKER) {
                let reason = &part[at + MARKER.len()..];
                found.push((index + 1, reason.split('"').next().unwrap_or(reason)));
                break;
            }
            if part.contains(")]") {
                break;
            }
        }
    }
    found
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

/// A build script, example or benchmark: a program by itself, which nothing tests (S28).
fn is_program_file(path: &str) -> bool {
    let mut folders = path.split('/').rev().skip(1);
    path == "build.rs"
        || path.ends_with("/build.rs")
        || folders.any(|folder| folder == "examples" || folder == "benches")
}

/// The syntax checks for one file, or why it couldn't be parsed: code that is half-written,
/// nested too deeply, or in syntax that isn't stable. Then only the checks that every language
/// shares apply.
pub fn check(registry: &Registry, path: &str, text: &str) -> Result<Vec<Finding>, String> {
    on_deep_stack(text, || check_syntax(registry, path, text))?
}

/// Does what recurses as deep as `text` nests, unless that is deeper than `NESTING_MAX`.
fn on_deep_stack<T: Send>(text: &str, work: impl FnOnce() -> T + Send) -> Result<T, String> {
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
            .spawn_scoped(scope, work)
            .map_err(|error| format!("no thread to parse it on: {error}"))
            .map(|thread| {
                let read = thread.join();
                read.expect("reading source doesn't panic, whatever it holds")
            })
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
    let mut findings = checks::check(&file, text, is_test_file(path), &settings);
    if is_program_file(path) {
        findings.retain(|finding| finding.id != "S28");
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One-line and multi-line attributes give their reasons; one with none gives nothing.
    #[test]
    fn expect_reasons_are_read() {
        let text = "#![expect(\n\tunsafe_code,\n\treason = \"R9 exception: forwards\"\n)]\n\
                    #[expect(dead_code)]\nfn a() {}\n\
                    #[expect(clippy::x, reason = \"R7 exception: checked\")]\nfn b() {}\n";
        assert_eq!(
            expect_reasons(text),
            [(1, "R9 exception: forwards"), (7, "R7 exception: checked")]
        );
    }

    #[test]
    fn test_files_are_recognized_by_path() {
        assert!(is_test_file("tests/cli.rs"));
        assert!(is_test_file("crates/a/tests/it.rs"));
        assert!(is_test_file("src/tests.rs"));
        assert!(is_test_file("src/lint_tests.rs"));
        assert!(!is_test_file("src/lint.rs"));
        assert!(!is_test_file("src/contests.rs"));
    }

    #[test]
    fn program_files_are_recognized_by_path() {
        assert!(is_program_file("build.rs"));
        assert!(is_program_file("crates/a/examples/tool/main.rs"));
        assert!(is_program_file("benches/speed.rs"));
        assert!(!is_program_file("src/rebuild.rs"));
        assert!(!is_program_file("src/examples.rs"));
        assert!(!is_program_file("src/examples"));
    }

    /// An example may read the clock (S28), but keeps its other findings.
    #[test]
    fn program_files_keep_other_findings() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let text = "fn f() {\n    loop {\n        std::time::Instant::now();\n    }\n}\n";
        let ids = |path: &str| {
            let found = check(&registry, path, text).expect("it parses");
            let ids: Vec<&str> = found.iter().map(|finding| finding.id).collect();
            ids.join(" ")
        };
        assert_eq!(ids("src/a.rs"), "R2 S28");
        assert_eq!(ids("examples/a.rs"), "R2");
    }
}
