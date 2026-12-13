//! Zig: comments from a small lexer, and everything else from tree-sitter-zig's syntax tree.

mod checks;
mod errors;
mod lexer;
mod syntax;

use super::Comment;
use crate::finding::Finding;
use crate::registry::{Language, Registry};

pub use lexer::comments;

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
