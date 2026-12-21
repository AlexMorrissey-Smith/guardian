//! Any text through the whole Zig lint and mutant selection. Nothing may panic, every
//! finding must point inside the file at a registered ID, and every mutant's byte range
//! must hold the text it replaces.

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
    // tree-sitter counts a final line with no newline, and the line after a final newline.
    let lines = text.lines().count() + 1;
    for finding in languages::lint(&REGISTRY, Language::Zig, "src/fuzz.zig", text) {
        assert!(
            (1..=lines).contains(&finding.line),
            "{finding:?} in {lines} lines"
        );
        assert!(finding.line_last >= finding.line, "{finding:?}");
        assert!(finding.column >= 1, "{finding:?}");
        assert!(REGISTRY.find(finding.id).is_some(), "{finding:?}");
    }
    for mutant in languages::mutants(Language::Zig, "src/fuzz.zig", text) {
        // An empty body is written into, so nothing has to be there.
        assert!(mutant.start <= mutant.end, "{mutant:?}");
        // A statement is taken out with its whole line, and only it is named.
        let changed = text.get(mutant.start..mutant.end);
        let holds = changed.is_some_and(|changed| changed.contains(&mutant.original));
        assert!(holds, "{mutant:?}");
    }
});
