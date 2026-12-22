//! Which language a file is in, and the checks for it. Each language finds its own comments
//! (string syntax differs), and shares the checks that only need lines and comments.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

pub mod rust;
pub mod zig;

use crate::finding::{Exceptions, Finding};
use crate::registry::{Language, Registry};

/// Git pathspecs that cover every source file in these languages, and the files beside them
/// that change what is built from it, for git commands that only need those. `*` matches
/// across directories in a pathspec.
pub fn pathspecs(languages: &[Language]) -> Vec<&'static str> {
    languages
        .iter()
        .flat_map(|language| match language {
            Language::Zig => ["*.zig"].as_slice(),
            Language::Rust => ["*.rs", "*Cargo.toml", "*Cargo.lock"].as_slice(),
        })
        .copied()
        .collect()
}

/// The language of a file guardian checks, or None for every other file.
pub fn detect(path: &str) -> Option<Language> {
    let mut parts = path.split(['/', '\\']);
    let name = parts.next_back().unwrap_or(path);
    // Build outputs, caches and dependencies are nobody's source.
    if parts.any(|part| GENERATED_DIRECTORIES.contains(&part)) {
        return None;
    }
    // build.zig is the project's build configuration, which the rules don't cover.
    if name == "build.zig" {
        return None;
    }
    let extension = name.rsplit_once('.').map(|(_, extension)| extension)?;
    match extension {
        "zig" => Some(Language::Zig),
        "rs" => Some(Language::Rust),
        _ => None,
    }
}

/// Zig's local build cache, by its name in a copy.
const ZIG_CACHE: &str = ".zig-cache";
/// Where Zig puts its local cache when the project moves it.
const ZIG_LOCAL_CACHE: &str = "ZIG_LOCAL_CACHE_DIR";
/// Where Cargo builds when the project moves it.
const CARGO_TARGET_DIR: &str = "CARGO_TARGET_DIR";
const CARGO_BUILD_DIR: &str = "CARGO_BUILD_BUILD_DIR";

/// Folders that hold build outputs, caches, fetched dependencies and version control:
/// nothing in them is the project's own source.
pub const GENERATED_DIRECTORIES: [&str; 5] =
    [".git", ".zig-cache", "zig-out", "zig-pkg", ".guardian"];

/// Whether the folder `name` in `dir` holds build outputs. Unlike [`GENERATED_DIRECTORIES`],
/// Cargo's `target` is a name that source can have, so it only counts beside a `Cargo.toml`.
pub fn is_build_output(dir: &std::path::Path, name: &std::ffi::OsStr) -> bool {
    GENERATED_DIRECTORIES.iter().any(|skipped| name == *skipped)
        || (name == rust::TARGET && dir.join(rust::BUILD_FILE).is_file())
}

/// Whether the root-relative `path` is in a folder that Cargo builds in, which git may list when
/// the project doesn't ignore it.
pub fn is_in_cargo_output(root: &std::path::Path, path: &str) -> bool {
    let mut dir = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    for _ in 0..path.len() {
        let Some(part) = parts.next() else {
            break;
        };
        if parts.peek().is_none() {
            break;
        }
        if part == rust::TARGET && dir.join(rust::BUILD_FILE).is_file() {
            return true;
        }
        dir.push(part);
    }
    false
}

/// Whether `dir` is the root of a build in this language: it has its build file.
pub fn is_build_root(dir: &std::path::Path, language: Language) -> bool {
    match language {
        Language::Zig => dir.join(zig::BUILD_FILE).is_file(),
        Language::Rust => dir.join(rust::BUILD_FILE).is_file(),
    }
}

/// The language a build root builds, of those in `wanted`: Zig when it has a `build.zig`, or a
/// test root, since `zig test src/root.zig` needs no build file; else Rust when it has a
/// `Cargo.toml`.
pub fn language_of_build(root: &std::path::Path, wanted: &[Language]) -> Option<Language> {
    Language::ALL.into_iter().find(|&language| {
        let is_root = is_build_root(root, language)
            || match language {
                Language::Zig => zig::TEST_ROOTS
                    .iter()
                    .any(|entry| root.join(entry).is_file()),
                Language::Rust => false,
            };
        wanted.contains(&language) && is_root
    })
}

/// A whole-project step: the call graph, mutation testing or fuzzing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    CallGraph,
    Mutation,
    Fuzzing,
}

/// The language a step runs in for this build, of those the project wants checked, or why it
/// can't run there: no build file and no test root.
pub fn language_for(
    project: &crate::project::Project,
    build_root: &std::path::Path,
    step: Step,
) -> Result<Language, String> {
    let name = match step {
        Step::CallGraph => "the call graph",
        Step::Mutation => "mutation testing",
        Step::Fuzzing => "fuzzing",
    };
    let wanted = project.languages()?;
    assert!(!wanted.is_empty(), "every project has a language");
    language_of_build(build_root, &wanted).ok_or_else(|| {
        let files: Vec<&str> = wanted
            .iter()
            .map(|&language| build_files(language))
            .collect();
        format!(
            "no {} in {}, so {name} can't run",
            files.join(", "),
            build_root.display()
        )
    })
}

/// What a build in this language is known by, for messages.
pub fn build_files(language: Language) -> &'static str {
    match language {
        Language::Zig => "build.zig, src/root.zig or src/main.zig",
        Language::Rust => rust::BUILD_FILE,
    }
}

/// What following ownership says about one file.
#[derive(Debug, Clone, Default)]
pub struct Followed {
    pub findings: Vec<Finding>,
    /// The functions that are too long, too deep or have too many paths, so that nothing is
    /// known about them.
    pub unfollowed: Vec<String>,
}

/// What following ownership through functions and across files says about each of `paths`, all
/// in this language, by its place there.
pub fn ownership(language: Language, root: &std::path::Path, paths: &[String]) -> Vec<Followed> {
    match language {
        Language::Zig => zig::ownership::check_files(root, paths),
        // The borrow checker does this.
        Language::Rust => vec![Followed::default(); paths.len()],
    }
}

/// Why a function in this language can be one that `ownership` doesn't follow.
pub fn unfollowed_reason(language: Language) -> &'static str {
    match language {
        Language::Zig => "it is too long, has too many paths or has a labelled switch",
        Language::Rust => "the borrow checker does that",
    }
}

/// Whether [`reached`] can tell for this language which files the build compiles.
pub fn checks_reach(language: Language) -> bool {
    match language {
        Language::Zig | Language::Rust => true,
    }
}

/// Every file the build at `build_root` reaches, by its path from there, of the files inside it.
/// None when its targets can't be told.
pub fn reached(
    language: Language,
    build_root: &std::path::Path,
    inside: &[String],
) -> Option<std::collections::BTreeSet<String>> {
    match language {
        Language::Zig => zig::reach::reached(build_root, inside),
        Language::Rust => rust::reach::reached(build_root, inside),
    }
}

/// Whether a file has tests of its own.
pub fn has_tests(language: Language, text: &str) -> bool {
    match language {
        Language::Zig => text.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("test \"") || line.starts_with("test {")
        }),
        Language::Rust => text.lines().any(|line| line.trim() == "#[test]"),
    }
}

/// One program to read the call graph of.
#[derive(Debug)]
pub enum Program {
    Zig(zig::programs::Program),
    // Boxed: a Rust program carries its workspace, which is large beside a Zig one.
    Rust(Box<rust::programs::Program>),
}

impl Program {
    pub fn name(&self) -> &str {
        match self {
            Program::Zig(program) => &program.name,
            Program::Rust(program) => &program.name,
        }
    }

    /// Compiles it from `root`, without changing what the project's own builds use. What is
    /// written on the way is named after `output`.
    pub fn compile(
        &self,
        root: &std::path::Path,
        output: &std::path::Path,
    ) -> Result<Compiled, String> {
        match self {
            Program::Zig(program) => {
                let (ir, assembly) = (output.with_extension("ll"), output.with_extension("s"));
                program.emit(root, &ir, &assembly)?;
                // Both are tens of megabytes, so they're deleted as soon as they're read.
                let read = |path: &std::path::Path| {
                    let text = std::fs::read_to_string(path);
                    let text = text.map_err(|error| format!("{}: {error}", path.display()))?;
                    std::fs::remove_file(path)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    Ok::<String, String>(text)
                };
                Ok(Compiled {
                    ir: read(&ir)?,
                    assembly: read(&assembly)?,
                })
            }
            Program::Rust(program) => Ok(Compiled {
                ir: program.ir()?,
                assembly: String::new(),
            }),
        }
    }
}

/// What a program compiles to.
#[derive(Debug)]
pub struct Compiled {
    /// Its LLVM IR, of one module or several: [`Compiled::modules`].
    ir: String,
    /// Its assembly, or nothing where no stack bound is worked out from it.
    pub assembly: String,
}

impl Compiled {
    /// Each module's IR. rustc makes a program of many, and each numbers its metadata anew.
    pub fn modules(&self, language: Language) -> Vec<&str> {
        match language {
            Language::Zig => vec![&self.ir],
            // With an assembly, it is the whole program in one module.
            Language::Rust if !self.assembly.is_empty() => vec![&self.ir],
            Language::Rust => rust::digest::parts(&self.ir),
        }
    }
}

pub use rust::programs::Program as RustProgram;

/// The programs that Rust's stack bounds are worked out from, built with everything they call in
/// one module. Zig's are the call graph's own programs, which are whole already.
pub fn stack_programs(programs: Vec<Program>) -> Vec<RustProgram> {
    let rust = programs.into_iter().filter_map(|program| match program {
        Program::Zig(_) => None,
        Program::Rust(program) => Some(*program),
    });
    rust::programs::started(rust.collect())
}

/// Compiles one of them.
pub fn compile_whole(program: &RustProgram) -> Result<Compiled, String> {
    let (ir, assembly) = program.whole()?;
    Ok(Compiled { ir, assembly })
}

/// The programs that the project's tests are made from, for the call graph.
pub fn programs(
    language: Language,
    project_root: &std::path::Path,
    root: &std::path::Path,
) -> Result<Vec<Program>, String> {
    match language {
        Language::Zig => {
            let programs = zig::programs::programs(root)?;
            Ok(programs.into_iter().map(Program::Zig).collect())
        }
        Language::Rust => {
            let programs = rust::programs::programs(project_root, root)?;
            Ok(programs
                .into_iter()
                .map(Box::new)
                .map(Program::Rust)
                .collect())
        }
    }
}

/// What a statement calls, such as `std.log.debug`, when all it does is call.
pub fn callee(language: Language, statement: &str) -> Option<String> {
    match language {
        Language::Zig => zig::callee(statement),
        Language::Rust => None,
    }
}

/// Calls that only make things faster or say what happens: no test can see one taken out.
pub fn skipped_calls(language: Language) -> &'static [&'static str] {
    match language {
        Language::Zig => &zig::SKIP_CALLS,
        Language::Rust => &[],
    }
}

/// The changes mutation testing tries in the file at `path`, which tells Rust's test files.
pub fn mutants(language: Language, path: &str, text: &str) -> Vec<crate::mutate::Mutant> {
    match language {
        Language::Zig => zig::mutants(text),
        Language::Rust => rust::mutants::mutants(path, text),
    }
}

/// Where the project's own builds keep their cache. Zig's can be moved
/// (`ZIG_LOCAL_CACHE_DIR`), even to a folder inside the project.
pub fn cache_directories(
    language: Language,
    build_root: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    match language {
        Language::Zig => vec![
            std::env::var_os(ZIG_LOCAL_CACHE)
                .map_or_else(|| build_root.join(ZIG_CACHE), std::path::PathBuf::from),
        ],
        Language::Rust => vec![
            std::env::var_os(CARGO_TARGET_DIR)
                .map_or_else(|| build_root.join(rust::TARGET), std::path::PathBuf::from),
        ],
    }
}

/// Where a project copy keeps its build cache.
pub fn copy_cache(language: Language, copy: &std::path::Path) -> std::path::PathBuf {
    match language {
        Language::Zig => copy.join(ZIG_CACHE),
        Language::Rust => copy.join(rust::TARGET),
    }
}

/// What makes a build keep its cache in `cache`.
pub fn cache_environment(
    language: Language,
    cache: &std::path::Path,
) -> Vec<(String, std::path::PathBuf)> {
    match language {
        Language::Zig => vec![(ZIG_LOCAL_CACHE.to_owned(), cache.to_path_buf())],
        // The second is where newer cargo puts what it doesn't hand out, if a project moves it.
        Language::Rust => [CARGO_TARGET_DIR, CARGO_BUILD_DIR]
            .map(|name| (name.to_owned(), cache.to_path_buf()))
            .to_vec(),
    }
}

/// The dependencies a build names by a relative path that leaves the build root. A project
/// copy sits deeper, so each needs a link where that path leads from the copy.
pub fn outside_dependencies(language: Language, build_root: &std::path::Path) -> Vec<String> {
    match language {
        Language::Zig => zig::outside_dependencies(build_root),
        Language::Rust => Vec::new(),
    }
}

/// What makes a build in a project copy use the copy's own cache, even when the project moved its
/// cache elsewhere: then every copy would build into the project's, and its mutants would change
/// the project's build.
pub fn copy_environment(
    language: Language,
    copy: &std::path::Path,
) -> Vec<(String, std::path::PathBuf)> {
    cache_environment(language, &copy_cache(language, copy))
}

/// The lines of a test run's output that name a failed test, each once. nextest names one when
/// it fails and again at the end, and shows the test's own line between them.
pub fn failed_tests(language: Language, output: &str) -> Vec<&str> {
    let is_nextests = |line: &str| match language {
        Language::Zig => false,
        Language::Rust => rust::nextest::failed(line).is_some(),
    };
    let has_nextest = output.lines().any(is_nextests);
    let mut found: Vec<&str> = Vec::new();
    for line in output.lines().map(str::trim) {
        let names_one = is_failure_line(language, line) && (!has_nextest || is_nextests(line));
        if names_one && !found.contains(&line) {
            found.push(line);
        }
    }
    assert!(found.len() <= output.lines().count());
    assert!(
        !has_nextest || !found.is_empty(),
        "nextest's lines name one"
    );
    found
}

/// Whether a line of test output names a failed test. For Zig's test runner that is
/// `1/3 a.test.b...FAIL (...)`, and the build's `error: 'a.test.b' failed`. For Rust's it is
/// `test a::b ... FAILED`, or a test that has run for long and may hang.
pub fn is_failure_line(language: Language, line: &str) -> bool {
    let line = line.trim_start();
    match language {
        Language::Zig => {
            line.contains("...FAIL") || (line.starts_with("error: '") && line.contains("' failed"))
        }
        Language::Rust => {
            let is_cargos = line.starts_with("test ")
                && (line.ends_with("... FAILED") || line.contains("has been running for over"));
            is_cargos || rust::nextest::failed(line).is_some()
        }
    }
}

/// The commands that run a project's tests, fastest first. Mutation testing uses the first
/// that passes on the unchanged project.
pub fn test_commands(
    language: Language,
    build_root: &std::path::Path,
    files: &[String],
) -> Vec<Vec<String>> {
    match language {
        Language::Zig => zig::test_commands(build_root, files),
        Language::Rust => vec![vec!["cargo".to_owned(), "test".to_owned()]],
    }
}

/// True when a failed test command's error output is a compile error, not a failing test.
pub fn is_compile_error(language: Language, output: &str) -> bool {
    match language {
        Language::Zig => zig::is_compile_error(output),
        Language::Rust => output.contains("error: could not compile"),
    }
}

/// One command of a fuzz run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzCommand {
    /// Which of the build's runs it is, or nothing when it has only one.
    pub name: String,
    pub argv: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub directory: std::path::PathBuf,
    /// It stops after this long, if it hasn't tried every input by then.
    pub seconds_max: Option<u64>,
    /// It tries no input: it builds what the commands after it run.
    pub is_build: bool,
}

/// What there is to fuzz in a build.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fuzzing {
    pub commands: Vec<FuzzCommand>,
    /// What can't be run here, with the reason.
    pub skipped: Vec<String>,
    /// What is as it was when it passed, so it isn't run.
    pub kept: Vec<String>,
}

/// What of a build's fuzzing has changed since it passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzLeft {
    /// The packages whose fuzz tests are to run. None for all of them.
    pub packages: Option<Vec<String>>,
    /// Whether cargo-fuzz's targets are to run.
    pub has_targets: bool,
}

/// The fuzz runs for the build in `build_root`, whose sources are `files`, each trying `runs`
/// inputs; none when it has no fuzz tests. `configured` is the project's own command for them,
/// if it has one. With `left`, only what changed since it passed, which is known for Rust alone:
/// Zig's build doesn't run again what it has run.
pub fn fuzzing(
    language: Language,
    (project_root, build_root): (&std::path::Path, &std::path::Path),
    configured: Option<Vec<String>>,
    files: &[(std::path::PathBuf, String)],
    runs: u64,
    left: Option<&FuzzLeft>,
) -> Result<Fuzzing, String> {
    match language {
        Language::Zig => {
            let sources: Vec<String> = files.iter().map(|(_, text)| text.clone()).collect();
            let command = zig::fuzz_command(configured, &sources, runs);
            let command = command.map(|argv| FuzzCommand {
                name: String::new(),
                seconds_max: None,
                argv,
                environment: Vec::new(),
                directory: build_root.to_path_buf(),
                is_build: false,
            });
            Ok(Fuzzing {
                commands: command.into_iter().collect(),
                ..Fuzzing::default()
            })
        }
        Language::Rust => {
            rust::fuzz::runs((project_root, build_root), configured, files, runs, left)
        }
    }
}

/// Whether a line of a fuzz run's output says that an input failed, besides those that say one
/// was saved. Rust's seeded tests save none.
pub fn is_failed_input(language: Language, line: &str) -> bool {
    match language {
        Language::Zig => false,
        Language::Rust => line.starts_with("test ") && line.ends_with("... FAILED"),
    }
}

/// The path of the failing input that a line of a fuzz run's output says it saved.
pub fn saved_input(language: Language, line: &str) -> Option<&str> {
    match language {
        Language::Zig => zig::saved_input(line),
        Language::Rust => rust::fuzz::saved_input(line),
    }
}

/// How to make a failing input part of the tests.
pub fn keep_input_hint(language: Language) -> &'static str {
    match language {
        Language::Zig => {
            "Put each beside its test and in its options, \
             `.corpus = &.{@embedFile(\"<name>\")}`, so every test run tries it"
        }
        Language::Rust => "Add a test that reads each with `include_bytes!`",
    }
}

/// Comments that tell another tool to skip code. An exception handed to one can't be judged stale
/// by guardian's lint.
pub fn tool_ignores(language: Language) -> &'static [&'static str] {
    match language {
        Language::Zig => &["zig fmt: off"],
        Language::Rust => &["rustfmt::skip"],
    }
}

/// A comment: its 1-based line, 1-based column of its `//`, and its text from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment<'a> {
    pub line: usize,
    pub column: usize,
    pub text: &'a str,
}

/// The reasons of the compiler's own exceptions, as comments the exception reader can take:
/// for Rust, each `#[expect(..., reason = "...")]`, at the line the attribute starts on.
pub fn attribute_exceptions(language: Language, text: &str) -> Vec<Comment<'_>> {
    match language {
        Language::Zig => Vec::new(),
        Language::Rust => rust::expect_reasons(text)
            .into_iter()
            .map(|(line, reason)| Comment {
                line,
                column: 1,
                text: reason,
            })
            .collect(),
    }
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
            .or_insert_with_key(|parent| project.build_root(parent, &[language]) == build_root)
    };
    Ok(found
        .into_iter()
        .filter(|path| crate::languages::detect(path) == Some(language))
        .filter(|path| is_own(path))
        .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
        .collect())
}

/// Every finding in one file's source, after exceptions, sorted by place.
/// `path` is the file's, from the project's root: Rust's test files are known by it.
pub fn lint(registry: &Registry, language: Language, path: &str, text: &str) -> Vec<Finding> {
    lint_waived(registry, language, path, text).findings
}

/// Whether a function's name says it is setup, which may allocate (R3): `main`, or one of the
/// prefixes as a whole word, so not `initialRequest`, but `initialize` too.
pub fn is_setup_name(prefixes: &[String], name: &str) -> bool {
    assert!(prefixes.iter().all(|prefix| !prefix.is_empty()));
    name == "main"
        || prefixes.iter().any(|prefix| {
            name.strip_prefix(prefix.as_str()).is_some_and(|rest| {
                let goes_on = rest.starts_with(|next: char| next.is_ascii_lowercase());
                !goes_on || rest.starts_with("ialize") || rest.starts_with("ialise")
            })
        })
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
    /// Why the file couldn't be parsed. Then `findings` has only what needs no syntax tree.
    pub unparsed: Option<String>,
}

/// The findings, and those exception comments waived, with the comment that waived each.
pub fn lint_waived<'a>(
    registry: &Registry,
    language: Language,
    path: &str,
    text: &'a str,
) -> Linted<'a> {
    let (comments, checked) = match language {
        Language::Zig => {
            let comments = zig::comments(text);
            let findings = zig::check(registry, text, &comments);
            (comments, Ok(findings))
        }
        Language::Rust => (rust::comments(text), rust::check(registry, path, text)),
    };
    let (mut findings, unparsed) = match checked {
        Ok(findings) => (findings, None),
        Err(reason) => (Vec::new(), Some(reason)),
    };
    check_line_length(registry, text, &mut findings);
    check_debt_markers(&comments, &mut findings);

    let exceptions = Exceptions::new(text);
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
    for finding in &mut findings {
        if exceptions.lacks_reason(finding.id, finding.line) {
            finding
                .message
                .push_str("; its exception needs a reason of four words or more");
        }
    }
    findings.sort_by_key(|finding| (finding.line, finding.column));
    Linted {
        findings,
        waived,
        comments,
        unparsed,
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

/// R20: the debt markers in comments, as whole words, so a plural or a `\u` escape isn't one.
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

/// Every check ID a language's lint can report, so a test can confirm each is in the registry.
#[cfg(test)]
fn reported_ids(language: Language) -> &'static [&'static str] {
    match language {
        Language::Zig => &ZIG_IDS,
        Language::Rust => &RUST_IDS,
    }
}

#[cfg(test)]
const ZIG_IDS: [&str; 34] = [
    "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R11", "R12", "R20", "S1", "S2", "S3",
    "S4", "S5", "S6", "S7", "S8", "S9", "S10", "S11", "S12", "S13", "S16", "S17", "S26", "S27",
    "R10", "R24", "S18", "S28", "S29",
];

#[cfg(test)]
const RUST_IDS: [&str; 28] = [
    "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R12", "R20", "S1", "S2",
    "S3", "S4", "S6", "S7", "S8", "S9", "S10", "S16", "S17", "S18", "S26", "S28", "S29",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    #[test]
    fn only_rust_names_a_failed_fuzz_test() {
        let failed = "test tests::fuzz_a ... FAILED";
        assert!(is_failed_input(Language::Rust, failed));
        assert!(!is_failed_input(Language::Zig, failed));
        assert!(!is_failed_input(
            Language::Rust,
            "test tests::fuzz_a ... ok"
        ));
        assert!(!is_failed_input(Language::Rust, "note: a ... FAILED"));
    }

    fn ids(text: &str) -> Vec<&'static str> {
        let registry = registry::load().expect("the shipped registry is valid");
        lint(&registry, Language::Zig, "src/a.zig", text)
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
        assert_eq!(detect("build.rs"), Some(Language::Rust));
        // A module can have the name of Cargo's folder.
        assert_eq!(detect("src/target/mod.rs"), Some(Language::Rust));
        assert_eq!(detect("src/main.py"), None);
    }

    /// git's pathspecs cover what `detect` knows: a file missing from them would be
    /// invisible to the check's fingerprint and to `--changed`.
    #[test]
    fn pathspecs_cover_every_language() {
        for language in Language::ALL {
            let sources = pathspecs(&[language])[0].replace('*', "a");
            assert_eq!(detect(&sources), Some(language));
        }
        assert_eq!(pathspecs(&Language::ALL).len(), 4);
    }

    /// Every ID a check reports is a registry entry for the language.
    #[test]
    fn reported_ids_are_in_the_registry() {
        let registry = registry::load().expect("the shipped registry is valid");
        for language in Language::ALL {
            for id in reported_ids(language) {
                let entry = registry.find(id).expect("reported IDs are registered");
                assert!(
                    entry.checked_by(language).is_some(),
                    "{id} applies to {}",
                    language.name()
                );
            }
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

    /// Lints every fixture in `tests/fixtures/<language>`, and compares
    /// with `<name>.expected`: the findings it must give, one `line ID` a line, or one
    /// `line:column ID` where the columns matter. Returns
    /// how many fixtures it checked, and a description of each that differs.
    fn fixture_failures(language: Language, extension: &str) -> (usize, Vec<String>) {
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
            let has_columns = expected_text.contains(':');
            let mut found: Vec<String> = lint(&registry, language, "src/fixture", &text)
                .iter()
                .map(|finding| {
                    let column = if has_columns {
                        format!(":{}", finding.column)
                    } else {
                        String::new()
                    };
                    format!("{}{column} {}", finding.line, finding.id)
                })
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

    /// Every Zig fixture gets exactly the findings beside it, by line and ID.
    #[test]
    fn zig_fixtures_give_their_findings() {
        let (checked, failures) = fixture_failures(Language::Zig, "zig");
        assert!(checked >= 28, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// Every Rust fixture gets exactly the findings beside it. All but those with columns came
    /// with the checks, from the tool they were written for.
    #[test]
    fn rust_fixtures_give_their_findings() {
        let (checked, failures) = fixture_failures(Language::Rust, "rs");
        assert!(checked >= 114, "only {checked} fixtures found");
        assert!(
            failures.is_empty(),
            "{} fixture(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// A Rust file that can't be parsed gets the checks that need no syntax tree, and says why
    /// it got no others. One that nests as deep as it may is parsed, on whatever stack.
    #[test]
    fn unparsed_rust_files_say_so() {
        let registry = registry::load().expect("the shipped registry is valid");
        let linted = |text: &str| {
            let linted = lint_waived(&registry, Language::Rust, "src/a.rs", text);
            let ids: Vec<&str> = linted.findings.iter().map(|finding| finding.id).collect();
            (ids.join(" "), linted.unparsed)
        };
        let (ids, reason) = linted("// TODO: more\nfn f() {\n    loop {}\n");
        assert_eq!(ids, "R20");
        assert!(reason.is_some_and(|reason| reason.starts_with("line 2: ")));
    }

    /// Every way to nest is parsed as deep as the guard allows, whatever stack the caller has,
    /// and refused deeper than that.
    #[test]
    fn rust_nesting_is_bounded() {
        // Each is `start`, `open` many times, `middle`, `close` as many, `end`.
        const WAYS: [[&str; 5]; 14] = [
            ["const A: u8 = ", "(", "1", ")", ";"],
            ["const A: u8 = ", "!", "1", "", ";"],
            ["const A: u8 = ", "{", "1", "}", ";"],
            ["const A: u8 = ", "1 + ", "1", "", ";"],
            ["const A: u8 = ", "", "a", ".a()", ";"],
            ["const A: u8 = ", "", "a", "()", ";"],
            ["const A: u8 = ", "a(", "1", ")", ";"],
            ["const A: u8 = ", "a![", "1", "]", ";"],
            ["const A: u8 = ", "|| ", "1", "", ";"],
            ["const A: u8 = ", "match a { _ => ", "1", "}", ";"],
            ["const A: u8 = ", "if a { 1 } else ", "{ 2 }", "", ";"],
            ["type A = ", "&", "u8", "", ";"],
            ["type A = ", "B<", "u8", ">", ";"],
            ["", "mod a { ", "fn f() {}", " }", "\n"],
        ];
        let registry = registry::load().expect("the shipped registry is valid");
        let unparsed =
            |text: &str| lint_waived(&registry, Language::Rust, "src/a.rs", text).unparsed;
        for [start, open, middle, close, end] in WAYS {
            let nested = |count: usize| {
                let (open, close) = (open.repeat(count), close.repeat(count));
                format!("{start}{open}{middle}{close}{end}")
            };
            let mut count = rust::NESTING_MAX;
            while rust::nesting(&nested(count)).depth > rust::NESTING_MAX {
                count -= 1;
            }
            assert!(count * 4 > rust::NESTING_MAX, "{open}{close}: {count}");
            assert_eq!(unparsed(&nested(count)), None, "{open}{close} {count} deep");
            let reason = unparsed(&nested(9_999)).unwrap_or_default();
            assert!(
                reason.contains("nested more than"),
                "{open}{close}: {reason}"
            );
        }
    }

    /// The text of every fixture in this folder with this extension.
    fn fixtures(folder: &str, extension: &str) -> Vec<String> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let directory = root.join("tests/fixtures").join(folder);
        let entries = std::fs::read_dir(&directory).expect("the fixtures exist");
        let paths = entries.flatten().map(|entry| entry.path());
        let texts = paths
            .filter(|path| path.extension().is_some_and(|found| found == extension))
            .filter_map(|path| std::fs::read_to_string(path).ok());
        let texts: Vec<String> = texts.collect();
        assert!(!texts.is_empty(), "{folder} has fixtures");
        texts
    }

    /// Seeded random edits of every Rust fixture, through the lexer, syn, the checks and the
    /// mutants: nothing panics, findings point inside the file, and mutants hold their text.
    #[test]
    fn fuzz_rust_lint() {
        use crate::testing::{check, ensure};
        const PIECES: [&str; 14] = [
            "fn ", "{", "}", "(", ")", "\"", "'", "//", "/*", "*/", "r#\"", "\\\n", "loop ",
            "impl ",
        ];
        let registry = registry::load().expect("the shipped registry is valid");
        let fixtures = fixtures("rust", "rs");
        check("rust lint and mutants", |generator| {
            let fixture = generator.pick(&fixtures)?;
            let text = generator.mutate(fixture, &PIECES)?;
            let lines = text.lines().count() + 1;
            for finding in lint(&registry, Language::Rust, "src/fuzz.rs", &text) {
                ensure(
                    (1..=lines).contains(&finding.line) && finding.line_last >= finding.line,
                    || format!("{finding:?} in {text:?}"),
                )?;
            }
            for mutant in mutants(Language::Rust, "src/fuzz.rs", &text) {
                let changed = text.get(mutant.start..mutant.end);
                ensure(changed == Some(mutant.original.as_str()), || {
                    format!("{mutant:?} in {text:?}")
                })?;
            }
            Ok(())
        });
    }

    /// Seeded random edits of every fixture, through the whole lint and mutant selection:
    /// nothing panics, findings point inside the file, and mutants hold their tokens.
    /// Zig that goes through the motions, and beside it Zig that does the work.
    #[test]
    fn zig_dodges_are_told_from_work() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let found = |body: &str, id: &str| {
            let text = format!("fn f(a: u32, b: i32) void {{\n    {body}\n}}\n");
            let findings = lint(&registry, Language::Zig, "src/a.zig", &text);
            findings
                .iter()
                .any(|found| found.id == id && !found.whole_file)
        };
        for (body, id) in [
            ("while (i < 18446744073709551615) : (i += 1) {}", "R2"),
            ("while (i < std.math.maxInt(u64)) : (i += 1) {}", "R2"),
            ("while (i < a) : (i += 0) {}", "S26"),
            ("assert(a >= 0);", "R5"),
            ("assert(1 < 2);", "R5"),
            ("assert(a < 9 or a >= 9);", "R5"),
            ("const c = g() catch 0;", "R7"),
            ("if (g()) |_| {} else |_| {}", "R7"),
        ] {
            assert!(found(body, id), "{body}");
        }
        for (body, id) in [
            ("while (i < 4096) : (i += 1) {}", "R2"),
            ("while (i < std.math.maxInt(u8)) : (i += 1) {}", "R2"),
            ("while (i < a) : (i += 1) {}", "S26"),
            ("assert(b >= 0);", "R5"),
            ("assert(a < 2);", "R5"),
            ("assert(a < 9 or a >= 10);", "R5"),
            ("assert(a < 9 or b >= 9);", "R5"),
            ("const c = g() catch 0; // An empty file has none.", "R7"),
            ("const c = g() catch |e| handle(e);", "R7"),
            ("if (g()) |_| {} else |e| log(e);", "R7"),
            ("if (g()) |_| return error.TooEasy else |_| {}", "R7"),
            ("if (g()) |_| {} else |_| {} // It was only a hint.", "R7"),
        ] {
            assert!(!found(body, id), "{body}");
        }
    }

    #[test]
    fn a_setup_name_is_a_whole_word() {
        let prefixes = ["init".to_owned(), "new".to_owned()];
        for name in [
            "main",
            "init",
            "initCapacity",
            "init_all",
            "initialize",
            "new2",
        ] {
            assert!(is_setup_name(&prefixes, name), "{name}");
        }
        for name in ["initialRequest", "newest", "reinit", "f"] {
            assert!(!is_setup_name(&prefixes, name), "{name}");
        }
    }

    /// One failure is one line, whichever runner says so.
    #[test]
    fn a_failed_test_is_named_once() {
        let own = "test tests::wrong ... FAILED";
        let nextests = "FAIL [   0.010s] (1/1) bad tests::wrong";
        let output = format!("   {nextests}\n  {own}\n   {nextests}\n");
        assert_eq!(failed_tests(Language::Rust, &output), [nextests]);
        assert_eq!(failed_tests(Language::Rust, own), [own]);
        assert_eq!(failed_tests(Language::Rust, "ok\n"), Vec::<&str>::new());
    }

    #[test]
    fn fuzz_lint_and_mutants() {
        use crate::testing::{check, ensure};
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
        let fixtures = fixtures("zig", "zig");
        check("lint and mutants", |generator| {
            let fixture = generator.pick(&fixtures)?;
            let text = generator.mutate(fixture, &PIECES)?;
            let lines = text.lines().count() + 1;
            let path = ["a.zig".to_owned()];
            let mut followed = zig::ownership::check(&path, |_| Some(text.clone()));
            let mut findings = lint(&registry, Language::Zig, "a.zig", &text);
            findings.append(&mut followed[0].findings);
            for finding in findings {
                ensure(
                    (1..=lines).contains(&finding.line) && finding.line_last >= finding.line,
                    || format!("{finding:?} in {text:?}"),
                )?;
            }
            // What a mutant says it changes is in what it changes: the same, or for a removed
            // statement, its line.
            for mutant in mutants(Language::Zig, "a.zig", &text) {
                let changed = text.get(mutant.start..mutant.end);
                ensure(
                    changed.is_some_and(|changed| {
                        changed == mutant.original
                            || (mutant.replacement.is_empty() && changed.contains(&mutant.original))
                    }),
                    || format!("{mutant:?} in {text:?}"),
                )?;
            }
            Ok(())
        });
    }

    /// An exception comment waives the finding it names.
    #[test]
    fn exceptions_are_applied() {
        assert_eq!(
            ids("// TODO: x // R20 exception: tracked in issue 12\n"),
            Vec::<&str>::new()
        );
    }

    /// A copy's build uses the copy's own cache, whatever the project set, so no mutant is
    /// ever built into the project's cache.
    #[test]
    fn copies_build_into_their_own_cache() {
        let copy = std::path::Path::new("/work/.guardian/mutate/0");
        let in_copy = copy.join(".zig-cache");
        assert_eq!(
            copy_environment(Language::Zig, copy),
            [("ZIG_LOCAL_CACHE_DIR".to_owned(), in_copy)]
        );
    }

    /// Zig's failed tests are found; passing tests and summaries are not.
    #[test]
    fn failure_lines_in_the_zig_runner() {
        let failures = [
            "1/3 root.test.even...FAIL (TestUnexpectedResult)",
            "error: 'root.test.even' failed: expected true",
        ];
        for line in failures {
            assert!(is_failure_line(Language::Zig, line), "{line}");
        }
        let others = [
            "1/3 root.test.even...OK",
            "Build Summary: 3/3 steps succeeded",
            "1 passed, 0 failed",
        ];
        for line in others {
            assert!(!is_failure_line(Language::Zig, line), "{line}");
        }
    }
}
