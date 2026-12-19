//! Mutation testing: are the tests and assertions checking anything? Makes one small change
//! at a time (flips `<` to `<=`, `and` to `or`, `+` to `-`, `0` to `1`, takes a statement
//! out), runs the tests, and reports each change they don't notice as S15. A surviving mutant
//! marks behavior no test or assertion pins down. Ported from the legacy `tools/mutate.zig`,
//! and made faster:
//!
//! - In `check`, only functions that changed are mutated, not whole files.
//! - Most mutants are compiled into one build and chosen at run time (`combined`), so the
//!   project compiles once, not once per mutant. The rest run one at a time.
//! - Mutants run in parallel, in copies of the project, so the working tree never changes.
//! - Mutants the project accepts as invisible, with a reason, aren't reported (`accepted`).
//! - The fastest test command that works is used (`zig test src/root.zig` before
//!   `zig build test`).
//! - A run counts as hung after a multiple of the baseline test time, not a fixed 10 minutes,
//!   and the whole process group is killed, so no test process lingers.
//!
//! A mutant that doesn't compile is reported as such and left out of the score: it says
//! nothing about the tests.

mod accepted;
mod combined;

use crate::config;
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
/// Held while a run uses `WORK_ROOT`. The system lets go of it however the run ends.
const LOCK: &str = ".guardian/mutate.lock";
/// The build cache that each copy's starts as a clone of. It holds what the tests of the
/// unchanged project need, where the project's own cache holds every build it ever made.
const CACHE: &str = ".guardian/cache";
/// The cache is kept between runs until it is larger than this, then built again.
const CACHE_BYTES_MAX: u64 = 1024 * 1024 * 1024;
/// A worker's cache gains a build of the tests with each mutant, so after this many it
/// starts again from the clone.
const MUTANTS_PER_CACHE: usize = 8;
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
    /// The name of the function it is in, or `file`.
    pub owner: String,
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
    /// The caught mutants, to find entries of the accepted list that are now caught.
    pub caught_mutants: Vec<Mutant>,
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
    let (summary, files) = summarize(&project, &build_root, &targets, &tallies)?;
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
        let mut mutants = languages::mutants(language, &text);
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

/// Runs every mutant of every target, and tallies the outcomes per file. Mutants that can be
/// are compiled into one build first; the rest, and any it didn't catch, run one at a time.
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
    let files: Vec<String> = targets
        .iter()
        .filter(|target| !target.mutants.is_empty())
        .map(|target| target.path.clone())
        .collect();
    let lock = lock(build_root)?
        .ok_or_else(|| format!("another mutation run is using {}", build_root.display()))?;
    remove_copies(build_root);
    let cache = build_root.join(CACHE);
    if is_larger(&cache, CACHE_BYTES_MAX) {
        remove_directory(&cache);
    }
    let chosen = choose_command(language, build_root, &files)?;
    let mut results = combined::run(language, build_root, targets, &chosen, workers);
    let jobs: Vec<(usize, usize)> = results
        .iter()
        .enumerate()
        .flat_map(|(file, outcomes)| {
            outcomes
                .iter()
                .enumerate()
                .filter(|(_, outcome)| outcome.is_none())
                .map(move |(mutant, _)| (file, mutant))
        })
        .collect();
    if !jobs.is_empty() {
        for (index, outcome) in run_alone(language, build_root, targets, &jobs, &chosen, workers)? {
            let (file, mutant) = jobs[index];
            results[file][mutant] = Some(outcome);
        }
    }
    for (file, outcomes) in results.iter().enumerate() {
        let tally = &mut tallies[file];
        for (mutant, outcome) in outcomes.iter().enumerate() {
            let mutant = targets[file].mutants[mutant].clone();
            match outcome.expect("every mutant ran") {
                Outcome::Caught | Outcome::TimedOut => {
                    tally.caught += 1;
                    tally.caught_mutants.push(mutant);
                }
                Outcome::NoCompile => tally.no_compile += 1,
                Outcome::Survived => tally.survivors.push(mutant),
            }
        }
    }
    remove_copies(build_root);
    drop(lock);
    Ok(tallies)
}

/// The lock on `WORK_ROOT`, or None when another run holds it.
fn lock(build_root: &Path) -> Result<Option<std::fs::File>, String> {
    let path = build_root.join(LOCK);
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let file = std::fs::File::create(&path).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(failed(error)),
    }
}

/// Removes the copies of a run that was killed before it could. Cheap when there are none, so
/// the hooks call it.
pub fn remove_leftovers(build_root: &Path) {
    if !build_root.join(WORK_ROOT).is_dir() {
        return;
    }
    // Without the lock, a run may be using them; the next call tries again.
    if let Ok(Some(_lock)) = lock(build_root) {
        remove_copies(build_root);
    }
}

/// Whether the files under `directory` add up to more than `bytes`.
fn is_larger(directory: &Path, bytes: u64) -> bool {
    let mut pending = vec![directory.to_path_buf()];
    let mut total = 0;
    for _ in 0..COPY_FILES_MAX {
        let Some(path) = pending.pop() else {
            return false;
        };
        for entry in std::fs::read_dir(&path).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(found) if found.is_dir() => pending.push(entry.path()),
                Ok(found) => total += found.len(),
                Err(_) => {}
            }
        }
        if total > bytes {
            return true;
        }
    }
    true // Too many folders to count.
}

/// Runs each job by itself, each worker in its own copy: writes the mutant, runs the tests
/// and puts the file back. Returns each job's place in `jobs` with its outcome.
fn run_alone(
    language: Language,
    build_root: &Path,
    targets: &[Target],
    jobs: &[(usize, usize)],
    (command, timeout): &Chosen,
    workers: usize,
) -> Result<Vec<(usize, Outcome)>, String> {
    let workers = workers.clamp(1, jobs.len());
    let names: Vec<String> = (0..workers).map(|worker| worker.to_string()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let copies = make_copies(language, build_root, &names)?;
    eprintln!(
        "guardian: {} mutant(s) one by one, {workers} worker(s)",
        jobs.len()
    );
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let outcomes = std::thread::scope(|scope| {
        let handles: Vec<_> = copies
            .iter()
            .map(|copy| {
                scope.spawn(|| {
                    let mut finished: Vec<(usize, Outcome)> = Vec::new();
                    for _ in 0..jobs.len() {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(file, mutant)) = jobs.get(index) else {
                            break;
                        };
                        if !finished.is_empty() && finished.len().is_multiple_of(MUTANTS_PER_CACHE)
                        {
                            let cache = languages::copy_cache(language, copy);
                            remove_directory(&cache);
                            clone_cache(&build_root.join(CACHE), &cache);
                        }
                        let target = &targets[file];
                        let mutant = &target.mutants[mutant];
                        let outcome = run_mutant(language, copy, target, mutant, command, *timeout);
                        let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                        eprintln!(
                            "[{count}/{}] {}:{}: {}: {}",
                            jobs.len(),
                            target.path,
                            mutant.line,
                            describe(mutant),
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
            .collect::<Vec<_>>()
    });
    assert_eq!(outcomes.len(), jobs.len());
    Ok(outcomes)
}

/// The change, as `a` -> `b`, or the statement taken out.
fn describe(mutant: &Mutant) -> String {
    if mutant.replacement.is_empty() {
        format!("`{}` taken out", mutant.original)
    } else {
        format!("`{}` -> `{}`", mutant.original, mutant.replacement)
    }
}

/// A test command, and how long one run of it may take.
type Chosen = (Vec<String>, Duration);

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
/// gives way to the next; tests that fail before any change stop everything. The project's
/// own command, from `guardian.toml`, is the only one tried when it has one.
fn choose_command(
    language: Language,
    build_root: &Path,
    files: &[String],
) -> Result<Chosen, String> {
    let mut last_error = String::new();
    let log = build_root.join(BASELINE_LOG);
    let commands = match configured_command(build_root)? {
        Some(command) => vec![command],
        None => languages::test_commands(language, build_root, files),
    };
    for command in commands {
        let started = Instant::now();
        let mut process = Command::new(&command[0]);
        process
            .args(&command[1..])
            .envs(languages::cache_environment(
                language,
                &build_root.join(CACHE),
            ))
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

/// The test command for mutation testing that the nearest `guardian.toml` names, as
/// `[mutate] test = ["zig", "build", "unit"]`. A project whose usual test step also lints or
/// checks formatting names one that only runs the tests: those checks would see mutants.
pub fn configured_command(build_root: &Path) -> Result<Option<Vec<String>>, String> {
    let Some(folder) = build_root
        .ancestors()
        .find(|folder| folder.join(config::FILE).is_file())
    else {
        return Ok(None);
    };
    let table = config::read(folder)?;
    let Some(words) = table.get("mutate").and_then(|mutate| mutate.get("test")) else {
        return Ok(None);
    };
    let command: Option<Vec<String>> = words.as_array().and_then(|parts| {
        parts
            .iter()
            .map(|part| part.as_str().map(str::to_owned))
            .collect()
    });
    match command {
        Some(command) if !command.is_empty() => Ok(Some(command)),
        _ => Err(format!(
            "{}: `[mutate] test` must be a list of words, such as [\"zig\", \"build\", \"unit\"]",
            config::FILE
        )),
    }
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
    let errors = copy.with_extension("stderr");
    let (outcome, _) = run_tests(language, copy, command, timeout, None, &errors);
    if let Err(error) = std::fs::write(&path, &target.text) {
        eprintln!("guardian: couldn't restore {}: {error}", path.display());
    }
    outcome
}

/// Runs the tests with a time limit, and `variable` set if given. Standard error goes to
/// `errors`, not a pipe, so a chatty test can't fill the pipe and stall while nobody reads it.
/// Returns the outcome and what the tests wrote there.
fn run_tests(
    language: Language,
    copy: &Path,
    command: &[String],
    timeout: Duration,
    variable: Option<(&str, &str)>,
    errors: &Path,
) -> (Outcome, String) {
    let Ok(stderr_file) = std::fs::File::create(errors) else {
        return (Outcome::NoCompile, String::new());
    };
    let mut process = Command::new(&command[0]);
    process
        .args(&command[1..])
        .envs(languages::copy_environment(language, copy))
        .envs(variable)
        .current_dir(copy)
        .stdout(Stdio::null())
        .stderr(stderr_file);
    crate::process::new_process_group(&mut process);
    let Ok(mut child) = process.spawn() else {
        return (Outcome::NoCompile, String::new());
    };
    let started = Instant::now();
    let status = loop_until_exit(&mut child, started, timeout);
    let Some(status) = status else {
        crate::process::kill_group(&mut child);
        return (Outcome::TimedOut, String::new());
    };
    let output = std::fs::read_to_string(errors).unwrap_or_default();
    let outcome = if status.success() {
        Outcome::Survived
    } else if languages::is_compile_error(language, &output) {
        Outcome::NoCompile
    } else {
        Outcome::Caught
    };
    (outcome, output)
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

/// A copy of the build root for each name, without build outputs, caches or `.git`, each
/// with a clone of the build cache.
fn make_copies(
    language: Language,
    build_root: &Path,
    names: &[&str],
) -> Result<Vec<PathBuf>, String> {
    // A cache the project keeps inside the build root under a name of its own isn't copied.
    // Canonical, as `build_root` is, so a cache named through a symlink still matches.
    let skipped: Vec<PathBuf> = languages::cache_directories(language, build_root)
        .into_iter()
        .map(|cache| cache.canonicalize().unwrap_or(cache))
        .collect();
    let files = source_files(build_root, &skipped)?;
    let mut copies = Vec::with_capacity(names.len());
    for name in names {
        let copy = build_root.join(WORK_ROOT).join(name);
        for relative in &files {
            let target = copy.join(relative);
            let parent = target.parent().expect("a copied file is inside the copy");
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
            std::fs::copy(build_root.join(relative), &target)
                .map_err(|error| format!("{}: {error}", target.display()))?;
        }
        clone_cache(
            &build_root.join(CACHE),
            &languages::copy_cache(language, &copy),
        );
        link_outside(language, build_root, &copy)?;
        copies.push(copy);
    }
    Ok(copies)
}

/// Links each dependency the build names by a path outside it, such as `../lib`, where that
/// path leads from the copy, which is deeper in the tree than the build root.
fn link_outside(language: Language, build_root: &Path, copy: &Path) -> Result<(), String> {
    for path in languages::outside_dependencies(language, build_root) {
        let Ok(real) = build_root.join(&path).canonicalize() else {
            continue; // The build fails the same way in the project.
        };
        let mut link = copy.to_path_buf();
        for part in Path::new(&path).components() {
            match part {
                std::path::Component::ParentDir => {
                    link.pop();
                }
                std::path::Component::Normal(name) => link.push(name),
                std::path::Component::CurDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_) => {}
            }
        }
        if link.exists() || !link.starts_with(build_root.join(WORK_ROOT)) {
            continue;
        }
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link)
            .map_err(|error| format!("{}: {error}", link.display()))?;
    }
    Ok(())
}

/// Gives a worker's copy the warm build cache, so its first test run compiles only what the
/// mutant changed. A copy-on-write clone (APFS, Btrfs, XFS) is near instant and takes no
/// space. Where cloning fails, the worker builds cold, which is slower but no less correct.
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
    remove_directory(&build_root.join(WORK_ROOT));
}

fn remove_directory(directory: &Path) {
    match std::fs::remove_dir_all(directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("guardian: couldn't remove {}: {error}", directory.display());
        }
        Ok(()) | Err(_) => {}
    }
}

/// A summary line per file, and each survivor as an S15 finding at its project path. Survivors
/// the project's accepted list names aren't reported; an entry whose mutant is now caught is.
pub fn summarize(
    project: &Project,
    build_root: &Path,
    targets: &[Target],
    tallies: &[Tally],
) -> Result<(String, Vec<FileFindings>), String> {
    let accepted = accepted::Accepted::load(&project.root)?;
    let mut summary = String::new();
    let mut files = Vec::new();
    for (tally, target) in tallies.iter().zip(targets) {
        let path = project
            .relative(&build_root.join(&tally.path))
            .unwrap_or_else(|| tally.path.clone());
        let key = |mutant: &Mutant| accepted::key(&path, &target.text, mutant);
        let (kept, survivors): (Vec<&Mutant>, Vec<&Mutant>) = tally
            .survivors
            .iter()
            .partition(|&mutant| accepted.holds(&key(mutant)));
        let compiled = tally.caught + tally.survivors.len();
        append(
            &mut summary,
            format_args!("mutate {path}: {} of {compiled} caught", tally.caught),
        );
        if !kept.is_empty() {
            append(&mut summary, format_args!("; {} accepted", kept.len()));
        }
        if tally.no_compile > 0 {
            append(
                &mut summary,
                format_args!("; {} did not compile", tally.no_compile),
            );
        }
        summary.push('\n');
        for mutant in &tally.caught_mutants {
            let entry = key(mutant);
            if accepted.holds(&entry) {
                append(
                    &mut summary,
                    format_args!(
                        "  now caught, so take it out of {}: {entry}\n",
                        accepted::FILE
                    ),
                );
            }
        }
        let findings = survivors
            .iter()
            .map(|mutant| {
                let message = format!(
                    "{} survived: no test or assertion noticed. If none can, add `{}` to {} with the reason",
                    describe(mutant),
                    key(mutant),
                    accepted::FILE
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
    Ok((summary, files))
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
            owner: "f".to_owned(),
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
        dir.write("src/main.zig", "pub fn main() void {}\n");
        dir.write("out/o/ab/main.o", "built");
        dir.write("zig-out/bin/main", "built");
        let skipped = [dir.path().join("out")];
        let mut files = source_files(dir.path(), &skipped).expect("the directory reads");
        files.sort();
        assert_eq!(files, [PathBuf::from("src/main.zig")]);
        let everything = source_files(dir.path(), &[]).expect("the directory reads");
        assert_eq!(everything.len(), 2, "{everything:?}");
    }

    /// A clone holds what the cache held, so a copy starts warm; a missing cache clones
    /// nothing.
    #[test]
    fn clone_cache_copies_the_build() {
        let dir = crate::testing::TempDir::new("clone-cache");
        dir.write("out/o/ab/main.o", "built");
        let clone = dir.path().join("copy/.zig-cache");
        std::fs::create_dir_all(clone.parent().expect("the clone has a parent"))
            .expect("the directory is writable");
        clone_cache(&dir.path().join("out"), &clone);
        let built = std::fs::read_to_string(clone.join("o/ab/main.o"));
        assert_eq!(built.expect("the clone holds the build"), "built");
        let absent = dir.path().join("copy/none");
        clone_cache(&dir.path().join("missing"), &absent);
        assert!(!absent.exists());
    }

    /// The copies of a killed run go, and those of a run still going stay.
    #[test]
    fn leftovers_go_when_no_run_holds_the_lock() {
        let dir = crate::testing::TempDir::new("leftovers");
        dir.write(".guardian/mutate/0/a.zig", "");
        let copies = dir.path().join(WORK_ROOT);
        let held = lock(dir.path()).expect("the directory is writable");
        assert!(held.is_some());
        remove_leftovers(dir.path());
        assert!(copies.is_dir(), "a run is using them");
        drop(held);
        remove_leftovers(dir.path());
        assert!(!copies.exists());
    }

    #[test]
    fn size_counts_nested_files() {
        let dir = crate::testing::TempDir::new("size");
        dir.write("a", "12345");
        dir.write("b/c", "12345");
        assert!(is_larger(dir.path(), 9));
        assert!(!is_larger(dir.path(), 10));
        assert!(!is_larger(&dir.path().join("missing"), 0));
    }
}
