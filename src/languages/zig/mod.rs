//! Zig: comments from a small lexer, and everything else from tree-sitter-zig's syntax tree.

mod checks;
mod errors;
mod lexer;
mod syntax;

use super::Comment;
use crate::finding::Finding;
use crate::registry::{Language, Registry};

pub use lexer::comments;

use std::path::Path;
use std::process::Command;

/// The files a Zig project's tests are built from, in the order guardian tries them.
const TEST_ROOTS: [&str; 2] = ["src/root.zig", "src/main.zig"];
/// The last lines of the compiler's output shown when the IR can't be built.
const ERROR_LINES_SHOWN_MAX: usize = 20;

/// Builds the LLVM IR of the project's debug test build, at `output`. `zig test` on the
/// root file needs no change to the project's build, but it can't see modules that only
/// `build.zig` provides; a project that imports those can't have its call graph checked.
pub fn emit_ir(root: &Path, output: &Path) -> Result<(), String> {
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
        return Ok(());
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
