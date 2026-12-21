//! Any text through the whole Rust lint: the nesting guard, the lexer, syn and the checks.
//! Nothing may panic or overflow the stack, and every finding must point inside the file at a
//! registered ID.

#![no_main]

use guardian::languages;
use guardian::registry::{self, Language, Registry};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

/// Parsed once: the registry is compiled in and never changes between inputs.
// R6 exception: libFuzzer calls the target with no state, so the registry, read once, is global.
static REGISTRY: LazyLock<Registry> =
    LazyLock::new(|| registry::load().expect("the compiled-in registry is valid"));

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // A final line with no newline counts, and so does the line after a final newline.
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
        assert_eq!(
            text.get(mutant.start..mutant.end),
            Some(mutant.original.as_str()),
            "{mutant:?}"
        );
    }
});
