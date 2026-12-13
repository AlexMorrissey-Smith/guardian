//! The starter template that `init --rust` copies must keep this repository's rules. These tests
//! fail when the two drift apart. In a project made from the template, `starter/` doesn't
//! exist, and they pass without checking.

use std::path::{Path, PathBuf};

/// The part of `Cargo.toml` that both manifests share: profiles and lint tables.
const MANIFEST_SHARED_START: &str = "# R10: `cargo xtask test` runs";
/// The part of `tests/no_alloc.rs` that both share: the counting allocator.
const ALLOCATOR_START: &str = "static ALLOCATION_COUNT";
const ALLOCATOR_END: &str = "fn main() {";

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The two files' text, or `None` outside the template repository.
fn read_pair(relative: &str) -> Option<(String, String)> {
    let root = repository_root();
    let starter = std::fs::read_to_string(root.join("starter").join(relative)).ok()?;
    let own = std::fs::read_to_string(root.join(relative)).expect("the repository's own file");
    Some((own, starter))
}

fn between<'a>(text: &'a str, start: &str, end: Option<&str>) -> &'a str {
    let first = text.find(start).expect("the shared part's start marker");
    let last = end.map_or(text.len(), |end| {
        text[first..].find(end).expect("end marker") + first
    });
    &text[first..last]
}

#[test]
fn starter_manifest_has_the_same_profiles_and_lints() {
    let Some((own, starter)) = read_pair("Cargo.toml") else {
        return;
    };
    let own_shared = between(&own, MANIFEST_SHARED_START, None);
    assert_eq!(own_shared, between(&starter, MANIFEST_SHARED_START, None));
}

#[test]
fn starter_no_alloc_has_the_same_allocator() {
    let Some((own, starter)) = read_pair("tests/no_alloc.rs") else {
        return;
    };
    let own_shared = between(&own, ALLOCATOR_START, Some(ALLOCATOR_END));
    assert_eq!(
        own_shared,
        between(&starter, ALLOCATOR_START, Some(ALLOCATOR_END))
    );
}
