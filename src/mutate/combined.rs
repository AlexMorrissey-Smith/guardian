//! Most mutants from one build. Compiling takes most of mutation testing's time, so every
//! mutant that can be is compiled into one copy of the project (see `languages::combine`),
//! and the tests then run once per mutant, chosen by an environment variable.
//!
//! What this says is checked before anything counts:
//!
//! - A mutant whose copy doesn't compile is counted as not compiling, and the rest are built
//!   again, up to `ROUNDS_MAX` times. An error elsewhere sends all of them to be run one by one.
//! - The tests must pass with no mutant chosen, or all of them are run one by one.
//! - A mutant the tests don't notice here is run again by itself, so that a survivor is always
//!   seen in the plain code.
//!
//! `zig build test` keeps a test run that passed and skips it next time, even when the
//! environment changed. So the first build runs with every mutated function made to panic:
//! only a test binary that never runs mutated code passes then, and skipping it later is
//! right. The run with no mutant happens in a clone, so its passes don't reach the cache, and
//! each worker runs in a clone of its own, made again after a mutant passes there.

use super::{Chosen, Outcome, Target};
use crate::languages::combine::{self, Choice, Copyable, Expanded, Line};
use crate::registry::Language;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// More rounds than this of taking out mutants that don't compile, and the rest run one by one.
const ROUNDS_MAX: usize = 50;

/// One mutant compiled in: its file, its place in the file's list, and where it goes.
#[derive(Debug, Clone, Copy)]
struct Active {
    file: usize,
    mutant: usize,
    choice: Choice,
}

/// By file and mutant: what became of each, or None for those to run by themselves.
pub type Results = Vec<Vec<Option<Outcome>>>;

pub fn run(
    language: Language,
    build_root: &Path,
    targets: &[Target],
    chosen: &Chosen,
    workers: usize,
) -> Results {
    let mut results: Results = targets
        .iter()
        .map(|target| vec![None; target.mutants.len()])
        .collect();
    let copyables: Vec<Vec<Copyable>> = targets
        .iter()
        .map(|target| {
            if target.mutants.is_empty() {
                Vec::new()
            } else {
                combine::copyable(&target.text)
            }
        })
        .collect();
    let mut active = Vec::new();
    for (file, target) in targets.iter().enumerate() {
        for (index, mutant) in target.mutants.iter().enumerate() {
            let Some(function) = combine::function_of(&copyables[file], mutant.start, mutant.end)
            else {
                continue;
            };
            let number = u32::try_from(active.len() + 1).expect("fewer than 4 billion mutants");
            active.push(Active {
                file,
                mutant: index,
                choice: Choice {
                    number,
                    function,
                    start: mutant.start,
                    end: mutant.end,
                    replacement: mutant.replacement,
                },
            });
        }
    }
    if active.len() < 2 {
        return results; // One mutant gains nothing from a build of its own.
    }
    let copy = match super::make_copies(language, build_root, &["combined"]) {
        Ok(mut copies) => copies.remove(0),
        Err(error) => {
            eprintln!("guardian: no combined build ({error}); mutants run one by one");
            return results;
        }
    };
    let total = active.len();
    eprintln!("guardian: {total} mutant(s) in one build");
    if !compile(
        language,
        &copy,
        targets,
        &copyables,
        &mut active,
        &mut results,
        chosen,
    ) {
        return results;
    }
    if !passes_unchanged(language, &copy, chosen) {
        eprintln!(
            "guardian: the combined build fails with no mutant chosen; mutants run one by one"
        );
        return results;
    }
    let outcomes = run_each(language, &copy, targets, &active, chosen, workers);
    for (entry, outcome) in active.iter().zip(outcomes) {
        results[entry.file][entry.mutant] = match outcome {
            Outcome::Caught | Outcome::TimedOut => Some(outcome),
            // A survivor is checked again by itself; one that didn't compile here, too.
            Outcome::Survived | Outcome::NoCompile => None,
        };
    }
    results
}

/// Builds with every active mutant, taking out those that don't compile. False when the
/// build can't be made to compile, which leaves the rest to run one by one.
fn compile(
    language: Language,
    copy: &Path,
    targets: &[Target],
    copyables: &[Vec<Copyable>],
    active: &mut Vec<Active>,
    results: &mut Results,
    chosen: &Chosen,
) -> bool {
    let library = Library::find(copy);
    for _ in 0..ROUNDS_MAX {
        let Some(expanded) = write(copy, targets, copyables, active) else {
            return false;
        };
        let errors = copy.with_extension("build.stderr");
        let variable = (combine::VARIABLE, combine::TRAP);
        let (outcome, output) =
            super::run_tests(language, copy, &chosen.0, chosen.1, Some(variable), &errors);
        if outcome != Outcome::NoCompile {
            return true;
        }
        let before = active.len();
        for places in combine::error_places(&output, |path| library.holds(path)) {
            let kinds: Vec<(usize, Line)> = places
                .iter()
                .filter_map(|(path, line)| {
                    let file = targets
                        .iter()
                        .position(|target| names(path, &target.path))?;
                    let lines = &expanded[file].as_ref()?.lines;
                    Some((file, *lines.get(line.saturating_sub(1))?))
                })
                .collect();
            // The nearest mutant is to blame. Only with none in sight is it a function.
            let is_copy = |(_, kind): &&(usize, Line)| matches!(kind, Line::Copy(_));
            let is_chooser = |(_, kind): &&(usize, Line)| matches!(kind, Line::Chooser(_));
            let blamed = kinds
                .iter()
                .find(is_copy)
                .or_else(|| kinds.iter().find(is_chooser));
            match blamed {
                Some(&(_, Line::Copy(number))) => {
                    for entry in active.iter().filter(|entry| entry.choice.number == number) {
                        results[entry.file][entry.mutant] = Some(Outcome::NoCompile);
                    }
                    active.retain(|entry| entry.choice.number != number);
                }
                // Its copies can't be built this way: they run by themselves.
                Some(&(file, Line::Chooser(function))) => active
                    .retain(|entry| !(entry.file == file && entry.choice.function == function)),
                Some((_, Line::Plain)) | None => {}
            }
        }
        if active.len() == before || active.is_empty() {
            if !active.is_empty() {
                eprintln!(
                    "guardian: the combined build doesn't compile; mutants run one by one\n{}",
                    crate::check::failure_text(&output)
                );
            }
            return false;
        }
    }
    false
}

/// Zig's own library, to tell errors in it from the project's.
struct Library {
    /// None when `zig env` doesn't say.
    folder: Option<PathBuf>,
    /// What the compiler's relative paths start from.
    from: PathBuf,
}

impl Library {
    fn find(copy: &Path) -> Library {
        let output = Command::new("zig").arg("env").current_dir(copy).output();
        let folder = output.ok().and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let folder = PathBuf::from(combine::library_of(&text)?);
            Some(folder.canonicalize().unwrap_or(folder))
        });
        Library {
            folder,
            from: copy.to_path_buf(),
        }
    }

    fn holds(&self, path: &str) -> bool {
        let Some(folder) = &self.folder else {
            return path.contains("/lib/zig/");
        };
        let path = self.from.join(path);
        path.canonicalize().unwrap_or(path).starts_with(folder)
    }
}

/// Whether a path from the compiler is the file at `relative` in the copy.
fn names(path: &str, relative: &str) -> bool {
    path == relative || path.ends_with(&format!("/{relative}"))
}

/// Writes each file with its active mutants into the copy. None when a file can't be written.
fn write(
    copy: &Path,
    targets: &[Target],
    copyables: &[Vec<Copyable>],
    active: &[Active],
) -> Option<Vec<Option<Expanded>>> {
    let mut written = Vec::with_capacity(targets.len());
    for (file, target) in targets.iter().enumerate() {
        let chosen: Vec<Choice> = active
            .iter()
            .filter(|entry| entry.file == file)
            .map(|entry| entry.choice)
            .collect();
        let path = copy.join(&target.path);
        if chosen.is_empty() {
            std::fs::write(&path, &target.text).ok()?;
            written.push(None);
            continue;
        }
        let expanded = combine::expand(&target.text, &copyables[file], &chosen);
        if let Err(error) = std::fs::write(&path, &expanded.text) {
            eprintln!("guardian: {}: {error}", path.display());
            return None;
        }
        written.push(Some(expanded));
    }
    Some(written)
}

/// Runs the tests with no mutant chosen, in a clone of the copy so that the passes it leaves
/// in the cache don't hide a mutant later.
fn passes_unchanged(language: Language, copy: &Path, chosen: &Chosen) -> bool {
    let clone = copy.with_extension("unchanged");
    super::clone_cache(copy, &clone);
    let errors = clone.with_extension("stderr");
    let variable = (combine::VARIABLE, "0");
    let (outcome, _) = super::run_tests(
        language,
        &clone,
        &chosen.0,
        chosen.1,
        Some(variable),
        &errors,
    );
    remove(&clone);
    outcome == Outcome::Survived
}

/// Makes `place` a new clone of `copy`.
fn fresh(copy: &Path, place: &Path) {
    remove(place);
    super::clone_cache(copy, place);
}

fn remove(place: &Path) {
    if let Err(error) = std::fs::remove_dir_all(place) {
        eprintln!("guardian: couldn't remove {}: {error}", place.display());
    }
}

/// Runs the tests once per active mutant, `workers` at a time, all in the one copy.
fn run_each(
    language: Language,
    copy: &Path,
    targets: &[Target],
    active: &[Active],
    chosen: &Chosen,
    workers: usize,
) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let mut outcomes: Vec<(usize, Outcome)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers.clamp(1, active.len()))
            .map(|worker| {
                let next = &next;
                let done = &done;
                scope.spawn(move || {
                    // Each worker in a clone of the trap build: a mutant that passes leaves its
                    // pass in the cache, which would hide the next, so the clone is made again.
                    let place = copy.with_extension(format!("worker{worker}"));
                    super::clone_cache(copy, &place);
                    let mut finished = Vec::new();
                    for _ in 0..active.len() {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(entry) = active.get(index) else {
                            break;
                        };
                        let number = entry.choice.number.to_string();
                        let errors = copy.with_extension(format!("{number}.stderr"));
                        let variable = (combine::VARIABLE, number.as_str());
                        let (outcome, _) = super::run_tests(
                            language,
                            &place,
                            &chosen.0,
                            chosen.1,
                            Some(variable),
                            &errors,
                        );
                        if let Err(error) = std::fs::remove_file(&errors) {
                            eprintln!("guardian: couldn't remove {}: {error}", errors.display());
                        }
                        if outcome == Outcome::Survived {
                            fresh(copy, &place);
                        }
                        let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                        let target = &targets[entry.file];
                        let mutant = &target.mutants[entry.mutant];
                        let label = match outcome {
                            Outcome::Survived => "unnoticed; running it by itself",
                            other @ (Outcome::Caught | Outcome::NoCompile | Outcome::TimedOut) => {
                                super::label(other)
                            }
                        };
                        eprintln!(
                            "[{count}/{}] {}:{}: {}: {label}",
                            active.len(),
                            target.path,
                            mutant.line,
                            super::describe(mutant),
                        );
                        finished.push((index, outcome));
                    }
                    remove(&place);
                    finished
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a mutation worker doesn't panic"))
            .collect()
    });
    outcomes.sort_by_key(|&(index, _)| index);
    assert_eq!(outcomes.len(), active.len());
    outcomes.into_iter().map(|(_, outcome)| outcome).collect()
}
