//! R10 across files: source that no build target reaches. Zig compiles only what is imported,
//! and leaves the tests of other files out without a word.
//!
//! The targets are the `.zig` paths in `build.zig` and the files it imports. From those, this
//! follows `@import` and `@embedFile` of relative paths. A `{...}` in a path, as `b.fmt`
//! takes, stands for anything. A folder without a `build.zig`, or whose build looks for files
//! itself or joins paths with `++`, isn't checked: nothing here says what its targets are.

use crate::finding::{Exceptions, Finding};
use crate::languages;
use crate::project::Project;
use crate::report::FileFindings;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// More files than this followed from one build, and it isn't checked.
const FILES_MAX: usize = 100_000;

/// Adds a finding to each file that its build doesn't reach.
pub fn check(project: &Project, files: &mut [FileFindings]) -> Result<(), String> {
    let mut builds: BTreeMap<PathBuf, Option<BTreeSet<String>>> = BTreeMap::new();
    let mut sources: Option<Vec<String>> = None;
    for file in files {
        let absolute = project.root.join(&file.path);
        let Some(folder) = absolute.parent().filter(|_| absolute.is_file()) else {
            continue;
        };
        let build_root = project.build_root(folder);
        if !languages::is_build_root(&build_root) {
            continue;
        }
        if !builds.contains_key(&build_root) {
            let every = match &sources {
                Some(every) => every,
                None => sources.insert(project.sources(&[".".to_owned()])?),
            };
            let inside: Vec<String> = every
                .iter()
                .filter_map(|path| relative(&build_root, &project.root.join(path)))
                .collect();
            builds.insert(build_root.clone(), reached(&build_root, &inside));
        }
        let is_missed = builds[&build_root].as_ref().is_some_and(|seen| {
            relative(&build_root, &absolute).is_some_and(|path| !seen.contains(&path))
        });
        if !is_missed {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&absolute) else {
            continue; // Linting it said so.
        };
        if Exceptions::new(&text).waives("R10", 1) {
            continue;
        }
        let has_tests = text.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("test \"") || line.starts_with("test {")
        });
        let message = if has_tests {
            "nothing the build compiles imports this file, so its tests never run"
        } else {
            "nothing the build compiles imports this file"
        };
        let mut finding = Finding::at("R10", 1, 1, message.to_owned());
        finding.whole_file = true;
        file.findings.insert(0, finding);
    }
    Ok(())
}

fn relative(build_root: &Path, path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path
        .strip_prefix(build_root)
        .ok()?
        .iter()
        .map(|part| part.to_str())
        .collect();
    Some(parts?.join("/"))
}

/// Every file the build reaches, relative to it. None when its targets can't be told.
fn reached(build_root: &Path, sources: &[String]) -> Option<BTreeSet<String>> {
    let read = |path: &str| std::fs::read_to_string(build_root.join(path)).ok();
    let mut targets = Vec::new();
    for path in follow(vec![languages::BUILD_FILE.to_owned()], read)? {
        let Some(text) = read(&path) else {
            continue;
        };
        if text.contains(".iterate") || text.contains(".walk(") {
            return None; // It looks for files itself.
        }
        for named in languages::source_paths(&text)? {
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
            waiting.extend(languages::imports(&path, &text));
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
    use crate::testing::TempDir;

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

    /// A file that nothing imports is found; one that a target imports, that a `{s}` covers,
    /// or that says why not, isn't.
    #[test]
    fn unreached_files_are_found() {
        let dir = TempDir::new("reach");
        dir.write(
            "build.zig",
            "const a = b.path(\"src/root.zig\");\nconst t = b.fmt(\"src/tools/{s}.zig\", .{n});\n",
        );
        dir.write("src/root.zig", "const a = @import(\"deep/a.zig\");\n");
        dir.write("src/deep/a.zig", "const b = @import(\"../b.zig\");\n");
        dir.write("src/b.zig", "// const lost = @import(\"lost.zig\");\n");
        dir.write("src/lost.zig", "test \"x\" {}\n");
        dir.write("src/tools/t.zig", "const c = 1;\n");
        dir.write(
            "src/kept.zig",
            "//! R10 exception: an example for the docs.\n",
        );
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        let mut files: Vec<FileFindings> = project
            .sources(&[".".to_owned()])
            .expect("the directory reads")
            .into_iter()
            .map(|path| FileFindings {
                unfollowed: Vec::new(),
                path,
                findings: Vec::new(),
                notes: Vec::new(),
            })
            .collect();
        check(&project, &mut files).expect("the project reads");
        let found: Vec<&str> = files
            .iter()
            .filter(|file| !file.findings.is_empty())
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(found, ["src/lost.zig"]);

        // A build that looks for files itself can't be judged.
        for unclear in ["var all = dir.iterate();", "_ = name ++ \"/a.zig\";"] {
            dir.write("build.zig", &format!("{unclear}\n_ = \"src/root.zig\";\n"));
            for file in &mut files {
                file.findings.clear();
            }
            check(&project, &mut files).expect("the project reads");
            assert!(
                files.iter().all(|file| file.findings.is_empty()),
                "{unclear}"
            );
        }
    }
}
