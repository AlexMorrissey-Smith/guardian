//! `guardian lint` and `guardian baseline`: the per-file rules, over files in parallel.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::approved::Approved;
use crate::audit;
use crate::baseline;
use crate::finding::{Exceptions, Finding};
use crate::git;
use crate::languages;
use crate::languages::Followed;
use crate::project::Project;
use crate::reach;
use crate::registry::{Language, Registry};
use crate::report::{self, FileFindings, Show};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Files over this size aren't source code anyone wrote; reading them would only be slow.
const FILE_BYTES_MAX: u64 = 16 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    advice: bool,
    /// Only lines changed since this revision, without the baseline.
    changed: Option<String>,
    paths: Vec<String>,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let options = parse(arguments)?;
    let Location {
        project,
        pathspecs,
        cwd,
    } = locate(&options.paths)?;
    let (mut files, improved) = match &options.changed {
        Some(base) => (changed(registry, &project, base, &pathspecs)?, false),
        None => with_baseline(
            &project,
            lint_files(registry, &project, &project.sources(&pathspecs)?)?,
        )?,
    };
    for file in &mut files {
        file.path = shown_from(&cwd, std::mem::take(&mut file.path));
    }
    let rendered = report::render(
        registry,
        &files,
        if options.advice {
            Show::Both
        } else {
            Show::Rules
        },
        None,
    );
    print!("{}", rendered.text);
    if improved {
        eprintln!(
            "guardian: counts fell below {}; lower them with `guardian baseline`.",
            baseline::FILE_NAME
        );
    }
    say_unfollowed(&files);
    summarize(rendered.rules, rendered.suggestions, files.len());
    Ok(if rendered.rules > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Finding nothing in a function that wasn't checked would look like a pass.
fn say_unfollowed(files: &[FileFindings]) {
    for file in files {
        let Some(reason) = languages::detect(&file.path).map(languages::unfollowed_reason) else {
            continue;
        };
        for name in &file.unfollowed {
            eprintln!(
                "guardian: {}: ownership in `{name}` isn't checked: {reason}.",
                file.path
            );
        }
    }
}

pub fn baseline_command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let Location {
        project, pathspecs, ..
    } = locate(arguments)?;
    let linted = lint_files(registry, &project, &project.sources(&pathspecs)?)?;
    let files: Vec<(String, Vec<Finding>)> = linted
        .into_iter()
        .map(|file| (file.path, file.findings))
        .collect();
    let (text, total) = baseline::render(registry, &files);
    let path = project.root.join(baseline::FILE_NAME);
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    eprintln!(
        "guardian: wrote {} allowing {total} existing violation(s).",
        baseline::FILE_NAME
    );
    Ok(ExitCode::SUCCESS)
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    for argument in arguments {
        match argument.as_str() {
            "--advice" => options.advice = true,
            "--changed" => options.changed = Some("HEAD".to_owned()),
            flag if flag.starts_with("--changed=") => {
                options.changed = Some(flag["--changed=".len()..].to_owned());
            }
            flag if flag.starts_with('-') => return Err(format!("lint: unknown option `{flag}`")),
            path => options.paths.push(path.to_owned()),
        }
    }
    Ok(options)
}

/// The project around the working directory, and the paths as root-relative pathspecs. No
/// paths means the working directory.
/// Where the command runs: the project, the named paths as root-relative pathspecs, and the
/// working directory relative to the root, for showing paths as the user would type them.
#[derive(Debug)]
struct Location {
    project: Project,
    pathspecs: Vec<String>,
    cwd: String,
}

fn locate(paths: &[String]) -> Result<Location, String> {
    let cwd = std::env::current_dir().map_err(|error| format!("working directory: {error}"))?;
    let cwd = cwd
        .canonicalize()
        .map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    let named: Vec<&Path> = if paths.is_empty() {
        vec![&cwd]
    } else {
        paths.iter().map(Path::new).collect()
    };
    let mut pathspecs = Vec::with_capacity(named.len());
    for path in named {
        let absolute = cwd
            .join(path)
            .canonicalize()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let relative = project
            .relative(&absolute)
            .ok_or_else(|| format!("{}: outside the project", path.display()))?;
        pathspecs.push(relative);
    }
    let cwd = project.relative(&cwd).unwrap_or_else(|| ".".to_owned());
    Ok(Location {
        project,
        pathspecs,
        cwd,
    })
}

/// A root-relative path as seen from `cwd`, also root-relative: `src/a.zig` from `src` is
/// `a.zig`. Paths outside `cwd` stay root-relative.
fn shown_from(cwd: &str, path: String) -> String {
    if cwd == "." {
        return path;
    }
    match path
        .strip_prefix(cwd)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) => rest.to_owned(),
        None => path,
    }
}

/// The findings on lines changed since `base`, held to every rule: no baseline.
pub fn changed(
    registry: &Registry,
    project: &Project,
    base: &str,
    pathspecs: &[String],
) -> Result<Vec<FileFindings>, String> {
    if !project.git {
        return Err("--changed needs a git repository, to know what changed".to_owned());
    }
    let changed = git::changed(&project.root, base, pathspecs)?;
    let wanted = project.languages()?;
    let ignored = crate::config::ignored(&project.root)?;
    let paths: Vec<String> = changed
        .keys()
        .filter(|path| {
            languages::detect(path)
                .is_some_and(|language| wanted.contains(&language) || pathspecs.contains(path))
                && project.root.join(path).is_file()
                && !ignored
                    .iter()
                    .any(|folder| path.starts_with(folder.as_str()))
        })
        .cloned()
        .collect();
    let linted = lint_files(registry, project, &paths)?;
    Ok(linted
        .into_iter()
        .map(|file| {
            let lines = &changed[&file.path];
            let findings = git::keep_changed(file.findings, lines);
            FileFindings {
                path: file.path,
                findings,
                notes: file.notes,
                unfollowed: file.unfollowed,
                unparsed: file.unparsed,
            }
        })
        .collect())
}

/// Applies the project's baseline. The flag says some count fell below its baseline.
pub fn with_baseline(
    project: &Project,
    linted: Vec<FileFindings>,
) -> Result<(Vec<FileFindings>, bool), String> {
    let baseline = baseline::read(&project.root)?;
    let mut improved = false;
    let files = linted
        .into_iter()
        .map(|file| {
            let applied = baseline::apply(&baseline, &file.path, file.findings);
            improved |= applied.improved;
            let mut notes = file.notes;
            notes.extend(applied.notes);
            FileFindings {
                path: file.path,
                findings: applied.shown,
                notes,
                unfollowed: file.unfollowed,
                unparsed: file.unparsed,
            }
        })
        .collect();
    Ok((files, improved))
}

/// Lints each root-relative path, spread over the machine's cores, and then what only shows
/// across files: exceptions nobody approved, and files the build doesn't reach.
pub fn lint_files(
    registry: &Registry,
    project: &Project,
    paths: &[String],
) -> Result<Vec<FileFindings>, String> {
    let approved = Approved::load(&project.root)?;
    let mut files = map_files(paths, |path| {
        audit::audit_file(registry, &project.root, path, approved.as_ref()).file
    });
    reach::check(project, &mut files)?;
    add_ownership(&project.root, &mut files);
    Ok(files)
}

/// Adds what following ownership finds, without what an exception comment waives.
fn add_ownership(root: &Path, files: &mut [FileFindings]) {
    for language in Language::ALL {
        let mut own: Vec<&mut FileFindings> = files
            .iter_mut()
            .filter(|file| languages::detect(&file.path) == Some(language))
            .collect();
        let paths: Vec<String> = own.iter().map(|file| file.path.clone()).collect();
        let all = languages::ownership(language, root, &paths);
        assert_eq!(all.len(), own.len());
        for (file, followed) in own.iter_mut().zip(all) {
            add_followed(root, file, followed);
        }
    }
}

fn add_followed(root: &Path, file: &mut FileFindings, followed: Followed) {
    file.unfollowed = followed.unfollowed;
    if followed.findings.is_empty() {
        return;
    }
    let Ok(text) = read(&root.join(&file.path)) else {
        return; // Linting it said so.
    };
    let exceptions = Exceptions::new(&text);
    let kept = followed
        .findings
        .into_iter()
        .filter(|finding| !exceptions.waives(finding.id, finding.line));
    file.findings.extend(kept);
    file.findings
        .sort_by_key(|finding| (!finding.whole_file, finding.line, finding.column));
}

/// `each` of the paths, in their order, spread over the machine's cores.
pub fn map_files<T: Send>(paths: &[String], each: impl Fn(&str) -> T + Sync) -> Vec<T> {
    if paths.len() <= 1 {
        return paths.iter().map(|path| each(path)).collect();
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(paths.len());
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, T)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    for _ in 0..paths.len() {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = paths.get(index) else { break };
                        done.push((index, each(path)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a lint worker doesn't panic"))
            .collect()
    });
    assert_eq!(results.len(), paths.len());
    results.sort_by_key(|&(index, _)| index);
    results.into_iter().map(|(_, done)| done).collect()
}

/// Lints one file, without the checks that read others. A file guardian can't read becomes a
/// note, which fails the lint; so does a list of approved exceptions it can't read.
pub fn lint_file(registry: &Registry, root: &Path, path: &str) -> FileFindings {
    let mut file = match Approved::load(root) {
        Ok(approved) => audit::audit_file(registry, root, path, approved.as_ref()).file,
        Err(error) => {
            let mut file = audit::audit_file(registry, root, path, None).file;
            file.notes.push(error);
            file
        }
    };
    add_ownership(root, std::slice::from_mut(&mut file));
    file
}

/// A source file's text; too large or not UTF-8 is an error.
pub fn read(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    if size > FILE_BYTES_MAX {
        return Err(format!("{size} bytes is too large to check"));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| format!("not UTF-8: {error}"))
}

fn summarize(rules: usize, suggestions: usize, files: usize) {
    match (rules, suggestions) {
        (0, 0) if files == 0 => eprintln!("guardian: no files to check here."),
        (0, 0) => eprintln!("guardian: {files} file(s) clean."),
        (0, _) => eprintln!("guardian: no rule violations; {suggestions} suggestion(s)."),
        _ => eprintln!(
            "guardian: {rules} rule violation(s). Fix them, or add an `<ID> exception: <why>` \
             comment."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;
    use crate::testing::TempDir;

    #[test]
    fn paths_are_shown_from_the_working_directory() {
        assert_eq!(shown_from(".", "src/a.zig".to_owned()), "src/a.zig");
        assert_eq!(shown_from("src", "src/a.zig".to_owned()), "a.zig");
        assert_eq!(shown_from("src", "srcx/a.zig".to_owned()), "srcx/a.zig");
        assert_eq!(shown_from("lib", "src/a.zig".to_owned()), "src/a.zig");
    }

    #[test]
    fn options_parse() {
        let arguments = |list: &[&str]| list.iter().map(|&a| a.to_owned()).collect::<Vec<_>>();
        let options = parse(&arguments(&["--advice", "--changed=main", "src"])).expect("valid");
        assert!(options.advice);
        assert_eq!(options.changed.as_deref(), Some("main"));
        assert_eq!(options.paths, ["src"]);
        assert_eq!(
            parse(&arguments(&["--changed"]))
                .expect("valid")
                .changed
                .as_deref(),
            Some("HEAD")
        );
        assert!(parse(&arguments(&["--bogus"])).is_err());
    }

    /// Many files lint in parallel and come back in the order given.
    #[test]
    fn parallel_lint_keeps_order() {
        let registry = registry::load().expect("the shipped registry is valid");
        let dir = TempDir::new("parallel");
        let paths: Vec<String> = (0..40).map(|index| format!("f{index:02}.zig")).collect();
        for (index, path) in paths.iter().enumerate() {
            let text = if index % 2 == 0 {
                "// TODO: x\n"
            } else {
                "pub const a = 1;\n"
            };
            dir.write(path, text);
        }
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        let files = lint_files(&registry, &project, &paths).expect("the project reads");
        let order: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(order, paths);
        assert!(
            files
                .iter()
                .enumerate()
                .all(|(index, file)| file.findings.len() == usize::from(index % 2 == 0))
        );
    }

    /// Only findings on changed lines and in untracked files count, with no baseline.
    #[test]
    fn changed_keeps_findings_on_changed_lines() {
        let registry = registry::load().expect("the shipped registry is valid");
        let dir = TempDir::new("changed");
        dir.git(&["init", "-q"]);
        dir.write("old.zig", "// TODO: one\npub const a = 1;\n");
        dir.write("guardian-baseline.txt", "5 R20 old.zig\n");
        dir.git(&["add", "."]);
        dir.git(&["commit", "-qm", "start"]);
        dir.write("old.zig", "// TODO: one\npub const a = 1; // TODO: two\n");
        dir.write("new.zig", "// FIXME: three\n");
        let project = Project::containing(dir.path());
        let files = changed(&registry, &project, "HEAD", &[".".to_owned()]).expect("git works");
        let lines: Vec<(&str, usize)> = files
            .iter()
            .flat_map(|file| {
                file.findings
                    .iter()
                    .map(|finding| (file.path.as_str(), finding.line))
            })
            .collect();
        assert_eq!(lines, [("new.zig", 1), ("old.zig", 2)]);
    }

    /// Ownership is followed into files that weren't asked for, an exception comment waives
    /// what it finds, and a function it can't follow is named.
    #[test]
    fn ownership_is_followed_into_other_files() {
        let registry = registry::load().expect("the shipped registry is valid");
        let dir = TempDir::new("ownership");
        dir.write(
            "src/pool.zig",
            "pub fn drop(gpa: Allocator, p: []u8) void {\n    gpa.free(p);\n}\n",
        );
        let body = "const pool = @import(\"pool.zig\");\n\
             pub fn f(gpa: Allocator, p: []u8) void {\n    pool.drop(gpa, p);\n";
        let lint = |last: &str| {
            dir.write("src/a.zig", &format!("{body}{last}}}\n"));
            lint_file(&registry, dir.path(), "src/a.zig")
        };
        let has_fault = |file: &FileFindings| {
            let mut findings = file.findings.iter();
            findings.any(|finding| (finding.id, finding.line) == ("S31", 4))
        };
        assert!(has_fault(&lint("    gpa.free(p);\n")));
        assert!(!has_fault(&lint(
            "    gpa.free(p); // S31 exception: the pool only counts it.\n"
        )));
        let labelled = lint("    s: switch (p[0]) { 0 => continue :s 1, else => {} }\n");
        assert_eq!(labelled.unfollowed, ["f"]);
    }
}
