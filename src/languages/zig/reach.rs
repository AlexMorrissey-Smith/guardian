//! Which files a `zig build` reaches. Zig compiles only what is imported.
//!
//! The targets are the `.zig` paths in `build.zig` and the files it imports. From those, this
//! follows `@import` and `@embedFile` of relative paths. A `{...}` in a path, as `b.fmt`
//! takes, stands for anything. A build that looks for files itself or joins paths with `++`
//! isn't followed: nothing here says what its targets are.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::collections::BTreeSet;
use std::path::Path;

/// More files than this followed from one build, and it isn't checked.
const FILES_MAX: usize = 100_000;

/// Every file the build reaches, relative to it. None when its targets can't be told.
pub fn reached(build_root: &Path, sources: &[String]) -> Option<BTreeSet<String>> {
    let read = |path: &str| std::fs::read_to_string(build_root.join(path)).ok();
    let mut targets = Vec::new();
    for path in follow(vec![super::BUILD_FILE.to_owned()], read)? {
        let Some(text) = read(&path) else {
            continue;
        };
        if text.contains(".iterate") || text.contains(".walk(") {
            return None; // It looks for files itself.
        }
        for named in super::source_paths(&text)? {
            targets.extend(
                sources
                    .iter()
                    .filter(|source| matches(source, &named))
                    .cloned(),
            );
        }
    }
    if targets.is_empty() {
        return None;
    }
    follow(targets, read)
}

/// `start` and all it imports. None when there are too many.
fn follow(start: Vec<String>, read: impl Fn(&str) -> Option<String>) -> Option<BTreeSet<String>> {
    let mut seen = BTreeSet::new();
    let mut waiting = start;
    for _ in 0..FILES_MAX {
        let Some(path) = waiting.pop() else {
            return Some(seen);
        };
        if seen.contains(&path) {
            continue;
        }
        if let Some(text) = read(&path) {
            waiting.extend(super::imports(&path, &text));
        }
        seen.insert(path);
    }
    None
}

/// Whether a source is at a path the build names, or ends with it: a build can put a folder
/// in front. Each `{...}` stands for one or more characters.
fn matches(source: &str, named: &str) -> bool {
    let named = named.trim_start_matches("./");
    let mut parts = Vec::new();
    for (index, piece) in named.split('{').enumerate() {
        let literal = if index == 0 {
            piece
        } else {
            piece.split_once('}').map_or(piece, |(_, after)| after)
        };
        parts.push(literal);
    }
    // From the back: the last part ends the path, and each other one comes before.
    let mut rest = source;
    let last = parts.pop().expect("a split has at least one part");
    let Some(before) = rest.strip_suffix(last) else {
        return false;
    };
    rest = before;
    let mut has_gap = false;
    for part in parts.iter().rev() {
        let Some(filled) = rest.char_indices().next_back().map(|(at, _)| at) else {
            return false;
        };
        let Some(at) = rest[..filled].rfind(part) else {
            return false;
        };
        rest = &rest[..at];
        has_gap = true;
    }
    rest.is_empty() || rest.ends_with('/') || (has_gap && named.starts_with('{'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_paths_match_sources() {
        assert!(matches("src/root.zig", "src/root.zig"));
        assert!(matches("src/root.zig", "root.zig"));
        assert!(!matches("src/xroot.zig", "root.zig"));
        assert!(matches("src/twins/a/twin.zig", "src/twins/{s}/twin.zig"));
        assert!(!matches("src/twins//twin.zig", "src/twins/{s}/twin.zig"));
        assert!(matches("src/a.zig", "{s}.zig"));
        assert!(!matches("src/b.zig", "src/a{d}.zig"));
    }
}
