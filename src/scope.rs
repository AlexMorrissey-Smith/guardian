//! `guardian scope`: what guardian takes the project to be, before it checks any of it. The
//! languages and where they were chosen, each build, the folders checked, what is left out and
//! why, and what looks wrong. The first `check` of a project prints it too.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::base::Base;
use crate::check;
use crate::config;
use crate::languages::{self, rust::cargo};
use crate::project::Project;
use crate::reach;
use crate::registry::Language;
use crate::report::{FileFindings, append};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Rows shown in each list before "... and N more"; `--files` shows them all.
const ROWS_MAX: usize = 20;
/// Folders are shown this deep, so that `crates/app/src/deep` counts under `crates/app`.
const FOLDER_DEPTH: usize = 2;
/// Languages a project can have beside those guardian checks, by their files' extensions.
const OTHER_LANGUAGES: [(&str, &[&str]); 11] = [
    ("C and C++", &["c", "h", "cc", "cpp", "cxx", "hpp"]),
    ("C#", &["cs"]),
    ("Go", &["go"]),
    ("Java", &["java"]),
    ("JavaScript", &["js", "jsx", "mjs", "cjs"]),
    ("Kotlin", &["kt", "kts"]),
    ("Objective-C", &["m", "mm"]),
    ("Python", &["py"]),
    ("Ruby", &["rb"]),
    ("Swift", &["swift"]),
    ("TypeScript", &["ts", "tsx", "mts", "cts"]),
];

/// Files of one kind that aren't checked, and why.
#[derive(Debug, PartialEq, Eq)]
struct LeftOut {
    why: String,
    paths: Vec<String>,
}

#[derive(Debug)]
struct Scope {
    languages: Vec<Language>,
    chosen_by: &'static str,
    /// Each build: its folder, its language and how many files are in it. The main one is first.
    builds: Vec<(String, Language, usize)>,
    /// Checked files that are in no build, so that only the per-file rules see them.
    unbuilt: Vec<String>,
    /// Checked files in a build that its compiler never reaches.
    unreached: Vec<String>,
    checked: Vec<String>,
    left_out: Vec<LeftOut>,
    /// Checked files that say when they are built, with their `#![cfg(..)]`.
    conditional: Vec<String>,
    /// How many files there are in each language that guardian has no rules for.
    without_rules: Vec<String>,
    base: Option<(Base, usize)>,
    problems: Vec<String>,
}

pub fn command(arguments: &[String]) -> Result<ExitCode, String> {
    let shows_files = match arguments {
        [] => false,
        [flag] if flag == "--files" => true,
        _ => return Err("usage: guardian scope [--files]".to_owned()),
    };
    let cwd = std::env::current_dir().and_then(|path| path.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    assert!(cwd.is_absolute(), "it was made canonical");
    let project = Project::containing(&cwd);
    assert!(cwd.starts_with(&project.root), "a project holds the folder");
    let (text, is_right) = describe(&project, &cwd, shows_files)?;
    print!("{text}");
    Ok(if is_right {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The scope as text, and whether nothing in it looks wrong.
pub fn describe(
    project: &Project,
    cwd: &Path,
    shows_files: bool,
) -> Result<(String, bool), String> {
    let scope = find(project, cwd)?;
    let text = render(&project.root, &scope, shows_files);
    assert!(text.ends_with('\n'), "each row is a whole line");
    assert!(!text.is_empty(), "there is always a project to name");
    Ok((text, scope.problems.is_empty()))
}

/// Why a check of this build would test nothing though there is something to test: its build
/// file is for a language that wasn't chosen.
pub fn mismatch(build_root: &Path, wanted: &[Language]) -> Option<String> {
    assert!(!wanted.is_empty(), "every project has a language");
    if languages::language_of_build(build_root, wanted).is_some() {
        return None;
    }
    let mut others = Language::ALL.into_iter();
    let missed = others
        .find(|&other| !wanted.contains(&other) && languages::is_build_root(build_root, other))?;
    assert!(!wanted.contains(&missed), "it would have been found above");
    let names: Vec<&str> = wanted.iter().map(|language| language.name()).collect();
    Some(format!(
        "this is a {} build, but the project only chooses {}, so nothing would be tested; add \
         \"{}\" to `languages` in {}",
        missed.name(),
        names.join(" and "),
        missed.name(),
        config::FILE
    ))
}

/// Why a check would leave something untested for want of a build: this build is in a language
/// that wasn't chosen, there is none here, or a chosen language has sources and no build
/// anywhere. None when all is well, or the project says it has nothing to build.
pub fn untested(
    project: &Project,
    build_root: &Path,
    wanted: &[Language],
) -> Result<Option<String>, String> {
    assert!(build_root.starts_with(&project.root));
    if let Some(reason) = mismatch(build_root, wanted) {
        return Ok(Some(reason));
    }
    if config::expects_no_build(&project.root)? {
        return Ok(None);
    }
    let advice = format!(
        "if that is meant, put `no_build = true` in {}",
        config::FILE
    );
    if languages::language_of_build(build_root, wanted).is_none() {
        let reason = format!("there is no build here, so `check` runs no tests; {advice}");
        return Ok(Some(reason));
    }
    let sources = project.sources(&[".".to_owned()])?;
    for &language in wanted {
        let own = sources.iter();
        let mut own = own.filter(|path| languages::detect(path) == Some(language));
        if own.next().is_some() && !has_build(project, language)? {
            let name = language.name();
            let reason = format!("there are {name} files but no {name} build to test them");
            return Ok(Some(format!("{reason}; {advice}")));
        }
    }
    Ok(None)
}

/// Whether any folder of the project is the root of a build in this language.
fn has_build(project: &Project, language: Language) -> Result<bool, String> {
    let files = project.files()?;
    assert!(files.is_sorted(), "they are listed in order");
    assert!(files.iter().all(|path| !path.starts_with('/')));
    // Every folder that holds a file, up to the project's own, which is empty.
    let above = |path| Path::new(path).ancestors().skip(1);
    let folders: BTreeSet<&Path> = files.iter().flat_map(above).collect();
    assert!(folders.len() >= usize::from(!files.is_empty()));
    let mut folders = folders.into_iter();
    Ok(folders.any(|folder| {
        let folder = project.root.join(folder);
        languages::language_of_build(&folder, &[language]).is_some()
    }))
}

fn find(project: &Project, cwd: &Path) -> Result<Scope, String> {
    let wanted = project.languages()?;
    let everywhere = [".".to_owned()];
    let checked = project.sources(&everywhere)?;
    let left_out = left_out(project, &wanted, &checked)?;
    let main = project.build_root(cwd, &wanted);
    let (builds, unbuilt) = builds(project, &main, &wanted, &checked);
    assert!(unbuilt.len() <= checked.len());
    let mut scope = Scope {
        chosen_by: chosen_by(project)?,
        builds,
        unbuilt,
        unreached: unreached(project, &checked)?,
        conditional: conditional(project, &checked),
        without_rules: without_rules(project)?,
        base: if project.git {
            let base = check::default_base(&project.root);
            let changed = check::changed_sources(&project.root, &base.commit, &wanted)?;
            let own = changed.iter().filter(|path| checked.contains(path)).count();
            Some((base, own))
        } else {
            None
        },
        languages: wanted,
        checked,
        left_out,
        problems: Vec::new(),
    };
    scope.problems = problems(project, &main, &scope)?;
    assert!(scope.unreached.len() <= scope.checked.len());
    Ok(scope)
}

/// The checked Rust files that are built only under a condition of their own, such as another
/// target: here they can compile to nothing, and then no test in them runs.
fn conditional(project: &Project, checked: &[String]) -> Vec<String> {
    assert!(project.root.is_absolute(), "each is read from there");
    let condition = |path: &String| {
        if languages::detect(path) != Some(Language::Rust) {
            return None;
        }
        let text = std::fs::read_to_string(project.root.join(path)).ok()?;
        // Attributes of the file come before its first item.
        let mut head = text
            .lines()
            .take_while(|line| line.is_empty() || line.starts_with("//") || line.starts_with("#!"));
        let found = head.find(|line| line.starts_with("#![cfg("))?;
        Some(format!("{path}: {found}"))
    };
    let found: Vec<String> = checked.iter().filter_map(condition).collect();
    assert!(found.len() <= checked.len());
    found
}

/// How many files the project has in each language that guardian has no rules for.
fn without_rules(project: &Project) -> Result<Vec<String>, String> {
    let ignored = config::ignored(&project.root)?;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for path in project.files()? {
        let extension = Path::new(&path)
            .extension()
            .and_then(|found| found.to_str());
        let known = OTHER_LANGUAGES
            .iter()
            .find(|(_, extensions)| extension.is_some_and(|found| extensions.contains(&found)));
        if let Some((name, _)) = known.filter(|_| !config::is_in(&ignored, &path)) {
            *counts.entry(name).or_default() += 1;
        }
    }
    assert!(counts.len() <= OTHER_LANGUAGES.len());
    assert!(counts.values().all(|&count| count > 0));
    let rows = counts.iter();
    Ok(rows
        .map(|(name, count)| format!("{name} {count}"))
        .collect())
}

fn chosen_by(project: &Project) -> Result<&'static str, String> {
    if config::languages(&project.root)?.is_some() {
        return Ok("`languages` in guardian.toml");
    }
    if project.chosen_languages()?.is_some() {
        return Ok("the title of AGENTS.md");
    }
    let mut all = Language::ALL.into_iter();
    let built = all.find(|&language| languages::is_build_root(&project.root, language));
    let guessed = project.languages()?;
    assert_eq!(guessed.len(), 1, "with no choice made there is one guess");
    assert!(built.is_none_or(|language| guessed == [language]));
    Ok(if built.is_some() {
        "the build file at the root"
    } else {
        "nothing: a guess, as no setting or build file says"
    })
}

/// The source files guardian knows how to check but won't, by the reason. What git ignores isn't
/// listed: git doesn't say what is in it.
fn left_out(
    project: &Project,
    wanted: &[Language],
    checked: &[String],
) -> Result<Vec<LeftOut>, String> {
    let ignored = config::ignored(&project.root)?;
    assert!(checked.is_sorted(), "it is searched below");
    let mut by_reason: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in project.files()? {
        let Some(language) = languages::detect(&path) else {
            continue;
        };
        if checked.binary_search(&path).is_ok() || !project.root.join(&path).is_file() {
            continue;
        }
        let folder = ignored.iter().find(|folder| path.starts_with(*folder));
        let why = if let Some(folder) = folder {
            format!("`ignore` names {folder}")
        } else if !wanted.contains(&language) {
            format!("{} isn't chosen", language.name())
        } else {
            "in a folder that Cargo builds in".to_owned()
        };
        by_reason.entry(why).or_default().push(path);
    }
    assert!(by_reason.values().all(|paths| !paths.is_empty()));
    let groups = by_reason.into_iter();
    Ok(groups.map(|(why, paths)| LeftOut { why, paths }).collect())
}

/// Each build that holds a checked file, the main one first, and the files in none.
fn builds(
    project: &Project,
    main: &Path,
    wanted: &[Language],
    checked: &[String],
) -> (Vec<(String, Language, usize)>, Vec<String>) {
    assert!(
        main.starts_with(&project.root),
        "the main build is the project's"
    );
    let mut keys = BuildKeys::default();
    let main_language = languages::language_of_build(main, wanted);
    let main_key = main_language.map(|language| keys.of(main, language));
    let mut counts: BTreeMap<(PathBuf, Language), usize> = BTreeMap::new();
    let mut unbuilt = Vec::new();
    for path in checked {
        let absolute = project.root.join(path);
        let (Some(language), Some(folder)) = (languages::detect(path), absolute.parent()) else {
            continue;
        };
        let root = project.build_root(folder, &[language]);
        if languages::language_of_build(&root, &[language]) == Some(language) {
            *counts.entry(keys.of(&root, language)).or_default() += 1;
        } else {
            unbuilt.push(path.clone());
        }
    }
    let mut found: Vec<((PathBuf, Language), usize)> = counts.into_iter().collect();
    // A stable sort: the others stay in the order of their paths.
    found.sort_by_key(|(key, _)| Some(key) != main_key.as_ref());
    let named = found.into_iter().map(|((root, language), count)| {
        let name = project.relative(&root);
        let name = name.unwrap_or_else(|| root.display().to_string());
        (name, language, count)
    });
    let named: Vec<(String, Language, usize)> = named.collect();
    let built: usize = named.iter().map(|(_, _, count)| count).sum();
    assert!(built + unbuilt.len() <= checked.len());
    (named, unbuilt)
}

/// Where each build is: a Cargo workspace by its root, so its members count once. Each folder
/// is asked about once, since that runs cargo, and a large workspace has many files in each.
#[derive(Debug, Default)]
pub struct BuildKeys {
    found: BTreeMap<(PathBuf, Language), PathBuf>,
}

impl BuildKeys {
    pub fn of(&mut self, root: &Path, language: Language) -> (PathBuf, Language) {
        assert!(root.is_absolute(), "it is known by its whole path");
        let asked = (root.to_path_buf(), language);
        if let Some(known) = self.found.get(&asked) {
            return (known.clone(), language);
        }
        let key = match language {
            Language::Zig => root.to_path_buf(),
            Language::Rust => {
                let workspace = cargo::workspace(root);
                if let Ok(workspace) = &workspace {
                    // The members are known now too, so cargo isn't asked for each.
                    for package in &workspace.packages {
                        let manifest = workspace.root.join(&package.manifest);
                        if let Some(folder) = manifest.parent() {
                            let member = (folder.to_path_buf(), language);
                            self.found.insert(member, workspace.root.clone());
                        }
                    }
                }
                workspace.map_or_else(|_| root.to_path_buf(), |found| found.root)
            }
        };
        self.found.insert(asked, key.clone());
        assert!(!key.as_os_str().is_empty(), "a build is somewhere");
        (key, language)
    }
}

/// The checked files that no build reaches (R10), without those that say why.
fn unreached(project: &Project, checked: &[String]) -> Result<Vec<String>, String> {
    let mut files: Vec<FileFindings> = checked
        .iter()
        .map(|path| FileFindings {
            path: path.clone(),
            findings: Vec::new(),
            notes: Vec::new(),
            unfollowed: Vec::new(),
            unparsed: None,
        })
        .collect();
    reach::check(project, &mut files)?;
    assert_eq!(files.len(), checked.len());
    let mut findings = files.iter().flat_map(|file| &file.findings);
    assert!(
        findings.all(|finding| finding.id == "R10"),
        "only reach was checked"
    );
    let missed = files.into_iter().filter(|file| !file.findings.is_empty());
    Ok(missed.map(|file| file.path).collect())
}

/// What is probably not meant.
fn problems(project: &Project, main: &Path, scope: &Scope) -> Result<Vec<String>, String> {
    assert!(!scope.languages.is_empty(), "every project has a language");
    assert!(
        main.starts_with(&project.root),
        "the main build is the project's"
    );
    let mut problems = Vec::new();
    problems.extend(untested(project, main, &scope.languages)?);
    for &language in &scope.languages {
        let mut own = scope.checked.iter();
        if !own.any(|path| languages::detect(path) == Some(language)) {
            problems.push(format!("no {} file is checked", language.name()));
        }
    }
    let files = project.files()?;
    for folder in config::ignored(&project.root)? {
        let mut inside = files.iter().filter(|path| path.starts_with(&folder));
        if !inside.any(|path| languages::detect(path).is_some()) {
            problems.push(format!("`ignore` names {folder}, which holds no source"));
        }
    }
    Ok(problems)
}

fn render(root: &Path, scope: &Scope, shows_files: bool) -> String {
    assert!(root.is_absolute(), "it says which project this is");
    let rows_max = if shows_files { usize::MAX } else { ROWS_MAX };
    let shown = |paths: &[String]| {
        if shows_files {
            paths.to_vec()
        } else {
            folders(paths)
        }
    };
    let mut text = format!("guardian's scope: {}\n\n", root.display());
    let names: Vec<&str> = scope.languages.iter().map(|one| one.name()).collect();
    append(
        &mut text,
        format_args!(
            "languages: {} (from {})\n",
            names.join(", "),
            scope.chosen_by
        ),
    );
    let builds = scope.builds.iter().enumerate().map(|(index, build)| {
        let (path, language, count) = build;
        let steps = if index == 0 {
            "all of `check`"
        } else {
            "tests and lints, when it changes"
        };
        format!("{path} ({}, {count} file(s)): {steps}", language.name())
    });
    list(&mut text, "builds", &builds.collect::<Vec<_>>(), rows_max);
    let checked = format!("checked: {} file(s)", scope.checked.len());
    list(&mut text, &checked, &shown(&scope.checked), rows_max);
    for group in &scope.left_out {
        let left_out = format!("left out: {} file(s), {}", group.paths.len(), group.why);
        list(&mut text, &left_out, &shown(&group.paths), rows_max);
    }
    let conditional = "built only under a condition, so tests in these may not run here";
    list(&mut text, conditional, &scope.conditional, rows_max);
    let without = "not checked: guardian has no rules for these languages (files)";
    list(&mut text, without, &scope.without_rules, rows_max);
    let unbuilt = "in no build, so only the per-file rules apply";
    list(&mut text, unbuilt, &scope.unbuilt, rows_max);
    let unreached = "never compiled: no build reaches these";
    list(&mut text, unreached, &scope.unreached, rows_max);
    if let Some((base, count)) = &scope.base {
        let short = base.commit.get(..12).unwrap_or(&base.commit);
        append(
            &mut text,
            format_args!(
                "\n`check` compares with {short}: {}\n  {count} checked file(s) changed since; \
                 --base=<ref> chooses another\n",
                base.why
            ),
        );
    }
    list(&mut text, "looks wrong", &scope.problems, rows_max);
    assert!(text.lines().count() > 2, "it says more than its title");
    text
}

/// A title and its rows, or nothing when there are none.
fn list(text: &mut String, title: &str, rows: &[String], rows_max: usize) {
    assert!(rows_max > 0, "a list shows something");
    assert!(!title.is_empty(), "a list says what it is of");
    if rows.is_empty() {
        return;
    }
    append(text, format_args!("\n{title}\n"));
    for row in rows.iter().take(rows_max) {
        append(text, format_args!("  {row}\n"));
    }
    if rows.len() > rows_max {
        let more = rows.len() - rows_max;
        append(
            text,
            format_args!("  ... and {more} more (--files shows all)\n"),
        );
    }
}

/// How many of the paths are in each folder, down to `FOLDER_DEPTH`.
fn folders(paths: &[String]) -> Vec<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for path in paths {
        let parts: Vec<&str> = path.split('/').collect();
        let depth = (parts.len() - 1).min(FOLDER_DEPTH);
        let folder = if depth == 0 {
            "./".to_owned()
        } else {
            format!("{}/", parts[..depth].join("/"))
        };
        *counts.entry(folder).or_default() += 1;
    }
    assert_eq!(counts.values().sum::<usize>(), paths.len());
    assert!(counts.keys().all(|folder| folder.ends_with('/')));
    let rows = counts.iter();
    rows.map(|(folder, count)| format!("{folder} {count}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn scope_of(dir: &TempDir) -> Scope {
        find(&Project::containing(dir.path()), dir.path()).expect("the project reads")
    }

    /// A test for another target, and code in a language with no rules, are named: neither is
    /// checked here.
    #[test]
    fn what_cannot_be_checked_here_is_named() {
        let dir = TempDir::new("scope-unchecked");
        dir.write(
            "guardian.toml",
            "languages = [\"rust\"]\nignore = [\"made\"]\n",
        );
        dir.write(
            "Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
        );
        dir.write("src/lib.rs", "//! A.\n\npub mod b;\n#![cfg(late)]\n");
        dir.write("src/b.rs", "");
        let web = "//! Web.\n\n#![cfg(target_arch = \"wasm32\")]\n";
        dir.write("tests/web.rs", web);
        for path in [
            "www/a.js",
            "www/b.mjs",
            "www/a.ts",
            "made/a.js",
            "README.md",
        ] {
            dir.write(path, "");
        }
        let scope = scope_of(&dir);
        let named = "tests/web.rs: #![cfg(target_arch = \"wasm32\")]";
        assert_eq!(scope.conditional, [named]);
        assert_eq!(scope.without_rules, ["JavaScript 2", "TypeScript 1"]);
        let text = render(dir.path(), &scope, false);
        assert!(text.contains("no rules for these languages"), "{text}");
        assert!(text.contains(named), "{text}");
    }

    /// A Zig project with a second build, an ignored folder, stray Rust and an unreached file:
    /// each is put where it belongs.
    #[test]
    fn each_file_is_put_where_it_belongs() {
        let dir = TempDir::new("scope");
        dir.write("guardian.toml", "ignore = [\"samples\", \"gone\"]\n");
        dir.write("build.zig", "const a = b.path(\"src/root.zig\");\n");
        dir.write("src/root.zig", "const a = 1;\n");
        dir.write("src/lost.zig", "const b = 1;\n");
        dir.write("tool/build.zig", "const a = b.path(\"main.zig\");\n");
        dir.write("tool/main.zig", "const a = 1;\n");
        dir.write("samples/bad.zig", "const a = 1;\n");
        dir.write("script.rs", "fn main() {}\n");
        let scope = scope_of(&dir);
        assert_eq!(
            scope.checked,
            ["src/lost.zig", "src/root.zig", "tool/main.zig"]
        );
        assert_eq!(scope.unreached, ["src/lost.zig"]);
        assert_eq!(
            scope.builds,
            [
                (".".to_owned(), Language::Zig, 2),
                ("tool".to_owned(), Language::Zig, 1)
            ]
        );
        let left: Vec<(&str, usize)> = scope
            .left_out
            .iter()
            .map(|group| (group.why.as_str(), group.paths.len()))
            .collect();
        assert_eq!(
            left,
            [("`ignore` names samples/", 1), ("rust isn't chosen", 1)]
        );
        assert_eq!(
            scope.problems,
            ["`ignore` names gone/, which holds no source"]
        );
        assert_eq!(scope.chosen_by, "the build file at the root");
        let text = render(dir.path(), &scope, false);
        assert!(
            text.contains("  . (zig, 2 file(s)): all of `check`\n"),
            "{text}"
        );
        assert!(
            text.contains("  tool (zig, 1 file(s)): tests and lints,"),
            "{text}"
        );
    }

    /// Choosing the wrong language is said, and so is a project with nothing to build.
    #[test]
    fn a_wrong_language_is_noticed() {
        let dir = TempDir::new("scope-wrong");
        dir.write("a.zig", "const a = 1;\n");
        let guessed = scope_of(&dir);
        assert_eq!(guessed.unbuilt, ["a.zig"]);
        assert_eq!(guessed.problems.len(), 1);
        assert!(guessed.problems[0].starts_with("there is no build here"));
        dir.write("guardian.toml", "no_build = true\n");
        assert_eq!(scope_of(&dir).problems, Vec::<String>::new(), "it is meant");
        dir.write("Cargo.toml", "[package]\nname = \"a\"\n");
        dir.write("guardian.toml", "languages = [\"zig\"]\n");
        let wrong = mismatch(dir.path(), &[Language::Zig]).expect("Rust was missed");
        assert!(wrong.contains("this is a rust build"), "{wrong}");
        assert_eq!(scope_of(&dir).problems, [wrong]);
        assert_eq!(mismatch(dir.path(), &[Language::Rust]), None);
        // A Zig project's own Rust files, with a Zig build beside them, are left alone.
        dir.write("build.zig", "");
        assert_eq!(mismatch(dir.path(), &[Language::Zig]), None);
    }

    /// A chosen language with sources and no build is untested beside another's build.
    #[test]
    fn each_language_needs_a_build() {
        let dir = TempDir::new("scope-each");
        dir.write("guardian.toml", "languages = [\"zig\", \"rust\"]\n");
        dir.write("build.zig", "");
        dir.write("tool/src/lib.rs", "pub mod a;\n");
        let project = Project::containing(dir.path());
        let both = [Language::Zig, Language::Rust];
        let reason = untested(&project, dir.path(), &both).expect("it reads");
        assert!(reason.is_some_and(|text| text.contains("no rust build")));
        dir.write("tool/Cargo.toml", "[package]\nname = \"tool\"\n");
        assert_eq!(untested(&project, dir.path(), &both), Ok(None));
    }

    #[test]
    fn long_lists_are_cut_and_folders_counted() {
        let paths: Vec<String> = ["a.rs", "crates/x/src/a.rs", "crates/x/b.rs", "src/c.rs"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(folders(&paths), ["./ 1", "crates/x/ 2", "src/ 1"]);
        let mut text = String::new();
        list(&mut text, "some", &paths, 3);
        assert!(
            text.ends_with("  ... and 1 more (--files shows all)\n"),
            "{text}"
        );
        let mut whole = String::new();
        list(&mut whole, "some", &paths, 4);
        assert!(
            whole.ends_with("  src/c.rs\n"),
            "nothing is left to count: {whole}"
        );
        list(&mut text, "none", &[], 3);
        assert!(!text.contains("none"), "{text}");
    }
}
