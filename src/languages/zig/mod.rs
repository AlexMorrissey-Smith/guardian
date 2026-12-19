//! Zig: comments from a small lexer, and everything else from tree-sitter-zig's syntax tree.

mod checks;
pub mod combine;
mod errors;
mod lexer;
mod mutants;
mod syntax;

use super::Comment;
use crate::finding::Finding;
use crate::registry::{Language, Registry};

pub use lexer::comments;
pub use mutants::mutants;

use std::path::Path;
use std::process::Command;

/// The files a Zig project's tests are built from, in the order guardian tries them.
pub const TEST_ROOTS: [&str; 2] = ["src/root.zig", "src/main.zig"];
/// The last lines of the compiler's output shown when the IR can't be built.
const ERROR_LINES_SHOWN_MAX: usize = 20;

/// Builds the LLVM IR of the project's debug test build, as `zig.ll` in `directory`. `zig test` on the
/// root file needs no change to the project's build, but it can't see modules that only
/// `build.zig` provides; a project that imports those can't have its call graph checked.
/// It shares the project's cache, which is content-addressed: the IR build only adds to it,
/// and changes nothing the project's own builds use.
pub fn emit_ir(root: &Path, directory: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    let output = directory.join("zig.ll");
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
        return Ok(vec![output]);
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

/// `zig test` on the root file first: it skips the build runner, so it is faster. Then the
/// project's own `zig build test`, which can see modules only `build.zig` provides.
pub fn test_commands(root: &Path, files: &[String]) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    // `zig test` on the root runs only the tests of files it imports: one it doesn't reach
    // would never see its mutants.
    if let Some(entry) = TEST_ROOTS
        .into_iter()
        .find(|entry| root.join(entry).is_file())
        && reaches(root, entry, files)
    {
        commands.push(vec!["zig".to_owned(), "test".to_owned(), entry.to_owned()]);
    }
    if root.join("build.zig").is_file() {
        commands.push(vec![
            "zig".to_owned(),
            "build".to_owned(),
            "test".to_owned(),
        ]);
    }
    commands
}

/// The dependencies `build.zig.zon` names by a path outside the build root, such as
/// `.path = "../mac-zig"`, as written.
pub fn outside_dependencies(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join("build.zig.zon")) else {
        return Vec::new();
    };
    text.split(".path")
        .skip(1)
        .filter_map(|rest| {
            let rest = rest
                .trim_start()
                .strip_prefix('=')?
                .trim_start()
                .strip_prefix('"')?;
            let (path, _) = rest.split_once('"')?;
            path.starts_with("..").then(|| path.to_owned())
        })
        .collect()
}

/// More files than this reached from a test root, and the search stops.
const IMPORTS_MAX: usize = 10_000;

/// Whether every file (relative to `root`, with `/`) is reached from `entry` by imports of
/// relative `.zig` paths. Imports of modules by name, which only `build.zig` provides, aren't
/// followed: `zig test` on the root can't build those.
fn reaches(root: &Path, entry: &str, files: &[String]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    let mut waiting = vec![entry.to_owned()];
    for _ in 0..IMPORTS_MAX {
        let Some(path) = waiting.pop() else {
            break;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(root.join(&path)) {
            waiting.extend(imports(&path, &text));
        }
    }
    files.iter().all(|file| seen.contains(file))
}

/// The `.zig` files that the file at `path` imports or embeds by a relative path, resolved.
pub fn imports(path: &str, text: &str) -> Vec<String> {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    quoted_paths(text)
        .filter(|(before, _)| before.ends_with("@import(") || before.ends_with("@embedFile("))
        .map(|(_, name)| normalize(folder, name))
        .collect()
}

/// Every string in the text that names a `.zig` file, as written. None when one is only the
/// end of a path, as in `folder ++ "/main.zig"`.
pub fn source_paths(text: &str) -> Option<Vec<String>> {
    quoted_paths(text)
        .map(|(before, name)| (!before.ends_with("++")).then(|| name.to_owned()))
        .collect()
}

/// Strings that end in `.zig`, each with what stands before it on its line. Lines that are
/// only a comment are left out.
fn quoted_paths(text: &str) -> impl Iterator<Item = (&str, &str)> {
    const END: &str = ".zig\"";
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| {
            line.match_indices(END).filter_map(move |(at, _)| {
                let start = line[..at].rfind('"')?;
                let name = &line[start + 1..at + END.len() - 1];
                Some((line[..start].trim_end(), name))
            })
        })
}

/// `folder/name` with `.` and `..` resolved.
fn normalize(folder: &str, name: &str) -> String {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in name.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// True when the output has a compiler diagnostic, `<file>.zig:<line>:<column>: error:`.
/// Failing tests and panics print `error: '<test>' failed` and stack traces, never this.
pub fn is_compile_error(output: &str) -> bool {
    output.lines().any(|line| {
        let Some(marker) = line.find(": error:") else {
            return false;
        };
        let location = &line[..marker];
        let Some(at) = location.rfind(".zig:") else {
            return false;
        };
        let fields: Vec<&str> = location[at + ".zig:".len()..].split(':').collect();
        fields.len() == 2
            && fields
                .iter()
                .all(|field| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// `zig build test --fuzz=<runs>`, when any source has a `std.testing.fuzz` test.
pub fn fuzz_command(sources: &[String], runs: u64) -> Option<Vec<String>> {
    sources
        .iter()
        .any(|text| text.contains("testing.fuzz("))
        .then(|| {
            vec![
                "zig".to_owned(),
                "build".to_owned(),
                "test".to_owned(),
                format!("--fuzz={runs}"),
            ]
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_errors_are_told_apart_from_test_failures() {
        assert!(is_compile_error(
            "src/a.zig:12:5: error: expected type 'u32'\n"
        ));
        assert!(is_compile_error(
            "x\n/p/src/main.zig:3:20: error: unused local\n"
        ));
        assert!(!is_compile_error(
            "error: 'a.test.t' failed: TestExpectedEqual\n"
        ));
        assert!(!is_compile_error("/p/src/a.zig:12:5: 0x1000 in f (test)\n"));
        assert!(!is_compile_error(""));
    }
}
