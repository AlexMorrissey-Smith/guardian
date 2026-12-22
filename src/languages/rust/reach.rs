//! Which files of a package Cargo compiles. rustc compiles only what a target's root file names,
//! by `mod` and `include!`.
//!
//! The targets are the paths in `Cargo.toml` and those Cargo finds by itself. From those, this
//! follows `mod name;`, inside a macro's arguments too, and every string that ends in `.rs`:
//! `#[path]`, `include!` and the cases that a test hands to a compiler. A string that names a
//! folder reaches what is in it, as a test may read them all. `cfg` is ignored: a file that any
//! configuration reaches is reached. A macro that makes up module names isn't followed.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::lexer::{Token, tokens};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// More files than this followed from one package, and it isn't checked.
const FILES_MAX: usize = 100_000;
/// Where Cargo looks for targets: each file in the folder, and each folder's `main.rs`.
const TARGET_FOLDERS: [&str; 4] = ["src/bin", "tests", "examples", "benches"];
const TARGET_FILES: [&str; 3] = ["src/lib.rs", "src/main.rs", "build.rs"];

/// A package's own source files, and the folders that hold them.
#[derive(Debug)]
struct Sources<'a> {
    files: BTreeSet<&'a str>,
    folders: BTreeSet<&'a str>,
}

impl<'a> Sources<'a> {
    fn new(inside: &'a [String]) -> Sources<'a> {
        let files: BTreeSet<&str> = inside.iter().map(String::as_str).collect();
        let folders = files
            .iter()
            .flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at]))
            .collect();
        let sources = Sources { files, folders };
        assert!(sources.files.len() <= inside.len());
        assert!(!sources.folders.contains(""), "paths are from the package");
        sources
    }

    fn in_folder(&self, folder: &str) -> impl Iterator<Item = &'a str> {
        assert!(!folder.is_empty(), "the package itself is no folder of it");
        assert!(!folder.ends_with('/'));
        let prefix = format!("{folder}/");
        let from = self.files.range::<str, _>((
            std::ops::Bound::Included(prefix.as_str()),
            std::ops::Bound::Unbounded,
        ));
        let found: Vec<&str> = from
            .copied()
            .take_while(|path| path.starts_with(&prefix))
            .collect();
        found.into_iter()
    }
}

/// Every file that the package at `package_root` compiles or names, by its path from there.
/// None when that can't be told: there is no package there, or a macro names its modules.
pub fn reached(package_root: &Path, inside: &[String]) -> Option<BTreeSet<String>> {
    assert!(package_root.is_absolute());
    let sources = Sources::new(inside);
    assert_eq!(
        sources.files.len(),
        inside.len(),
        "each source is listed once"
    );
    let manifest = super::cargo::read_manifest(&package_root.join(super::BUILD_FILE)).ok()?;
    manifest.get("package")?;
    // Each file to read, and whether the modules it names are beside it, as they are for a
    // target's root and a `mod.rs`, or in a folder of its own name.
    let mut waiting: Vec<(String, bool)> = targets(&manifest, &sources)
        .into_iter()
        .map(|path| (path, true))
        .collect();
    if waiting.is_empty() {
        return None;
    }
    let mut seen: BTreeMap<String, bool> = BTreeMap::new();
    for _ in 0..FILES_MAX {
        let Some((path, is_beside)) = waiting.pop() else {
            assert!(!seen.is_empty(), "a target's root is there to read");
            return Some(seen.into_keys().collect());
        };
        let is_beside = is_beside || path == "mod.rs" || path.ends_with("/mod.rs");
        if !sources.files.contains(path.as_str()) || seen.contains_key(&path) {
            continue;
        }
        let text = std::fs::read_to_string(package_root.join(&path)).ok()?;
        waiting.extend(named_in(&path, &text, is_beside, &sources)?);
        seen.insert(path, is_beside);
    }
    None
}

/// The root file of each target. One that Cargo is told not to look for counts too: at worst, a
/// file that nothing compiles isn't reported.
fn targets(manifest: &toml::Table, sources: &Sources<'_>) -> Vec<String> {
    let path_of = |target: &toml::Value| {
        let path = target.get("path").and_then(toml::Value::as_str);
        path.and_then(|path| resolve("", path))
    };
    let mut found: Vec<String> = TARGET_FILES.iter().map(|&path| path.to_owned()).collect();
    found.extend(manifest.get("lib").and_then(path_of));
    for kind in ["bin", "test", "example", "bench"] {
        let listed = manifest.get(kind).and_then(toml::Value::as_array);
        found.extend(listed.into_iter().flatten().filter_map(path_of));
    }
    let build = manifest
        .get("package")
        .and_then(|package| package.get("build"));
    found.extend(
        build
            .and_then(toml::Value::as_str)
            .and_then(|path| resolve("", path)),
    );
    for folder in TARGET_FOLDERS {
        found.extend(sources.in_folder(folder).filter_map(|path| {
            let rest = &path[folder.len() + 1..];
            let is_target = match rest.split_once('/') {
                None => true,
                Some((_, file)) => file == "main.rs",
            };
            is_target.then(|| path.to_owned())
        }));
    }
    found.retain(|path| sources.files.contains(path.as_str()));
    assert!(!found.iter().any(|path| path.starts_with('/')));
    found
}

/// The files that one file names, each with whether its modules are beside it. None when a macro
/// makes up a module's name.
fn named_in(
    path: &str,
    text: &str,
    is_beside: bool,
    sources: &Sources<'_>,
) -> Option<Vec<(String, bool)>> {
    assert!(sources.files.contains(path));
    // Most files name no other. Finding that out costs far less than reading their tokens.
    if !text.contains("mod ") && !text.contains(".rs") && !text.contains('/') {
        return Some(Vec::new());
    }
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    assert!(folder.len() < path.len());
    let own = path.strip_suffix(".rs").unwrap_or(path);
    let base = if is_beside { folder } else { own };
    let mut found = Vec::new();
    // The inline modules around this point, each with how many braces were open before it.
    let mut modules: Vec<(&str, usize)> = Vec::new();
    let mut depth: usize = 0;
    let read = tokens(text);
    for (index, &token) in read.iter().enumerate() {
        let next = |step: usize| read.get(index + step).copied();
        match token {
            Token::Mark(b'{') => depth += 1,
            Token::Mark(b'}') => {
                depth = depth.saturating_sub(1);
                modules.retain(|&(_, before)| before < depth);
            }
            Token::Word("mod") => match (next(1), next(2), next(3)) {
                (Some(Token::Word(name)), Some(Token::Mark(b'{')), _) => {
                    modules.push((name, depth));
                }
                (Some(Token::Word(name)), Some(Token::Mark(b';')), _) => {
                    let mut module = base.to_owned();
                    for part in modules.iter().map(|&(inline, _)| inline).chain([name]) {
                        if !module.is_empty() {
                            module.push('/');
                        }
                        module.push_str(part);
                    }
                    found.push((format!("{module}.rs"), false));
                    found.push((format!("{module}/mod.rs"), true));
                }
                (Some(Token::Mark(b'$')), Some(Token::Word(_)), Some(Token::Mark(b';'))) => {
                    return None;
                }
                _ => {}
            },
            Token::Text(named) => {
                // From this file, from its modules' folder, and from the package.
                for from in [folder, base, ""] {
                    let paths = files_named(from, named, sources);
                    found.extend(paths.into_iter().map(|there| (there, true)));
                }
            }
            Token::Word(_) | Token::Mark(_) => {}
        }
    }
    Some(found)
}

/// The sources that a string names from `folder`: a file, a pattern such as `tests/ui/*.rs`, or a
/// folder.
fn files_named(folder: &str, named: &str, sources: &Sources<'_>) -> Vec<String> {
    assert!(!folder.ends_with('/'));
    let is_file = Path::new(named)
        .extension()
        .is_some_and(|extension| extension == "rs");
    if !is_file && !named.contains('/') || named.contains(char::is_whitespace) {
        return Vec::new();
    }
    let Some(path) = resolve(folder, named) else {
        return Vec::new();
    };
    assert!(!path.starts_with('/'));
    // `{name}` in a format string and `*` in a pattern stand for anything.
    let fixed = path.find(['*', '{']).map(|at| &path[..at]);
    if let Some(start) = fixed {
        let Some((inside, _)) = start.rsplit_once('/') else {
            return Vec::new();
        };
        return sources.in_folder(inside).map(str::to_owned).collect();
    }
    if is_file {
        let is_there = sources.files.contains(path.as_str());
        return is_there.then_some(path).into_iter().collect();
    }
    if sources.folders.contains(path.as_str()) {
        return sources.in_folder(&path).map(str::to_owned).collect();
    }
    Vec::new()
}

/// `path` from `folder`, without `.` and `..`. None when it leaves the package. One that starts
/// with `/` is from the package: `concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ui")`.
fn resolve(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let folder = if path.starts_with('/') { "" } else { folder };
    for part in folder.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    assert!(!parts.contains(&".."), "it stays in the package");
    let resolved = parts.join("/");
    assert!(!resolved.starts_with('/'));
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    const MANIFEST: &str = "[package]\nname = \"a\"\n[[bin]]\nname = \"b\"\npath = \"cmd/b.rs\"\n";

    /// The files of a package that `reached` leaves out. None when it can't tell.
    fn missed(files: &[(&str, &str)]) -> Option<Vec<String>> {
        let dir = TempDir::new("rust-reach");
        dir.write("Cargo.toml", MANIFEST);
        for (path, text) in files {
            dir.write(path, text);
        }
        let inside: Vec<String> = files.iter().map(|&(path, _)| path.to_owned()).collect();
        let found = reached(dir.path(), &inside)?;
        assert!(found.iter().all(|path| inside.contains(path)));
        Some(
            inside
                .into_iter()
                .filter(|path| !found.contains(path))
                .collect(),
        )
    }

    /// Each way to name a file reaches it; a comment and another module's folder don't.
    #[test]
    fn modules_are_followed() {
        let files = [
            (
                "src/lib.rs",
                "mod a;\nmod inline { fn f() {} mod deep; }\nmod after;\n// mod lost;\n",
            ),
            (
                "src/a.rs",
                "pub mod b;\n#[path = \"odd/name.rs\"]\nmod c;\n",
            ),
            ("src/a/b.rs", "include!(\"part.rs\");\n"),
            ("src/a/part.rs", ""),
            ("src/b.rs", ""),
            ("src/odd/name.rs", "mod beside;"),
            ("src/odd/beside.rs", ""),
            ("src/inline/deep.rs", ""),
            ("src/after/mod.rs", "mod r#type;"),
            ("src/after/type.rs", ""),
            ("src/lost.rs", ""),
            ("cmd/b.rs", "cfg_if! { if #[cfg(unix)] { mod unix; } }"),
            ("cmd/unix.rs", ""),
            ("src/bin/tool/main.rs", ""),
            ("src/bin/tool/lost.rs", ""),
            (
                "tests/it.rs",
                "mod common; const C: &str = \"tests/ui/*.rs\"; const E: &str = \"other\";",
            ),
            ("tests/common/mod.rs", "const D: &str = \"/tests/cases\";"),
            ("tests/ui/fails.rs", ""),
            ("tests/cases/one.rs", ""),
            ("tests/other/lost.rs", ""),
        ];
        let expected = [
            "src/b.rs",
            "src/lost.rs",
            "src/bin/tool/lost.rs",
            "tests/other/lost.rs",
        ];
        assert_eq!(missed(&files), Some(expected.map(str::to_owned).to_vec()));
    }

    /// Nothing is said of modules that a macro names, or of a folder with no target.
    #[test]
    fn what_cannot_be_followed_is_left_alone() {
        let made_up = "macro_rules! m { ($n:ident) => { mod $n; } }";
        assert_eq!(
            missed(&[("src/lib.rs", made_up), ("src/lost.rs", "")]),
            None
        );
        assert_eq!(missed(&[("scripts/a.rs", "")]), None);
    }

    #[test]
    fn paths_resolve_inside_the_package() {
        assert_eq!(resolve("src/a", "../b.rs"), Some("src/b.rs".to_owned()));
        assert_eq!(resolve("src", "/tests/ui/"), Some("tests/ui".to_owned()));
        assert_eq!(resolve("src", "../../b.rs"), None);
    }
}
