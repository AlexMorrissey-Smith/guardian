//! Any text through the whole Rust lint: the lexer, syn and the ported checks, and through
//! the mutant finder. Nothing may panic, every finding must point inside the file at a
//! registered ID, and every mutant at the text it replaces.

#![no_main]

use guardian::languages;
use guardian::registry::{self, Language, Registry};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

/// Parsed once: the registry is compiled in and never changes between inputs.
static REGISTRY: LazyLock<Registry> =
    LazyLock::new(|| registry::load().expect("the compiled-in registry is valid"));

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // tree-sitter counts a final line with no newline, and the line after a final newline.
    let lines = text.lines().count() + 1;
    for finding in languages::lint(&REGISTRY, Language::Rust, "src/fuzz.rs", text) {
        assert!(
            (1..=lines).contains(&finding.line),
            "{finding:?} in {lines} lines"
        );
        assert!(finding.line_last >= finding.line, "{finding:?}");
        assert!(finding.column >= 1, "{finding:?}");
        assert!(REGISTRY.find(finding.id).is_some(), "{finding:?}");
    }
    for mutant in languages::mutants(Language::Rust, "src/fuzz.rs", text) {
        languages::check_mutant(text, &mutant, "");
    }
});
