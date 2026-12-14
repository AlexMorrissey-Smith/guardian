//! Zig: comments from a small lexer, and everything else from tree-sitter-zig's syntax tree.

mod checks;
mod errors;
mod lexer;
mod mutants;
mod syntax;

use super::Comment;
use crate::finding::Finding;
use crate::registry::{Language, Registry};

pub use lexer::comments;
pub use mutants::mutants;

use std::path::Path;
use std::process::Command;

/// The files a Zig project's tests are built from, in the order guardian tries them.
pub const TEST_ROOTS: [&str; 2] = ["src/root.zig", "src/main.zig"];
/// The last lines of the compiler's output shown when the IR can't be built.
const ERROR_LINES_SHOWN_MAX: usize = 20;

/// Builds the LLVM IR of the project's debug test build, as `zig.ll` in `directory`. `zig test` on the
/// root file needs no change to the project's build, but it can't see modules that only
/// `build.zig` provides; a project that imports those can't have its call graph checked.
/// It shares the project's cache, which is content-addressed: the IR build only adds to it,
/// and changes nothing the project's own builds use.
pub fn emit_ir(root: &Path, directory: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    let output = directory.join("zig.ll");
    let entry = TEST_ROOTS
        .into_iter()
        .find(|entry| root.join(entry).is_file())
        .ok_or_else(|| "no src/root.zig or src/main.zig to build the call graph from".to_owned())?;
    let emit = format!("-femit-llvm-ir={}", output.display());
    let result = Command::new("zig")
        .args(["test", entry, &emit, "-fno-emit-bin"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("zig: {error}"))?;
    if result.status.success() {
        return Ok(vec![output]);
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    let shown = lines[lines.len().saturating_sub(ERROR_LINES_SHOWN_MAX)..].join("\n");
    Err(format!(
        "`zig test {entry}` didn't compile on its own; if it imports modules that only build.zig \
         provides, the call graph can't be checked yet.\n{shown}"
    ))
}

/// The parser-based findings for one file: every check except the line-and-comment ones the
/// languages share. A finding inside a region the parser couldn't read is dropped: guardian
/// doesn't guess at code it can't see.
pub fn check(registry: &Registry, text: &str, comments: &[Comment<'_>]) -> Vec<Finding> {
    let Some(tree) = syntax::parse(text) else {
        return Vec::new();
    };
    let syntax = syntax::Syntax::new(&tree, text);
    let language = registry.language(Language::Zig);
    let mut context = checks::Context::new(
        &syntax,
        text,
        comments,
        &registry.limits,
        &language.setup_prefixes,
    );
    checks::check(&mut context);
    errors::check(&mut context);
    let mut findings = context.findings;
    findings.retain(|finding| finding.whole_file || !syntax.is_unparsed(finding.line));
    findings
}

/// `zig test` on the root file first: it skips the build runner, so it is faster. Then the
/// project's own `zig build test`, which can see modules only `build.zig` provides.
pub fn test_commands(root: &Path) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    if let Some(entry) = TEST_ROOTS
        .into_iter()
        .find(|entry| root.join(entry).is_file())
    {
        commands.push(vec!["zig".to_owned(), "test".to_owned(), entry.to_owned()]);
    }
    if root.join("build.zig").is_file() {
        commands.push(vec![
            "zig".to_owned(),
            "build".to_owned(),
            "test".to_owned(),
        ]);
    }
    commands
}

/// True when the output has a compiler diagnostic, `<file>.zig:<line>:<column>: error:`.
/// Failing tests and panics print `error: '<test>' failed` and stack traces, never this.
pub fn is_compile_error(output: &str) -> bool {
    output.lines().any(|line| {
        let Some(marker) = line.find(": error:") else {
            return false;
        };
        let location = &line[..marker];
        let Some(at) = location.rfind(".zig:") else {
            return false;
        };
        let fields: Vec<&str> = location[at + ".zig:".len()..].split(':').collect();
        fields.len() == 2
            && fields
                .iter()
                .all(|field| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// `zig build test --fuzz=<runs>`, when any source has a `std.testing.fuzz` test.
pub fn fuzz_command(sources: &[String], runs: u64) -> Option<Vec<String>> {
    sources
        .iter()
        .any(|text| text.contains("testing.fuzz("))
        .then(|| {
            vec![
                "zig".to_owned(),
                "build".to_owned(),
                "test".to_owned(),
                format!("--fuzz={runs}"),
            ]
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_errors_are_told_apart_from_test_failures() {
        assert!(is_compile_error(
            "src/a.zig:12:5: error: expected type 'u32'\n"
        ));
        assert!(is_compile_error(
            "x\n/p/src/main.zig:3:20: error: unused local\n"
        ));
        assert!(!is_compile_error(
            "error: 'a.test.t' failed: TestExpectedEqual\n"
        ));
        assert!(!is_compile_error("/p/src/a.zig:12:5: 0x1000 in f (test)\n"));
        assert!(!is_compile_error(""));
    }
}
