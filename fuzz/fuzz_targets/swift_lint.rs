//! Any text through the whole Swift lint: tree-sitter-swift and the checks, in both layers.
//! The first byte picks the path (source, test, or `main.swift`). Nothing may panic, and
//! every finding must point inside the file at a registered ID.

#![no_main]

use guardian::languages;
use guardian::registry::{self, Language, Registry};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

/// Parsed once: the registry is compiled in and never changes between inputs.
static REGISTRY: LazyLock<Registry> =
    LazyLock::new(|| registry::load().expect("the compiled-in registry is valid"));

/// The paths that pick source, test and entry-point rules.
const PATHS: [&str; 3] = [
    "Sources/Fuzz/Fuzz.swift",
    "Tests/FuzzTests/FuzzTests.swift",
    "Sources/Fuzz/main.swift",
];

fuzz_target!(|data: &[u8]| {
    let Some((&kind, rest)) = data.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(rest) else {
        return;
    };
    let path = PATHS[usize::from(kind) % PATHS.len()];
    // tree-sitter counts a final line with no newline, and the line after a final newline.
    let lines = text.lines().count() + 1;
    for finding in languages::lint(&REGISTRY, Language::Swift, path, text) {
        assert!(
            (1..=lines).contains(&finding.line),
            "{finding:?} in {lines} lines"
        );
        assert!(finding.line_last >= finding.line, "{finding:?}");
        assert!(finding.column >= 1, "{finding:?}");
        assert!(REGISTRY.find(finding.id).is_some(), "{finding:?}");
    }
});
