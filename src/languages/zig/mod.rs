//! Zig: comments from a small lexer, and everything else from tree-sitter-zig's syntax tree.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

mod checks;
pub mod combine;
mod errors;
mod fallback;
mod flow;
mod lexer;
#[cfg(test)]
mod metamorphic;
mod mutants;
pub mod ownership;
mod patterns;
pub mod probe;
pub mod programs;
pub mod reach;
mod symbols;
mod syntax;
pub mod units;

use super::Comment;
use crate::finding::Finding;
use crate::registry::{Language, Registry};

pub use lexer::comments;
pub use mutants::mutants;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

/// The files a Zig project's tests are built from, in the order guardian tries them.
pub const TEST_ROOTS: [&str; 2] = ["src/root.zig", "src/main.zig"];
/// The file that marks the root of a build.
pub const BUILD_FILE: &str = "build.zig";
/// Calls that only make things faster or say what happens: no test can see one taken out.
pub const SKIP_CALLS: [&str; 8] = [
    "ensureTotalCapacity",
    "ensureTotalCapacityPrecise",
    "ensureUnusedCapacity",
    "log.debug",
    "log.info",
    "log.warn",
    "log.err",
    "debug.print",
];

/// The path in the line that Zig's fuzzer prints for a failing input it saved.
pub fn saved_input(line: &str) -> Option<&str> {
    let (_, after) = line.split_once("input saved to '")?;
    after.split_once('\'').map(|(path, _)| path)
}

/// The compiler's version, which what `first_pass` says depends on.
pub fn compiler_version() -> String {
    let mut zig = Command::new("zig");
    crate::process::output(zig.arg("version")).map_or_else(
        |_| String::new(),
        |output| String::from_utf8_lossy(&output.stdout).trim().to_owned(),
    )
}

/// The parser-based findings for one file: every check except the line-and-comment ones the
/// languages share. A finding inside a region the parser couldn't read is dropped: guardian
/// doesn't guess at code it can't see. `fallback` says what a few tokens are enough to show.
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
    patterns::check(&mut context);
    let mut findings = context.findings;
    findings.retain(|finding| finding.whole_file || !syntax.is_unparsed(finding.line));
    if !syntax.unparsed.is_empty() {
        findings.extend(fallback::check(text, |line| syntax.is_unparsed(line)));
    }
    findings
}

/// Whether the grammar can't read some of this source.
pub fn has_unparsed(text: &str) -> bool {
    syntax::parse(text).is_none_or(|tree| !syntax::Syntax::new(&tree, text).unparsed.is_empty())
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

/// The files that only tests use: those with tests and nothing `pub`, and those that every
/// `@import` of comes from test code (a test, or a declaration named `test*` such as
/// `pub const testing = @import("samples.zig")`) or from another such file. A file named in a
/// `build.zig`, a module's root in `roots`, or a file that nothing imports, counts as used.
/// `files` holds every `.zig` file of the build, by its path from the build root, with its text.
pub fn test_support(files: &[(String, String)], roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut support = BTreeSet::new();
    // For each file, who imports it, and whether from test code. None stands for the build.
    let mut importers: BTreeMap<String, Vec<(Option<&str>, bool)>> = BTreeMap::new();
    for root in roots {
        importers
            .entry(root.clone())
            .or_default()
            .push((None, false));
    }
    for (path, text) in files {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if path.rsplit('/').next() == Some("build.zig") {
            for name in source_paths(text).unwrap_or_default() {
                let named = importers.entry(normalize(folder, &name)).or_default();
                named.push((None, false));
            }
            continue;
        }
        let Some(tree) = syntax::parse(text) else {
            continue;
        };
        let syntax = syntax::Syntax::new(&tree, text);
        if syntax.test_only_file {
            support.insert(path.clone());
        }
        for (at, _) in text.match_indices("@import(\"") {
            let rest = &text[at + "@import(\"".len()..];
            let Some(name) = rest.split_once('"').map(|(name, _)| name) else {
                continue;
            };
            let token = syntax.tokens.partition_point(|token| token.start < at);
            let is_code = syntax
                .tokens
                .get(token)
                .is_some_and(|token| token.start == at);
            if !is_code || Path::new(name).extension().is_none_or(|end| end != "zig") {
                continue; // In a comment or a string, or a module.
            }
            let imported = importers.entry(normalize(folder, name)).or_default();
            imported.push((Some(path.as_str()), syntax.in_test(token)));
        }
    }
    for _ in 0..files.len() {
        let before = support.len();
        for (path, _) in files {
            let Some(found) = importers.get(path) else {
                continue; // Nothing imports it.
            };
            let only_tests = found.iter().all(|&(importer, in_test)| {
                in_test || importer.is_some_and(|importer| support.contains(importer))
            });
            if only_tests {
                support.insert(path.clone());
            }
        }
        if support.len() == before {
            break;
        }
    }
    support
}

/// What a statement such as `try list.ensureTotalCapacity(gpa, n);` calls: the path before its
/// arguments, here `list.ensureTotalCapacity`.
pub fn callee(statement: &str) -> Option<String> {
    let call = statement.trim();
    let call = call.strip_prefix("try ").unwrap_or(call).trim_start();
    let (path, _) = call.split_once('(')?;
    let path = path.trim_end();
    let is_keyword = matches!(path, "if" | "while" | "for" | "switch" | "return");
    let is_path = !path.is_empty()
        && !is_keyword
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.');
    is_path.then(|| path.to_owned())
}

/// Whether each text passes Zig's first pass, `zig ast-check`, which rejects unused names and
/// the like without compiling. None where Zig couldn't be run. The checks run side by side.
pub fn first_pass(texts: &[String]) -> Vec<Option<bool>> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(vec![None; texts.len()]);
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(texts.len()) {
            scope.spawn(|| {
                // Each pass takes a text, so no worker makes more passes than there are texts.
                for _ in 0..texts.len() {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(text) = texts.get(index) else {
                        break;
                    };
                    let mut zig = Command::new("zig");
                    zig.args(["ast-check", "--color", "off"]);
                    let passed = crate::process::status_with_input(&mut zig, text.as_bytes())
                        .ok()
                        .map(|status| status.success());
                    let mut results = results
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    results[index] = passed;
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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

/// `zig build test --fuzz=<runs>`, or the project's own command with that flag, when any source
/// has a `std.testing.fuzz` test.
pub fn fuzz_command(
    configured: Option<Vec<String>>,
    sources: &[String],
    runs: u64,
) -> Option<Vec<String>> {
    let has_tests = sources.iter().any(|text| text.contains("testing.fuzz("));
    has_tests.then(|| {
        let usual = || ["zig", "build", "test"].map(str::to_owned).to_vec();
        let mut command = configured.unwrap_or_else(usual);
        command.push(format!("--fuzz={runs}"));
        command
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_statement_names_what_it_calls() {
        assert_eq!(
            callee("try list.ensureTotalCapacity(gpa, n);").as_deref(),
            Some("list.ensureTotalCapacity")
        );
        assert_eq!(
            callee("std.log.debug(\"{d}\", .{n});").as_deref(),
            Some("std.log.debug")
        );
        assert_eq!(callee("x = f(1);"), None);
        assert_eq!(callee("if (a) return;"), None);
    }

    /// Tests, what only tests import, and what only those import are test support; a root of
    /// the build, and what code outside tests imports, aren't.
    #[test]
    fn files_only_tests_use_are_found() {
        let file = |path: &str, text: &str| (path.to_owned(), text.to_owned());
        let files = [
            file(
                "build.zig",
                "const root = b.path(\"src/root.zig\");\nconst c = b.path(\"tools/check.zig\");\n",
            ),
            file(
                "src/root.zig",
                "pub const a = @import(\"a.zig\");\npub const testing = @import(\"samples.zig\");\n\
                 test {\n    _ = @import(\"tests.zig\");\n    _ = @import(\"model.zig\");\n}\n",
            ),
            file("src/a.zig", "pub fn f() u32 {\n    return 1;\n}\n"),
            file(
                "src/samples.zig",
                "const h = @import(\"helper.zig\");\npub fn g() void {}\n",
            ),
            file("src/helper.zig", "pub fn h() void {}\n"),
            file(
                "src/tests.zig",
                "const a = @import(\"a.zig\");\ntest \"t\" {}\n",
            ),
            file("src/model.zig", "pub fn m() void {}\ntest \"m\" {}\n"),
            file(
                "tools/check.zig",
                "const s = @import(\"../src/samples.zig\");\npub fn main() void {}\n",
            ),
            file(
                "src/lone.zig",
                "// @import(\"a.zig\")\npub fn l() void {}\n",
            ),
            // Only a test imports the root of a module by its path: it is still the module's.
            file(
                "src/lone_tests.zig",
                "const l = @import(\"lone.zig\");\ntest \"l\" {}\n",
            ),
        ];
        let roots = BTreeSet::from(["src/lone.zig".to_owned()]);
        let found: Vec<String> = test_support(&files, &roots).into_iter().collect();
        assert_eq!(
            found,
            ["src/lone_tests.zig", "src/model.zig", "src/tests.zig"]
        );
        let without_tool: Vec<(String, String)> = files
            .iter()
            .filter(|(path, _)| !path.starts_with("tools"))
            .cloned()
            .collect();
        let without: Vec<String> = test_support(&without_tool, &roots).into_iter().collect();
        assert_eq!(
            without,
            [
                "src/helper.zig",
                "src/lone_tests.zig",
                "src/model.zig",
                "src/samples.zig",
                "src/tests.zig"
            ]
        );
    }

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
