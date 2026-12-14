//! Mutation testing: are the tests and assertions checking anything? Makes one small change
//! at a time (flips `<` to `<=`, `and` to `or`, `+` to `-`, `0` to `1`), runs the tests, and
//! reports each change they don't notice as S15. A surviving mutant marks behavior no test or
//! assertion pins down. Ported from the legacy `tools/mutate.zig`, and made faster:
//!
//! - In `check`, only functions that changed are mutated, not whole files.
//! - Mutants run in parallel, each worker in its own copy of the project, so the working tree
//!   never changes.
//! - The fastest test command that works is used (`zig test src/root.zig` before
//!   `zig build test`).
//! - A run counts as hung after a multiple of the baseline test time, not a fixed 10 minutes,
//!   and the whole process group is killed, so no test process lingers.
//!
//! A mutant that doesn't compile is reported as such and left out of the score: it says
//! nothing about the tests.

use crate::finding::Finding;
use crate::git::{self, ChangedLines};
use crate::languages;
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{FileFindings, Show, append};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Where the workers' copies of the project go, under the build root.
const WORK_ROOT: &str = ".guardian/mutate";
/// The unchanged project's test run, kept for when it fails.
const BASELINE_LOG: &str = ".guardian/steps/mutate-baseline.log";
/// A test run this many times slower than the baseline is taken to be a hang the mutant
/// caused, and counts as caught.
const TIMEOUT_FACTOR: u32 = 20;
/// The shortest hang timeout: a mutant recompiles, which the baseline run may not have.
const TIMEOUT_MIN: Duration = Duration::from_secs(60);
/// How often a running test is checked for having finished.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Workers default to two-thirds of the cores, at most this many. Each test run compiles,
/// and the compiler uses threads of its own: on 12 cores, 8 workers ran 7.7 times faster
/// than 1, and 12 only a little faster again.
const WORKERS_DEFAULT_MAX: usize = 8;
/// More files than this in one project copy means the copy started in the wrong place.
const COPY_FILES_MAX: usize = 100_000;

/// One mutant: a token's replacement, where it is, and the function it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    pub line: usize,
    pub column: usize,
    /// Byte range of the original token.
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub replacement: &'static str,
    /// The first and last line of the function it is in, if any.
    pub function: Option<(usize, usize)>,
}

/// A file to mutate: its path relative to the build root, its text, and its mutants.
#[derive(Debug)]
pub struct Target {
    pub path: String,
    pub text: String,
    pub mutants: Vec<Mutant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Caught,
    Survived,
    NoCompile,
    TimedOut,
}

/// What mutation testing found in one file.
#[derive(Debug, Default)]
pub struct Tally {
    pub path: String,
    pub caught: usize,
    pub no_compile: usize,
    pub survivors: Vec<Mutant>,
    /// Why the file's mutants didn't run: its tests fail before any change.
    pub skipped: Option<String>,
}

#[derive(Debug, Default)]
struct Options {
    changed: Option<String>,
    workers: Option<usize>,
    paths: Vec<String>,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let options = parse(arguments)?;
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    let build_root = project.build_root(&cwd);
    let changed = match &options.changed {
        Some(base) => Some(git::changed(&project.root, base, &[".".to_owned()])?),
        None => None,
    };
    let mut paths: Vec<String> = Vec::new();
    for path in &options.paths {
        let absolute = cwd
            .join(path)
            .canonicalize()
            .map_err(|error| format!("{path}: {error}"))?;
        paths.push(
            project
                .relative(&absolute)
                .ok_or_else(|| format!("{path}: outside the project"))?,
        );
    }
    if paths.is_empty() {
        let Some(changed) = &changed else {
            return Err(
                "usage: guardian mutate [--changed[=<ref>]] [--workers <n>] [<file>...]".to_owned(),
            );
        };
        paths = changed.keys().cloned().collect();
    }
    let language = languages::language_for(&build_root, languages::Step::Mutation)?;
    let targets = targets(&project, &build_root, language, &paths, changed.as_ref());
    let tallies = run(
        language,
        &build_root,
        &targets,
        options.workers.unwrap_or_else(default_workers),
    )?;
    let (summary, files) = summarize(&project, &build_root, &tallies);
    let rendered = crate::report::render(registry, &files, Show::Suggestions, None);
    print!("{summary}{}", rendered.text);
    Ok(ExitCode::SUCCESS)
}

fn parse(arguments: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut rest = arguments.iter();
    for _ in 0..arguments.len() {
        let Some(argument) = rest.next() else {
            break;
        };
        match argument.as_str() {
            "--changed" => options.changed = Some("HEAD".to_owned()),
            flag if flag.starts_with("--changed=") => {
                options.changed = Some(flag["--changed=".len()..].to_owned());
            }
            "--workers" => {
                let count = rest
                    .next()
                    .and_then(|count| count.parse::<usize>().ok())
                    .filter(|&count| count > 0);
                options.workers = Some(count.ok_or("--workers needs a number above 0")?);
            }
            flag if flag.starts_with('-') => {
                return Err(format!("mutate: unknown option `{flag}`"));
            }
            path => options.paths.push(path.to_owned()),
        }
    }
    Ok(options)
}

pub fn default_workers() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    (cores * 2 / 3).clamp(1, WORKERS_DEFAULT_MAX)
}

/// The files to mutate, and their mutants. With `changed`, only mutants in functions that
/// changed (or on changed lines outside functions) are kept; a new file keeps every one.
/// Paths are project-relative on the way in, build-root-relative on the way out.
pub fn targets(
    project: &Project,
    build_root: &Path,
    language: Language,
    paths: &[String],
    changed: Option<&std::collections::BTreeMap<String, ChangedLines>>,
) -> Vec<Target> {
    let mut targets = Vec::new();
    for path in paths {
        // Only the build's own language: its tests can't notice changes to other files.
        if languages::detect(path) != Some(language) {
            continue;
        }
        let absolute = project.root.join(path);
        let Ok(relative) = absolute.strip_prefix(build_root) else {
            continue; // Another build's file: its tests are elsewhere.
        };
        let Ok(text) = std::fs::read_to_string(&absolute) else {
            continue; // Deleted since the base.
        };
        let mut mutants = languages::mutants(language, path, &text);
        if let Some(lines) = changed.and_then(|changed| changed.get(path)) {
            mutants.retain(|mutant| touches_change(mutant, lines));
        }
        let relative = relative
            .iter()
            .filter_map(|part| part.to_str())
            .collect::<Vec<_>>()
            .join("/");
        targets.push(Target {
            path: relative,
            text,
            mutants,
        });
    }
    targets
}

/// A mutant counts as changed code when its function overlaps a changed line, or, outside
/// any function, when its own line changed.
fn touches_change(mutant: &Mutant, lines: &ChangedLines) -> bool {
    if lines.new_file {
        return true;
    }
    let (first, last) = mutant.function.unwrap_or((mutant.line, mutant.line));
    lines
        .ranges
        .iter()
        .any(|&(start, end)| first <= end && start <= last)
}

/// Runs every mutant of every target, and tallies the outcomes per file.
pub fn run(
    language: Language,
    build_root: &Path,
    targets: &[Target],
    workers: usize,
) -> Result<Vec<Tally>, String> {
    let mut tallies: Vec<Tally> = targets
        .iter()
        .map(|target| Tally {
            path: target.path.clone(),
            ..Tally::default()
        })
        .collect();
    if targets.iter().all(|target| target.mutants.is_empty()) {
        return Ok(tallies);
    }
    let commands = scoped_commands(language, build_root, targets, &mut tallies)?;
    let jobs: Vec<(usize, usize)> = targets
        .iter()
        .enumerate()
        .filter(|(file, _)| commands[*file].is_some())
        .flat_map(|(file, target)| (0..target.mutants.len()).map(move |mutant| (file, mutant)))
        .collect();
    if jobs.is_empty() {
        return Ok(tallies);
    }
    let workers = workers.clamp(1, jobs.len());
    let copies = make_copies(language, build_root, workers)?;
    eprintln!("guardian: {} mutant(s), {workers} worker(s)", jobs.len());
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let outcomes: Vec<(usize, Outcome)> = std::thread::scope(|scope| {
        let handles: Vec<_> = copies
            .iter()
            .map(|copy| {
                scope.spawn(|| {
                    let mut finished = Vec::new();
                    for _ in 0..jobs.len() {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(file, mutant)) = jobs.get(index) else {
                            break;
                        };
                        let target = &targets[file];
                        let Some((command, timeout)) = &commands[file] else {
                            continue;
                        };
                        let outcome = run_mutant(
                            language,
                            copy,
                            target,
                            &target.mutants[mutant],
                            command,
                            *timeout,
                        );
                        let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                        let mutant = &target.mutants[mutant];
                        eprintln!(
                            "[{count}/{}] {}:{}: `{}` -> `{}`: {}",
                            jobs.len(),
                            target.path,
                            mutant.line,
                            mutant.original,
                            mutant.replacement,
                            label(outcome)
                        );
                        finished.push((index, outcome));
                    }
                    finished
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a mutation worker doesn't panic"))
            .collect()
    });
    assert_eq!(outcomes.len(), jobs.len());
    for (index, outcome) in outcomes {
        let (file, mutant) = jobs[index];
        let tally = &mut tallies[file];
        match outcome {
            Outcome::Caught | Outcome::TimedOut => tally.caught += 1,
            Outcome::NoCompile => tally.no_compile += 1,
            Outcome::Survived => tally.survivors.push(targets[file].mutants[mutant].clone()),
        }
    }
    for tally in &mut tallies {
        tally.survivors.sort_by_key(|mutant| mutant.start);
    }
    remove_copies(build_root);
    Ok(tallies)
}

/// A test command, and how long one run of it may take.
type Chosen = (Vec<String>, Duration);

/// The test command for each target's mutants, run once on the unchanged project per scope:
/// for Rust, the target's own package, so a mutant runs only the tests that can see it and a
/// package whose tests already fail holds up no other. A target whose scope fails gets None,
/// and its tally says why. When every scope fails, that is the error.
fn scoped_commands(
    language: Language,
    build_root: &Path,
    targets: &[Target],
    tallies: &mut [Tally],
) -> Result<Vec<Option<Chosen>>, String> {
    assert_eq!(targets.len(), tallies.len());
    let scopes: Vec<Vec<String>> = targets
        .iter()
        .map(|target| languages::test_scope(language, build_root, &target.path))
        .collect();
    let mut chosen: Vec<(&Vec<String>, Result<Chosen, String>)> = Vec::new();
    for (scope, target) in scopes.iter().zip(targets) {
        if target.mutants.is_empty() || chosen.iter().any(|(known, _)| *known == scope) {
            continue;
        }
        chosen.push((scope, choose_command(language, build_root, scope)));
    }
    if let Some((_, Err(error))) = chosen.first()
        && chosen.iter().all(|(_, result)| result.is_err())
    {
        return Err(error.clone());
    }
    let mut commands = Vec::with_capacity(targets.len());
    for (scope, tally) in scopes.iter().zip(tallies.iter_mut()) {
        let result = chosen.iter().find(|(known, _)| *known == scope);
        match result {
            Some((_, Ok(command))) => commands.push(Some(command.clone())),
            Some((_, Err(error))) => {
                tally.skipped = Some(error.clone());
                commands.push(None);
            }
            None => commands.push(None),
        }
    }
    assert_eq!(commands.len(), targets.len());
    Ok(commands)
}

fn label(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Caught => "caught",
        Outcome::Survived => "SURVIVED",
        Outcome::NoCompile => "did not compile",
        Outcome::TimedOut => "caught (timed out)",
    }
}

/// The first test command that passes on the unchanged project, and the hang timeout its
/// time suggests. A command that doesn't compile (the root needs modules from the build)
/// gives way to the next; tests that fail before any change stop everything.
fn choose_command(
    language: Language,
    build_root: &Path,
    scope: &[String],
) -> Result<(Vec<String>, Duration), String> {
    let mut last_error = String::new();
    let log = build_root.join(BASELINE_LOG);
    for mut command in languages::test_commands(language, build_root) {
        command.extend_from_slice(scope);
        let started = Instant::now();
        let mut process = Command::new(&command[0]);
        process
            .args(&command[1..])
            .envs(languages::test_environment(language, build_root))
            .current_dir(build_root);
        let ended = crate::process::run_logged(&mut process, &log, crate::process::idle_limit());
        let elapsed = started.elapsed();
        let output = std::fs::read_to_string(&log).unwrap_or_default();
        match ended {
            crate::process::Ended::Exited(status) if status.success() => {
                return Ok((command, (elapsed * TIMEOUT_FACTOR).max(TIMEOUT_MIN)));
            }
            crate::process::Ended::Exited(_) => {}
            crate::process::Ended::Silent(_) => {
                return Err(format!(
                    "the tests hang before any change (`{}`); fix them first.\n{}",
                    command.join(" "),
                    crate::check::failure_text(&output)
                ));
            }
            crate::process::Ended::NotRun(error) => return Err(format!("{}: {error}", command[0])),
        }
        if !languages::is_compile_error(language, &output) {
            return Err(format!(
                "the tests fail before any change (`{}`); fix them first.\n{}",
                command.join(" "),
                crate::check::failure_text(&output)
            ));
        }
        last_error = output;
    }
    Err(format!(
        "no test command compiles in {}:\n{}",
        build_root.display(),
        crate::check::failure_text(&last_error)
    ))
}

/// Writes one mutant into the worker's copy, runs the tests there, and puts the file back.
fn run_mutant(
    language: Language,
    copy: &Path,
    target: &Target,
    mutant: &Mutant,
    command: &[String],
    timeout: Duration,
) -> Outcome {
    let path = copy.join(&target.path);
    let mutated = format!(
        "{}{}{}",
        &target.text[..mutant.start],
        mutant.replacement,
        &target.text[mutant.end..]
    );
    if std::fs::write(&path, mutated).is_err() {
        return Outcome::NoCompile;
    }
    let outcome = run_tests(language, copy, command, timeout);
    if let Err(error) = std::fs::write(&path, &target.text) {
        eprintln!("guardian: couldn't restore {}: {error}", path.display());
    }
    outcome
}

/// Runs the tests with a time limit. Standard error goes to a file, not a pipe, so a chatty
/// test can't fill the pipe and stall while nobody reads it.
fn run_tests(language: Language, copy: &Path, command: &[String], timeout: Duration) -> Outcome {
    let errors = copy.with_extension("stderr");
    let Ok(stderr_file) = std::fs::File::create(&errors) else {
        return Outcome::NoCompile;
    };
    let mut process = Command::new(&command[0]);
    process
        .args(&command[1..])
        .envs(languages::test_environment(language, copy))
        .envs(languages::copy_environment(language, copy))
        .current_dir(copy)
        .stdout(Stdio::null())
        .stderr(stderr_file);
    crate::process::new_process_group(&mut process);
    let Ok(mut child) = process.spawn() else {
        return Outcome::NoCompile;
    };
    let started = Instant::now();
    let status = loop_until_exit(&mut child, started, timeout);
    let Some(status) = status else {
        crate::process::kill_group(&mut child);
        return Outcome::TimedOut;
    };
    if status.success() {
        return Outcome::Survived;
    }
    let output = std::fs::read_to_string(&errors).unwrap_or_default();
    if languages::is_compile_error(language, &output) {
        Outcome::NoCompile
    } else {
        Outcome::Caught
    }
}

/// Waits for the child to exit, up to `timeout`. None when it ran out of time.
fn loop_until_exit(
    child: &mut std::process::Child,
    started: Instant,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let polls = timeout.as_millis() / POLL_INTERVAL.as_millis() + 1;
    for _ in 0..polls {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(POLL_INTERVAL),
            Ok(None) | Err(_) => return None,
        }
    }
    None
}

/// One copy of the build root per worker, without build outputs, caches or `.git`.
fn make_copies(
    language: Language,
    build_root: &Path,
    workers: usize,
) -> Result<Vec<PathBuf>, String> {
    remove_copies(build_root);
    let caches = languages::cache_directories(language, build_root);
    // A cache the project keeps inside the build root under a name of its own is cloned
    // below, never copied file by file.
    // Canonical, as `build_root` is, so a cache named through a symlink still matches.
    let skipped: Vec<PathBuf> = caches
        .iter()
        .map(|(cache, _)| cache.canonicalize().unwrap_or_else(|_| cache.clone()))
        .collect();
    let files = source_files(build_root, &skipped)?;
    let mut copies = Vec::with_capacity(workers);
    for worker in 0..workers {
        let copy = build_root.join(WORK_ROOT).join(worker.to_string());
        for relative in &files {
            let target = copy.join(relative);
            let parent = target.parent().expect("a copied file is inside the copy");
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
            std::fs::copy(build_root.join(relative), &target)
                .map_err(|error| format!("{}: {error}", target.display()))?;
        }
        for (cache, name) in &caches {
            clone_cache(cache, &copy.join(name));
        }
        copies.push(copy);
    }
    Ok(copies)
}

/// Gives a worker's copy the warm build cache, so its first test run compiles only what the
/// mutant changed. A copy-on-write clone (APFS, Btrfs, XFS) is near instant and takes no
/// space. Where cloning fails, the worker builds cold, which is slower but no less correct.
/// The call graph starts its own Rust build the same way.
pub fn clone_cache(source: &Path, target: &Path) {
    if !source.is_dir() {
        return;
    }
    let mut command = Command::new("cp");
    if cfg!(target_os = "macos") {
        command.arg("-cR");
    } else {
        command.args(["-R", "--reflink=auto"]);
    }
    let cloned = command.arg(source).arg(target).output();
    if !cloned.is_ok_and(|output| output.status.success()) {
        eprintln!(
            "guardian: couldn't clone {}; that worker builds cold",
            source.display()
        );
    }
}

/// The files to copy under `build_root`: everything but generated folders and `skipped`.
fn source_files(build_root: &Path, skipped: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut pending = vec![PathBuf::new()];
    let mut files = Vec::new();
    for _ in 0..COPY_FILES_MAX {
        let Some(relative) = pending.pop() else {
            return Ok(files);
        };
        let entries = std::fs::read_dir(build_root.join(&relative))
            .map_err(|error| format!("{}: {error}", relative.display()))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if languages::GENERATED_DIRECTORIES
                .iter()
                .any(|generated| name == *generated)
            {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && skipped.iter().any(|cache| *cache == entry.path()) {
                continue;
            }
            if kind.is_dir() {
                pending.push(relative.join(&name));
            } else if kind.is_file() {
                files.push(relative.join(&name));
            }
        }
    }
    Err(format!(
        "more than {COPY_FILES_MAX} entries under {}",
        build_root.display()
    ))
}

fn remove_copies(build_root: &Path) {
    let work = build_root.join(WORK_ROOT);
    match std::fs::remove_dir_all(&work) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("guardian: couldn't remove {}: {error}", work.display());
        }
        Ok(()) | Err(_) => {}
    }
}

/// A summary line per file, and each survivor as an S15 finding at its project path.
pub fn summarize(
    project: &Project,
    build_root: &Path,
    tallies: &[Tally],
) -> (String, Vec<FileFindings>) {
    let mut summary = String::new();
    let mut files = Vec::new();
    for tally in tallies {
        let path = project
            .relative(&build_root.join(&tally.path))
            .unwrap_or_else(|| tally.path.clone());
        if let Some(reason) = &tally.skipped {
            let first = reason.lines().next().unwrap_or_default();
            append(
                &mut summary,
                format_args!("mutate {path}: skipped: {first}\n"),
            );
            files.push(FileFindings {
                path,
                findings: Vec::new(),
                notes: Vec::new(),
            });
            continue;
        }
        let compiled = tally.caught + tally.survivors.len();
        append(
            &mut summary,
            format_args!("mutate {path}: {} of {compiled} caught", tally.caught),
        );
        if tally.no_compile > 0 {
            append(
                &mut summary,
                format_args!("; {} did not compile", tally.no_compile),
            );
        }
        summary.push('\n');
        let findings = tally
            .survivors
            .iter()
            .map(|mutant| {
                let message = format!(
                    "`{}` -> `{}` survived: no test or assertion noticed",
                    mutant.original, mutant.replacement
                );
                Finding::at("S15", mutant.line, mutant.column, message)
            })
            .collect();
        files.push(FileFindings {
            path,
            findings,
            notes: Vec::new(),
        });
    }
    (summary, files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mutant(line: usize, function: Option<(usize, usize)>) -> Mutant {
        Mutant {
            line,
            column: 1,
            start: 0,
            end: 1,
            original: "<".to_owned(),
            replacement: "<=",
            function,
        }
    }

    /// Only mutants in a changed function, or on a changed line outside functions, are kept.
    #[test]
    fn only_changed_functions_are_mutated() {
        let lines = ChangedLines {
            new_file: false,
            ranges: vec![(12, 12)],
        };
        assert!(touches_change(&mutant(15, Some((10, 20))), &lines));
        assert!(!touches_change(&mutant(25, Some((22, 30))), &lines));
        assert!(touches_change(&mutant(12, None), &lines));
        assert!(!touches_change(&mutant(13, None), &lines));
        let new_file = ChangedLines {
            new_file: true,
            ranges: Vec::new(),
        };
        assert!(touches_change(&mutant(99, None), &new_file));
    }

    #[test]
    fn options_parse() {
        let arguments = |list: &[&str]| list.iter().map(|&a| a.to_owned()).collect::<Vec<_>>();
        let options = parse(&arguments(&[
            "--changed=main",
            "--workers",
            "3",
            "src/a.zig",
        ]))
        .expect("valid");
        assert_eq!(options.changed.as_deref(), Some("main"));
        assert_eq!(options.workers, Some(3));
        assert_eq!(options.paths, ["src/a.zig"]);
        assert!(parse(&arguments(&["--workers", "0"])).is_err());
        assert!(parse(&arguments(&["--workers"])).is_err());
    }

    /// A cache the project keeps under a name of its own is left out of the copied sources:
    /// it is cloned whole instead.
    #[test]
    fn copies_leave_out_the_build_cache() {
        let dir = crate::testing::TempDir::new("copy-sources");
        dir.write("src/lib.rs", "pub fn f() {}\n");
        dir.write("out/debug/libf.rlib", "built");
        dir.write("target/debug/libf.rlib", "built");
        let skipped = [dir.path().join("out")];
        let mut files = source_files(dir.path(), &skipped).expect("the directory reads");
        files.sort();
        assert_eq!(files, [PathBuf::from("src/lib.rs")]);
        let everything = source_files(dir.path(), &[]).expect("the directory reads");
        assert_eq!(everything.len(), 2, "{everything:?}");
    }

    /// A clone holds what the cache held, so a copy starts warm; a missing cache clones
    /// nothing.
    #[test]
    fn clone_cache_copies_the_build() {
        let dir = crate::testing::TempDir::new("clone-cache");
        dir.write("out/debug/libf.rlib", "built");
        let clone = dir.path().join("copy/target");
        std::fs::create_dir_all(clone.parent().expect("the clone has a parent"))
            .expect("the directory is writable");
        clone_cache(&dir.path().join("out"), &clone);
        let built = std::fs::read_to_string(clone.join("debug/libf.rlib"));
        assert_eq!(built.expect("the clone holds the build"), "built");
        let absent = dir.path().join("copy/none");
        clone_cache(&dir.path().join("missing"), &absent);
        assert!(!absent.exists());
    }
}
