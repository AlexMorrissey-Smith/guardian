//! Which language a file is in, and the checks for it. Each language finds its own comments
//! (string syntax differs), and shares the checks that only need lines and comments.

pub mod python;
pub mod rust;
pub mod swift;
mod tree;
pub mod typescript;
mod zig;

use crate::finding::{Exceptions, Finding};
use crate::registry::{Language, Registry};

/// Git pathspecs that cover every file a language here checks, for git commands that only
/// need sources. `*` matches across directories in a pathspec.
pub const PATHSPECS: [&str; 12] = [
    "*.zig", "*.rs", "*.py", "*.ts", "*.tsx", "*.mts", "*.cts", "*.js", "*.jsx", "*.mjs", "*.cjs",
    "*.swift",
];

/// The language of a file guardian checks, or None for every other file.
pub fn detect(path: &str) -> Option<Language> {
    let mut parts = path.split(['/', '\\']);
    let name = parts.next_back().unwrap_or(path);
    // Build outputs, caches and dependencies are nobody's source.
    if parts.any(|part| GENERATED_DIRECTORIES.contains(&part)) {
        return None;
    }
    // build.zig and Package.swift are the project's build configuration, which the rules
    // don't cover. A minified script is generated, whatever folder it is in.
    if name == "build.zig" || name == "Package.swift" || name.contains(".min.") {
        return None;
    }
    let extension = name.rsplit_once('.').map(|(_, extension)| extension)?;
    match extension {
        "zig" => Some(Language::Zig),
        "rs" => Some(Language::Rust),
        "py" => Some(Language::Python),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Language::TypeScript),
        "swift" => Some(Language::Swift),
        _ => None,
    }
}

/// The build caches a copy keeps, by their names in the copy.
const ZIG_CACHE: &str = ".zig-cache";
const CARGO_TARGET: &str = "target";
const SWIFT_BUILD: &str = ".build";
/// Where Zig puts its local cache when the project moves it.
const ZIG_LOCAL_CACHE: &str = "ZIG_LOCAL_CACHE_DIR";

/// Folders that hold build outputs, caches, fetched dependencies and version control:
/// nothing in them is the project's own source.
pub const GENERATED_DIRECTORIES: [&str; 25] = [
    ".git",
    ".zig-cache",
    "zig-out",
    "zig-pkg",
    "target",
    "node_modules",
    ".guardian",
    ".venv",
    "venv",
    "__pycache__",
    "site-packages",
    ".tox",
    ".mypy_cache",
    ".ruff_cache",
    ".pytest_cache",
    "dist",
    "coverage",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".build",
    ".swiftpm",
    "DerivedData",
];

/// The files that mark the root of a build.
pub const BUILD_FILES: [&str; 7] = [
    "build.zig",
    "Cargo.toml",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "package.json",
    "Package.swift",
];

/// Whether `dir` is the root of a build: it has a build file, or an Xcode project.
pub fn is_build_root(dir: &std::path::Path) -> bool {
    BUILD_FILES.iter().any(|file| dir.join(file).is_file())
        || swift::xcode::container(dir).is_some()
}

/// The language a build root builds, from its build file.
pub fn language_of_build(root: &std::path::Path) -> Option<Language> {
    if root.join("build.zig").is_file() {
        Some(Language::Zig)
    } else if root.join("Cargo.toml").is_file() {
        Some(Language::Rust)
    } else if ["pyproject.toml", "setup.py", "setup.cfg"]
        .iter()
        .any(|file| root.join(file).is_file())
    {
        Some(Language::Python)
    } else if root.join("Package.swift").is_file() || swift::xcode::container(root).is_some() {
        Some(Language::Swift)
    } else if root.join("package.json").is_file() {
        Some(Language::TypeScript)
    } else if zig::TEST_ROOTS
        .iter()
        .any(|entry| root.join(entry).is_file())
    {
        // `zig test src/root.zig` needs no build file.
        Some(Language::Zig)
    } else {
        None
    }
}

/// The error for a step a language can't run yet; `capabilities` keeps callers from asking.
const NO_STEP: &str = "guardian can't run this step for this language yet";

/// Which whole-project steps guardian can run for a language yet. A step a language lacks
/// is skipped, and the report says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub call_graph: bool,
    pub mutation: bool,
    pub fuzzing: bool,
}

/// A whole-project step that not every language has yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    CallGraph,
    Mutation,
    Fuzzing,
}

/// The language a step runs in for this build, or why it can't run there: no build file, or
/// a language guardian can't run the step for yet.
pub fn language_for(build_root: &std::path::Path, step: Step) -> Result<Language, String> {
    let language = language_of_build(build_root).ok_or_else(|| {
        format!(
            "no build file (build.zig, Cargo.toml, pyproject.toml, package.json, Package.swift, \
             .xcodeproj) \
             in {}",
            build_root.display()
        )
    })?;
    let capabilities = capabilities(language);
    let (supported, name) = match step {
        Step::CallGraph => (capabilities.call_graph, "the call graph"),
        Step::Mutation => (capabilities.mutation, "mutation testing"),
        Step::Fuzzing => (capabilities.fuzzing, "fuzzing"),
    };
    if supported {
        Ok(language)
    } else {
        Err(format!(
            "guardian doesn't run {name} for {} yet",
            language.name()
        ))
    }
}

pub fn capabilities(language: Language) -> Capabilities {
    match language {
        // Every language guardian has so far runs every step; C may start with fewer.
        Language::Zig
        | Language::Rust
        | Language::Python
        | Language::TypeScript
        | Language::Swift => Capabilities {
            call_graph: true,
            mutation: true,
            fuzzing: true,
        },
    }
}

/// Builds the LLVM IR of the project's test build into `directory`, for the call graph, and
/// returns the `.ll` files: one per root file or crate.
pub fn emit_ir(
    language: Language,
    root: &std::path::Path,
    directory: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, String> {
    match language {
        Language::Zig => zig::emit_ir(root, directory),
        Language::Rust => rust::emit_ir(root, directory),
        Language::Python | Language::TypeScript | Language::Swift => Err(NO_STEP.to_owned()),
    }
}

/// The one-token changes mutation testing tries in a file at `path`.
pub fn mutants(language: Language, path: &str, text: &str) -> Vec<crate::mutate::Mutant> {
    match language {
        Language::Zig => zig::mutants(text),
        Language::Rust => rust::mutants(path, text),
        Language::Python => python::mutants(path, text),
        Language::TypeScript => typescript::mutants(path, text),
        Language::Swift => swift::mutants(path, text),
    }
}

/// Asserts that `mutant` points at the text it replaces: the token itself, or for a
/// replaced body (labelled `fn <name> { … }`, `func <name> { … }` or `def <name>: …`), a
/// braced block or a Python block. For fuzzing; `context` goes
/// in the failure message, to replay it.
pub fn check_mutant(text: &str, mutant: &crate::mutate::Mutant, context: &str) {
    assert!(mutant.start < mutant.end, "{context}: {mutant:?}");
    assert!(mutant.line >= 1, "{context}: {mutant:?}");
    let replaced = text.get(mutant.start..mutant.end);
    let is_braced_body = ["fn ", "function ", "func "]
        .iter()
        .any(|keyword| mutant.original.starts_with(keyword));
    if is_braced_body {
        assert!(
            replaced.is_some_and(|body| body.starts_with('{') && body.ends_with('}')),
            "{context}: {mutant:?}"
        );
    } else if mutant.original.starts_with("def ") {
        assert!(
            replaced.is_some_and(|body| !body.trim().is_empty()),
            "{context}: {mutant:?}"
        );
    } else {
        assert_eq!(
            replaced,
            Some(mutant.original.as_str()),
            "{context}: {mutant:?}"
        );
    }
}

/// The build caches a project copy for mutation testing starts from: where the project keeps
/// each, and its name in the copy. Zig's local cache and Cargo's target directory can be
/// moved (`ZIG_LOCAL_CACHE_DIR`; `CARGO_TARGET_DIR` or `build.target-dir`), so each is
/// looked up where the project's builds put it.
pub fn cache_directories(
    language: Language,
    build_root: &std::path::Path,
) -> Vec<(std::path::PathBuf, &'static str)> {
    match language {
        Language::Zig => {
            let cache = std::env::var_os(ZIG_LOCAL_CACHE)
                .map_or_else(|| build_root.join(ZIG_CACHE), std::path::PathBuf::from);
            vec![(cache, ZIG_CACHE)]
        }
        Language::Rust => vec![(rust::target_directory(build_root), CARGO_TARGET)],
        Language::Python | Language::TypeScript => Vec::new(),
        Language::Swift => vec![(build_root.join(SWIFT_BUILD), SWIFT_BUILD)],
    }
}

/// What makes a build in a project copy use the copy's own cache, from
/// [`cache_directories`], even when the project moved its cache elsewhere: then every copy
/// would build into the project's, and its mutants would change the project's build.
/// `SwiftPM` always builds in the package's own `.build`, and Python and TypeScript have no
/// build cache.
pub fn copy_environment(language: Language, copy: &std::path::Path) -> Vec<(String, String)> {
    let variable = match language {
        Language::Zig => (ZIG_LOCAL_CACHE, ZIG_CACHE),
        Language::Rust => ("CARGO_TARGET_DIR", CARGO_TARGET),
        Language::Python | Language::TypeScript | Language::Swift => return Vec::new(),
    };
    let (name, directory) = variable;
    vec![(
        name.to_owned(),
        copy.join(directory).to_string_lossy().into_owned(),
    )]
}

/// Whether a line of test output names a failed or hung test, in any language's test runner:
///
/// - Rust's libtest: `test a::b ... FAILED`, and `test a::b has been running for over 60
///   seconds` for one that may be hung.
/// - pytest's summary: `FAILED tests/test_a.py::test_b - ...` and `ERROR ...`.
/// - Node's test runner: `not ok 3 - name` (TAP) and `✖ name` (spec).
/// - Zig's test runner: `1/3 a.test.b...FAIL (...)`, and the build's `error: 'a.test.b'
///   failed`.
/// - Swift: `XCTest`'s `Test Case '-[A b]' failed (...)`, and Swift Testing's `✘ Test b()`.
pub fn is_failure_line(line: &str) -> bool {
    let line = line.trim_start();
    let rust = line.starts_with("test ")
        && (line.ends_with(" ... FAILED") || line.contains(" has been running for over "));
    let python = line.starts_with("FAILED ") || line.starts_with("ERROR ");
    let node = line.starts_with("not ok ") || line.starts_with("✖ ");
    let zig =
        line.contains("...FAIL") || (line.starts_with("error: '") && line.contains("' failed"));
    // `xcodebuild` marks Swift Testing's failures with an SF Symbols glyph, not `✘`.
    let swift = (line.starts_with("Test Case '") && line.contains("' failed"))
        || line.starts_with("✘ Test ")
        || line.starts_with("\u{100884} Test ");
    rust || python || node || zig || swift
}

/// What narrows a test command to the tests that can see the file at `path` (relative to
/// `build_root`): for Rust, `-p <package>`; nothing for a file outside every package, and
/// nothing in the other languages, whose tests run whole.
pub fn test_scope(language: Language, build_root: &std::path::Path, path: &str) -> Vec<String> {
    match language {
        Language::Rust => {
            let file = build_root.join(path);
            let arguments = rust::package_arguments(build_root, &[&file]);
            if arguments.first().is_some_and(|first| first == "-p") {
                arguments
            } else {
                Vec::new()
            }
        }
        Language::Zig | Language::Python | Language::TypeScript | Language::Swift => Vec::new(),
    }
}

/// The commands that run a project's tests, fastest first. Mutation testing uses the first
/// that passes on the unchanged project.
pub fn test_commands(language: Language, build_root: &std::path::Path) -> Vec<Vec<String>> {
    match language {
        Language::Zig => zig::test_commands(build_root),
        Language::Rust => vec![vec!["cargo".to_owned(), "test".to_owned()]],
        Language::Python => python::tools::Environment::find(build_root).map_or_else(
            |_| Vec::new(),
            |environment| vec![environment.test_command()],
        ),
        Language::TypeScript => {
            let project = crate::project::Project::containing(build_root);
            let environment = typescript::tools::Environment::find(&project, build_root);
            environment.test_command(build_root).into_iter().collect()
        }
        // The debug build's tests: mutation testing builds each mutant once, in debug.
        Language::Swift => swift::tools::test_commands(build_root)
            .map(|[debug, _]| debug)
            .into_iter()
            .collect(),
    }
}

/// Environment variables for a test run in a mutation worker's copy at `copy`. Python's
/// tests import the copy, not an editable install of the original, and write no bytecode:
/// a mutant the same size as the original, written in the same second, would otherwise run
/// stale `.pyc` files.
pub fn test_environment(language: Language, copy: &std::path::Path) -> Vec<(String, String)> {
    match language {
        Language::Zig | Language::Rust | Language::Swift => Vec::new(),
        Language::TypeScript => typescript::tools::test_environment(),
        Language::Python => {
            let mut paths = Vec::new();
            if copy.join("src").is_dir() {
                paths.push(copy.join("src"));
            }
            paths.push(copy.to_path_buf());
            let joined = std::env::join_paths(paths).map_or_else(
                |_| String::new(),
                |joined| joined.to_string_lossy().into_owned(),
            );
            vec![
                ("PYTHONPATH".to_owned(), joined),
                ("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned()),
            ]
        }
    }
}

/// True when a failed test command's error output is a compile error, not a failing test.
pub fn is_compile_error(language: Language, output: &str) -> bool {
    match language {
        Language::Zig => zig::is_compile_error(output),
        // rustc reports `error[E0308]: ...`, then Cargo says the crate didn't compile.
        Language::Rust => output.contains("error[E") || output.contains("error: could not compile"),
        // A mutant that doesn't parse fails at import.
        Language::Python => output.contains("SyntaxError") || output.contains("IndentationError"),
        // A mutant Node can't parse or strip the types from fails at import.
        Language::TypeScript => {
            output.contains("SyntaxError:")
                || output.contains("ERR_INVALID_TYPESCRIPT_SYNTAX")
                || output.contains("ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX")
        }
        // Swift Build says `SwiftCompile … failed` and `Build failed`; the native build
        // system says `compile command failed` or `emit-module command failed`. A failing test
        // says none of these.
        Language::Swift => [
            "error: Build failed",
            "error: SwiftCompile ",
            "error: compile command failed",
            "error: emit-module command failed",
        ]
        .iter()
        .any(|marker| output.contains(marker)),
    }
}

/// One fuzz run: a name for the report (empty when there is one run) and its command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzCommand {
    pub name: String,
    pub argv: Vec<String>,
}

/// The fuzz runs for a build at `root` whose sources are `sources`, each trying `runs`
/// inputs; empty when it has no fuzz tests.
pub fn fuzz_commands(
    language: Language,
    root: &std::path::Path,
    files: &[(std::path::PathBuf, String)],
    runs: u64,
) -> Vec<FuzzCommand> {
    let sources: Vec<String> = files.iter().map(|(_, text)| text.clone()).collect();
    let sources = sources.as_slice();
    match language {
        Language::Zig => zig::fuzz_command(sources, runs)
            .map(|argv| FuzzCommand {
                name: String::new(),
                argv,
            })
            .into_iter()
            .collect(),
        Language::Rust => rust::fuzz_commands(root, files, runs),
        Language::Python => python::tools::fuzz_commands(root, sources),
        Language::TypeScript => typescript::tools::fuzz_commands(root, sources),
        Language::Swift => swift::tools::fuzz_commands(root, sources),
    }
}

/// A comment: its 1-based line, 1-based column of its `//`, and its text from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment<'a> {
    pub line: usize,
    pub column: usize,
    pub text: &'a str,
}

/// The build's files in `language`, relative to its root: the files guardian lints, so
/// git's ignores and build outputs are left out.
pub fn build_sources(
    project: &crate::project::Project,
    build_root: &std::path::Path,
    language: Language,
) -> Result<Vec<String>, String> {
    let relative = project
        .relative(build_root)
        .ok_or("the build root is outside the project")?;
    let found = project.sources(std::slice::from_ref(&relative))?;
    let prefix = if relative == "." {
        String::new()
    } else {
        format!("{relative}/")
    };
    // A build inside this one (a package in an app's folder) owns its own files.
    let mut owner: std::collections::HashMap<std::path::PathBuf, bool> =
        std::collections::HashMap::new();
    let mut is_own = |path: &str| -> bool {
        let parent = project
            .root
            .join(path)
            .parent()
            .map_or_else(std::path::PathBuf::new, std::path::Path::to_path_buf);
        *owner
            .entry(parent)
            .or_insert_with_key(|parent| project.build_root(parent) == build_root)
    };
    Ok(found
        .into_iter()
        .filter(|path| crate::languages::detect(path) == Some(language))
        .filter(|path| is_own(path))
        .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
        .collect())
}

/// Every finding in one file's source, after exceptions, sorted by place. `path` is the
/// file's project-relative path, which some languages read (Rust's test files).
pub fn lint(registry: &Registry, language: Language, path: &str, text: &str) -> Vec<Finding> {
    lint_waived(registry, language, path, text).findings
}

/// A finding an exception comment waived, and the 1-based line of that comment.
pub type Waived = (Finding, usize);

/// A file's findings, those exception comments waived, and its comments.
#[derive(Debug)]
pub struct Linted<'a> {
    pub findings: Vec<Finding>,
    /// Each with the 1-based line of the comment that waived it.
    pub waived: Vec<Waived>,
    pub comments: Vec<Comment<'a>>,
}

/// The findings, and those exception comments waived, with the comment that waived each.
pub fn lint_waived<'a>(
    registry: &Registry,
    language: Language,
    path: &str,
    text: &'a str,
) -> Linted<'a> {
    let (comments, mut findings) = match language {
        Language::Zig => {
            let comments = zig::comments(text);
            let findings = zig::check(registry, text, &comments);
            (comments, findings)
        }
        Language::Rust => (rust::comments(text), rust::check(registry, path, text)),
        // One parse gives Python's comments and its findings.
        Language::Python => python::check(registry, path, text),
        Language::TypeScript => typescript::check(registry, path, text),
        Language::Swift => swift::check(registry, path, text),
    };
    check_line_length(registry, text, &mut findings);
    check_debt_markers(&comments, &mut findings);

    let exceptions = match language {
        Language::Python => Exceptions::python(text),
        Language::TypeScript => Exceptions::typescript(text),
        Language::Swift => Exceptions::swift(text),
        Language::Zig | Language::Rust => Exceptions::new(text),
    };
    let mut waived = Vec::new();
    findings.retain(
        |finding| match exceptions.waiver(finding.id, finding.line) {
            Some(comment) => {
                waived.push((finding.clone(), comment));
                false
            }
            None => true,
        },
    );
    findings.sort_by_key(|finding| (finding.line, finding.column));
    Linted {
        findings,
        waived,
        comments,
    }
}

/// R11: lines over the column limit, counted in characters, with tabs expanded.
fn check_line_length(registry: &Registry, text: &str, findings: &mut Vec<Finding>) {
    let limit = usize::try_from(registry.limits.line_columns_max).expect("a u32 fits in usize");
    let tab = usize::try_from(registry.limits.tab_columns.max(1)).expect("a u32 fits in usize");
    for (index, line) in text.lines().enumerate() {
        let columns = columns_of(line, tab);
        if columns > limit {
            let message = format!("line is {columns} columns; the limit is {limit}");
            findings.push(Finding::at("R11", index + 1, limit + 1, message));
        }
    }
}

/// The columns a line takes, as a formatter counts them: a tab moves to the next multiple of
/// `tab` columns.
fn columns_of(line: &str, tab: usize) -> usize {
    line.chars().fold(0, |columns, character| {
        if character == '\t' {
            (columns / tab + 1) * tab
        } else {
            columns + 1
        }
    })
}

/// R20: `TODO`, `FIXME` and `XXX` in comments, as whole words, so `TODOs` and `\uXXXX`
/// aren't markers.
fn check_debt_markers(comments: &[Comment<'_>], findings: &mut Vec<Finding>) {
    for comment in comments {
        for marker in ["TODO", "FIXME", "XXX"] {
            for (at, _) in comment.text.match_indices(marker) {
                let before = comment.text[..at].chars().next_back();
                let after = comment.text[at + marker.len()..].chars().next();
                let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
                if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                    continue;
                }
                let column = comment.column + comment.text[..at].chars().count();
                let message = format!("{marker} comment");
                findings.push(Finding::at("R20", comment.line, column, message));
            }
        }
    }
}

/// Every check ID Zig's lint can report, so a test can confirm each is in the registry.
#[cfg(test)]
pub const REPORTED_IDS: [&str; 27] = [
    "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R11", "R12", "R20", "S1", "S2", "S3",
    "S4", "S5", "S6", "S7", "S8", "S9", "S10", "S11", "S12", "S13", "S16", "S17",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn ids(text: &str) -> Vec<&'static str> {
        let registry = registry::load().expect("the shipped registry is valid");
        lint(&registry, Language::Zig, "src/fixture.zig", text)
            .iter()
            .map(|finding| finding.id)
            .collect()
    }

    #[test]
    fn detect_picks_languages_by_extension() {
        assert_eq!(detect("src/main.zig"), Some(Language::Zig));
        assert_eq!(detect("build.zig"), None);
        assert_eq!(detect("tools/build.zig"), None);
        assert_eq!(detect("README.md"), None);
        assert_eq!(detect("Makefile"), None);
        assert_eq!(detect(".zig-cache/o/ab/dependencies.zig"), None);
        assert_eq!(detect("vendor/zig-pkg/lib/a.zig"), None);
        assert_eq!(detect("src/cache/a.zig"), Some(Language::Zig));
        assert_eq!(detect("src/lib.rs"), Some(Language::Rust));
        assert_eq!(detect("src/demo/core.py"), Some(Language::Python));
        assert_eq!(detect(".venv/lib/python3.15/site-packages/a.py"), None);
        assert_eq!(detect("src/demo/__pycache__/core.py"), None);
        assert_eq!(detect("src/app.tsx"), Some(Language::TypeScript));
        assert_eq!(detect("scripts/build.mjs"), Some(Language::TypeScript));
        assert_eq!(detect("src/index.d.ts"), Some(Language::TypeScript));
        assert_eq!(detect("node_modules/a/index.js"), None);
        assert_eq!(detect("dist/index.js"), None);
        assert_eq!(detect("public/vendor.min.js"), None);
        assert_eq!(
            detect("Sources/App/ContentView.swift"),
            Some(Language::Swift)
        );
        assert_eq!(detect("Package.swift"), None);
        assert_eq!(detect(".build/checkouts/a/Sources/a.swift"), None);
        assert_eq!(detect("DerivedData/App/Build/a.swift"), None);
    }

    /// git's pathspecs cover every language `detect` knows: a language missing from them
    /// would be invisible to the check's fingerprint and to `--changed`.
    #[test]
    fn pathspecs_cover_every_language() {
        for (path, language) in [
            ("a.zig", Language::Zig),
            ("a.rs", Language::Rust),
            ("a.py", Language::Python),
            ("a.ts", Language::TypeScript),
            ("a.tsx", Language::TypeScript),
            ("a.mts", Language::TypeScript),
            ("a.cts", Language::TypeScript),
            ("a.js", Language::TypeScript),
            ("a.jsx", Language::TypeScript),
            ("a.mjs", Language::TypeScript),
            ("a.cjs", Language::TypeScript),
            ("a.swift", Language::Swift),
        ] {
            assert_eq!(detect(path), Some(language));
            let extension = path.rsplit_once('.').expect("an extension").1;
            assert!(
                PATHSPECS.contains(&format!("*.{extension}").as_str()),
                "{path}"
            );
        }
    }

    /// Every ID a check reports is a registry entry for the language.
    #[test]
    fn reported_ids_are_in_the_registry() {
        let registry = registry::load().expect("the shipped registry is valid");
        for id in REPORTED_IDS {
            let entry = registry.find(id).expect("reported IDs are registered");
            assert!(
                entry.checked_by(Language::Zig).is_some(),
                "{id} applies to Zig"
            );
        }
    }

    /// R11 counts characters, not bytes, and fires only past the limit.
    #[test]
    fn line_length_counts_characters() {
        let at_limit = format!("// {}\n", "é".repeat(97));
        assert_eq!(ids(&at_limit), Vec::<&str>::new());
        let over = format!("// {}\n", "x".repeat(98));
        assert_eq!(ids(&over), ["R11"]);
    }

    /// A tab counts as the formatters count it: to the next multiple of four columns.
    #[test]
    fn line_length_expands_tabs() {
        assert_eq!(columns_of("\tab", 4), 6);
        assert_eq!(columns_of("ab\tc", 4), 5);
        let at_limit = format!("\t\t// {}\n", "x".repeat(89));
        assert_eq!(ids(&at_limit), Vec::<&str>::new());
        let over = format!("\t\t// {}\n", "x".repeat(90));
        assert_eq!(ids(&over), ["R11"]);
    }

    /// R20 fires on whole-word markers in comments, not in strings or inside words.
    #[test]
    fn debt_markers_are_whole_words_in_comments() {
        assert_eq!(ids("// TODO: finish\n"), ["R20"]);
        assert_eq!(ids("const a = 1; // FIXME later\n"), ["R20"]);
        assert_eq!(ids("// TODOs are tracked elsewhere\n"), Vec::<&str>::new());
        assert_eq!(
            ids("const s = \"// TODO in a string\";\n"),
            Vec::<&str>::new()
        );
        assert_eq!(ids("const s = \"\\u{XXXX}\";\n"), Vec::<&str>::new());
        assert_eq!(
            ids("    \\\\ multiline // TODO string\n"),
            Vec::<&str>::new()
        );
    }

    /// Lints every fixture in `tests/fixtures/<language>` as a file at `path`, and compares
    /// with `<name>.expected`: the legacy tool's findings on it, one `line ID` a line. Returns
    /// how many fixtures it checked, and a description of each that differs.
    fn fixture_failures(language: Language, extension: &str, path: &str) -> (usize, Vec<String>) {
        let registry = registry::load().expect("the shipped registry is valid");
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(language.name());
        let mut entries: Vec<_> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .map(|entry| entry.path())
            .filter(|file| file.extension().is_some_and(|found| found == extension))
            .collect();
        entries.sort();
        let mut failures = Vec::new();
        for fixture in &entries {
            let text = std::fs::read_to_string(fixture).expect("a fixture is readable");
            let expected_text = std::fs::read_to_string(fixture.with_extension("expected"))
                .expect("each fixture has expectations");
            let mut expected: Vec<String> = expected_text.lines().map(str::to_owned).collect();
            let mut found: Vec<String> = lint(&registry, language, path, &text)
                .iter()
                .map(|finding| format!("{} {}", finding.line, finding.id))
                .collect();
            expected.sort();
            found.sort();
            if found != expected {
                let name = fixture
                    .file_name()
                    .expect("a fixture has a name")
                    .to_string_lossy();
                failures.push(format!(
                    "{name}\n  expected {expected:?}\n  found    {found:?}"
                ));
            }
        }
        (entries.len(), failures)
    }

    /// Every Zig fixture gets exactly the legacy Zig tidy's findings, by line and ID.
    #[test]
    fn zig_fixtures_match_the_legacy_tidy() {
        let (checked, failures) = fixture_failures(Language::Zig, "zig", "src/fixture.zig");
        assert!(checked >= 28, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Every Rust fixture, taken from rust-guardrails' tests, gets exactly the legacy
    /// `cargo xtask tidy`'s findings, by line and ID.
    /// Every Swift check against fixtures marked by hand: each `// ← ID` in a `.swift` file
    /// is one finding its line must give, listed in its `.expected` file, and no others.
    #[test]
    fn swift_fixtures_match_their_expectations() {
        let (checked, failures) =
            fixture_failures(Language::Swift, "swift", "Sources/Fixture/Fixture.swift");
        assert!(checked >= 20, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Every Python check against fixtures marked by hand: each `.expected` file lists the
    /// line and ID of every finding its `.py` file must give, and no others.
    #[test]
    fn python_fixtures_match_their_expectations() {
        let (checked, failures) = fixture_failures(Language::Python, "py", "src/pkg/fixture.py");
        assert!(checked >= 20, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Every TypeScript and JavaScript check against fixtures marked by hand: each
    /// `.expected` file lists the line and ID of every finding its source must give, and no
    /// others. TSX and JavaScript fixtures go through their own grammar and rules.
    #[test]
    fn typescript_fixtures_match_their_expectations() {
        let mut checked = 0;
        let mut failures = Vec::new();
        for (extension, path) in [
            ("ts", "src/fixture.ts"),
            ("tsx", "src/fixture.tsx"),
            ("js", "src/fixture.js"),
        ] {
            let (count, found) = fixture_failures(Language::TypeScript, extension, path);
            checked += count;
            failures.extend(found);
        }
        assert!(checked >= 20, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn rust_fixtures_match_the_legacy_tidy() {
        let (checked, failures) = fixture_failures(Language::Rust, "rs", "src/fixture.rs");
        assert!(checked >= 100, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Seeded random edits of every fixture, through the whole lint and mutant selection:
    /// nothing panics, findings point inside the file, and mutants hold their tokens.
    #[test]
    fn fuzz_lint_and_mutants() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 16] = [
            "fn ",
            "{",
            "}",
            "(",
            ")",
            "\"",
            "'",
            "//",
            "\\\\",
            "\n",
            "assert(",
            "catch ",
            "while (true)",
            "error{",
            "!",
            "pub ",
        ];
        let registry = registry::load().expect("the shipped registry is valid");
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/zig");
        let fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "zig")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = random.below(fixtures.len());
            let text = random.mutate(&fixtures[fixture], &PIECES);
            let lines = text.lines().count() + 1;
            for finding in lint(&registry, Language::Zig, "src/fixture.zig", &text) {
                assert!(
                    (1..=lines).contains(&finding.line),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
                assert!(
                    finding.line_last >= finding.line,
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
            }
            for mutant in mutants(Language::Zig, "src/fixture.zig", &text) {
                assert_eq!(
                    text.get(mutant.start..mutant.end),
                    Some(mutant.original.as_str()),
                    "GUARDIAN_SEED={seed}"
                );
            }
        }
    }

    /// Seeded random edits of every Rust fixture, through the lexer, syn, the checks and the
    /// mutant finder: nothing panics, findings point inside the file, and mutants at the text
    /// they replace.
    #[test]
    fn fuzz_rust_lint() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 14] = [
            "fn ", "{", "}", "(", ")", "\"", "'", "//", "/*", "*/", "r#\"", "\\\n", "loop ",
            "impl ",
        ];
        let registry = registry::load().expect("the shipped registry is valid");
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rust");
        let fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "rs")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = random.below(fixtures.len());
            let text = random.mutate(&fixtures[fixture], &PIECES);
            let lines = text.lines().count() + 1;
            for finding in lint(&registry, Language::Rust, "src/fuzz.rs", &text) {
                assert!(
                    (1..=lines).contains(&finding.line),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
                assert!(
                    finding.line_last >= finding.line,
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
            }
            for mutant in mutants(Language::Rust, "src/fuzz.rs", &text) {
                check_mutant(&text, &mutant, &format!("GUARDIAN_SEED={seed}"));
            }
        }
    }

    /// Seeded random edits of every Python fixture, through tree-sitter-python and the
    /// checks: nothing panics, every finding points inside the file at a registered ID.
    #[test]
    fn fuzz_python_lint() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 16] = [
            "def ",
            "class ",
            ":",
            "(",
            ")",
            "\"",
            "'''",
            "#",
            "\n    ",
            "\n",
            "@",
            "*",
            "**",
            "while True:",
            "assert ",
            "except",
        ];
        let registry = registry::load().expect("the shipped registry is valid");
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python");
        let fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "py")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = random.below(fixtures.len());
            let text = random.mutate(&fixtures[fixture], &PIECES);
            let lines = text.lines().count() + 1;
            for finding in lint(&registry, Language::Python, "src/pkg/fuzz.py", &text) {
                assert!(
                    (1..=lines).contains(&finding.line),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
                assert!(finding.column >= 1, "GUARDIAN_SEED={seed}: {finding:?}");
                assert!(
                    registry.find(finding.id).is_some(),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
            }
        }
    }

    /// Seeded random edits of every TypeScript, TSX and JavaScript fixture, through
    /// tree-sitter-typescript and the checks: nothing panics, every finding points inside the
    /// file at a registered ID.
    #[test]
    fn fuzz_typescript_lint() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 18] = [
            "function ",
            "class ",
            "{",
            "}",
            "(",
            ")",
            "\"",
            "`${",
            "//",
            "/*",
            "\n",
            "=>",
            "as unknown as ",
            "!",
            "<div>",
            "while (true)",
            "assert(",
            "catch ",
        ];
        const PATHS: [&str; 3] = ["src/fuzz.ts", "src/fuzz.tsx", "src/fuzz.js"];
        let registry = registry::load().expect("the shipped registry is valid");
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript");
        let fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry.path().extension().is_some_and(|extension| {
                    ["ts", "tsx", "js"].iter().any(|kind| extension == *kind)
                })
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = random.below(fixtures.len());
            let path = PATHS[random.below(PATHS.len())];
            let text = random.mutate(&fixtures[fixture], &PIECES);
            let lines = text.lines().count() + 1;
            for finding in lint(&registry, Language::TypeScript, path, &text) {
                assert!(
                    (1..=lines).contains(&finding.line),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
                assert!(finding.column >= 1, "GUARDIAN_SEED={seed}: {finding:?}");
                assert!(
                    registry.find(finding.id).is_some(),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
            }
        }
    }

    /// Seeded random edits of every Swift fixture, through tree-sitter-swift and the checks,
    /// in both layers: nothing panics, every finding points inside the file at a registered
    /// ID.
    #[test]
    fn fuzz_swift_lint() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 18] = [
            "func ",
            "struct V: View ",
            "{",
            "}",
            "(",
            ")",
            "\"",
            "\\(",
            "//",
            "/*",
            "\n",
            "import SwiftUI\n",
            "try! ",
            "!",
            "var body: some View ",
            "while true ",
            "precondition(",
            "catch ",
        ];
        const PATHS: [&str; 3] = ["Sources/a.swift", "Tests/a.swift", "main.swift"];
        let registry = registry::load().expect("the shipped registry is valid");
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/swift");
        let fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|found| found == "swift")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let fixture = random.below(fixtures.len());
            let path = PATHS[random.below(PATHS.len())];
            let text = random.mutate(&fixtures[fixture], &PIECES);
            let lines = text.lines().count() + 1;
            for finding in lint(&registry, Language::Swift, path, &text) {
                assert!(
                    (1..=lines).contains(&finding.line),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
                assert!(finding.column >= 1, "GUARDIAN_SEED={seed}: {finding:?}");
                assert!(
                    registry.find(finding.id).is_some(),
                    "GUARDIAN_SEED={seed}: {finding:?}"
                );
            }
        }
    }

    /// An exception comment waives the finding it names.
    #[test]
    fn exceptions_are_applied() {
        assert_eq!(
            ids("// TODO: x // R20 exception: tracked in issue 12\n"),
            Vec::<&str>::new()
        );
    }

    /// A copy's build uses the copy's own cache in every language that has one, whatever
    /// the project set, so no mutant is ever built into the project's cache.
    #[test]
    fn copies_build_into_their_own_cache() {
        let copy = std::path::Path::new("/work/.guardian/mutate/0");
        let in_copy = |name: &str| copy.join(name).to_string_lossy().into_owned();
        assert_eq!(
            copy_environment(Language::Rust, copy),
            [("CARGO_TARGET_DIR".to_owned(), in_copy("target"))]
        );
        assert_eq!(
            copy_environment(Language::Zig, copy),
            [("ZIG_LOCAL_CACHE_DIR".to_owned(), in_copy(".zig-cache"))]
        );
        for language in [Language::Python, Language::TypeScript, Language::Swift] {
            assert!(copy_environment(language, copy).is_empty(), "{language:?}");
        }
        // Each variable names the cache that `cache_directories` clones into the copy.
        let root = std::path::Path::new("/work");
        let swift = cache_directories(Language::Swift, root);
        assert_eq!(swift, [(root.join(".build"), ".build")]);
        assert_eq!(cache_directories(Language::Python, root), []);
    }

    /// Each test runner's failed and hung tests are found; passing tests and summaries are
    /// not.
    #[test]
    fn failure_lines_in_every_runner() {
        let failures = [
            "test swap::ahead ... FAILED",
            "test refine::fit has been running for over 60 seconds",
            "FAILED tests/test_a.py::test_b - AssertionError",
            "ERROR tests/test_a.py::test_c",
            "not ok 3 - doubles",
            "✖ doubles (1.2ms)",
            "1/3 root.test.even...FAIL (TestUnexpectedResult)",
            "error: 'root.test.even' failed: expected true",
            "Test Case '-[DemoTests testDouble]' failed (0.002 seconds).",
            "✘ Test doubles() recorded an issue",
            "\u{100884} Test clampsBelow() recorded an issue at LibTests.swift:5:2",
        ];
        for line in failures {
            assert!(is_failure_line(line), "{line}");
        }
        let others = [
            "test swap::ahead ... ok",
            "test result: FAILED. 3 passed; 1 failed; 0 ignored",
            "ok 2 - halves",
            "Compiling demo v0.1.0",
            "1 passed, 0 failed",
        ];
        for line in others {
            assert!(!is_failure_line(line), "{line}");
        }
    }
}
