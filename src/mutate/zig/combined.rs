//! Most mutants from one build. Compiling takes most of mutation testing's time, so every
//! mutant that can be is compiled into one copy of the project (see `languages::zig::combine`),
//! and the tests then run once per mutant, chosen by an environment variable. Its test binaries
//! are run directly, and for each mutant only those that call its function, quickest first, up
//! to the first that fails.
//!
//! What this says is checked before anything counts:
//!
//! - A mutant whose copy doesn't compile is counted as not compiling, and the rest are built
//!   again, up to `ROUNDS_MAX` times. An error elsewhere sends all of them to be run one by one.
//! - The tests must pass with no mutant chosen, or all of them are run one by one. Where a
//!   binary fails as a whole but some of its tests pass by themselves, only the tests that fail
//!   alone are set aside, and named: a test that reads the source tree, such as a self-lint,
//!   sees guardian's mutants there. Its mutants are then judged by the binary's other tests, and
//!   one they miss still runs by itself, where every test runs.
//! - Which functions a binary calls is what it called in a run of the original code. Until a
//!   mutated function is called, a run is the same as that one, so a binary that never called it
//!   can't notice its mutants.
//! - A mutant the tests don't notice here is run again by itself, so that a survivor is seen in
//!   the plain code, unless `probes` proves it would do the same there. Those get a second run
//!   here instead, with another seed. `[mutate] recheck = "all"` runs them all again.
//!
//! `zig build test` keeps a test run that passed and skips it next time, even when the
//! environment changed. So the first build runs with every mutated function made to exit:
//! only a test binary that never runs mutated code passes then, and it shows every other.
//! Where binaries can't be run directly, each mutant runs the whole command, in a worker's
//! clone of that build, made again after a mutant passes there.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::direct::{self, End, Limits};
use super::session;
use super::{Chosen, LANGUAGE, Outcome, Recorder, Results, Target, Verdict};
use crate::languages;
use crate::languages::zig::combine::{self, Choice, Copyable, Expanded, Line};
use crate::languages::zig::units::{self, Invocation, Log};
use crate::progress;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// More rounds than this of taking out mutants that don't compile, and the rest run one by one.
const ROUNDS_MAX: usize = 50;

/// How long the combined build may take. It compiles every mutant at once.
const BUILD_TIMEOUT: Duration = Duration::from_hours(1);
/// The limit for a test binary's first run, which sets its limits from then on.
const BASELINE_TIMEOUT: Duration = Duration::from_mins(15);

/// What starting a test binary takes, for the estimate of the time left.
const START_SECONDS: f64 = 0.02;

/// What compiling and testing one mutant by itself takes, for that estimate.
const ALONE_SECONDS: f64 = 2.5;
/// How many of the mutants in the combined build nothing notices, for that estimate.
const UNNOTICED_SHARE: f64 = 0.1;

/// One mutant compiled in: its file, its place in the file's list, and where it goes.
#[derive(Debug, Clone)]
struct Active {
    file: usize,
    mutant: usize,
    choice: Choice,
}

/// What the combined build showed beside its results.
#[derive(Debug, Default)]
pub struct Shown {
    /// How long each test binary may take.
    pub limits: BTreeMap<String, Limits>,
    pub unnoticed: Unnoticed,
}

/// Each mutant that ran and that nothing noticed, by file and mutant, with the names of the test
/// binaries that called its function.
pub type Unnoticed = BTreeMap<(usize, usize), BTreeSet<String>>;

/// Fills in the results it can.
pub fn run(
    build_root: &Path,
    targets: &[Target],
    chosen: &Chosen,
    workers: usize,
    recorder: &Recorder<'_>,
    results: &mut Results,
) -> Shown {
    let none = Shown::default();
    let copyables = copyables_of(targets, results);
    let mut active = active(targets, &copyables, results, chosen);
    if active.len() < 2 {
        return none; // One mutant gains nothing from a build of its own.
    }
    let copy = match super::make_copies(LANGUAGE, build_root, &["combined"]) {
        Ok(mut copies) => copies.remove(0),
        Err(error) => {
            eprintln!("guardian: no combined build ({error}); mutants run one by one");
            return none;
        }
    };
    eprintln!("guardian: {} mutant(s) in one build", active.len());
    let build = Build {
        copy: &copy,
        targets,
        chosen,
    };
    let Some(output) = build.compile(&copyables, &mut active, results, recorder) else {
        return none;
    };
    let places = worker_places(&copy, chosen, workers, active.len());
    let binaries = chosen
        .units
        .as_ref()
        .map_err(String::clone)
        .and_then(|_| build.binaries(&output, &places));
    let (verdicts, shown) = match binaries {
        Ok(binaries) => {
            let waiting = results.iter().flatten().filter(|known| known.is_none());
            let alone = waiting.count().saturating_sub(active.len());
            progress::later(alone_seconds(alone, active.len(), chosen, workers));
            build.run_direct(&binaries, &places, &active, recorder)
        }
        Err(reason) => {
            eprintln!("guardian: the test binaries can't be run directly: {reason}");
            let Some(verdicts) = build.run_whole(&places, &active, recorder) else {
                return none;
            };
            (verdicts, none)
        }
    };
    for (entry, verdict) in active.iter().zip(verdicts) {
        results[entry.file][entry.mutant] = verdict;
    }
    for place in &places {
        super::remove_directory(place);
    }
    shown
}

/// What of each file the combined build can copy, for those with mutants left to run.
fn copyables_of(targets: &[Target], results: &Results) -> Vec<Vec<Copyable>> {
    targets
        .iter()
        .zip(results.iter())
        .map(|(target, known)| {
            if known.iter().all(Option::is_some) {
                Vec::new()
            } else {
                combine::copyable(&target.text)
            }
        })
        .collect()
}

/// A clone of the combined build for each worker that runs its mutants, without the objects
/// that its test binaries were linked from where those binaries run directly.
fn worker_places(copy: &Path, chosen: &Chosen, workers: usize, mutants: usize) -> Vec<PathBuf> {
    if chosen.units.is_ok() {
        drop_debug_objects(copy);
    }
    // Nothing compiles from here on, and a test binary mostly keeps one core busy.
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let runners = if chosen.units.is_ok() && workers == super::default_workers() {
        cores
    } else {
        workers
    };
    let places: Vec<PathBuf> = (0..runners.clamp(1, mutants))
        .map(|worker| copy.with_extension(format!("worker{worker}")))
        .collect();
    progress::phase("copying the build for each worker", 0.0);
    for place in &places {
        super::clone_cache(copy, place);
    }
    places
}

/// A guess at the time that mutants run by themselves take after the combined build: those that
/// aren't in it, and those in it that nothing will notice.
fn alone_seconds(outside: usize, inside: usize, chosen: &Chosen, workers: usize) -> f64 {
    let number = |count: usize| u32::try_from(count).map_or(0.0, f64::from);
    let share = if chosen.skips_proven {
        0.0
    } else {
        UNNOTICED_SHARE
    };
    (number(outside) + number(inside) * share) * ALONE_SECONDS / number(workers.max(1))
}

/// Removes the object files that the combined build's binaries were linked from. On macOS a
/// failed test looks up its stack trace in them, which takes it a hundred times longer than
/// failing does, and nobody reads the trace. The binaries themselves stay as they are, and
/// their unchanged runs come after this, so a test that needs the files shows there.
fn drop_debug_objects(copy: &Path) {
    let outputs = languages::copy_cache(LANGUAGE, copy).join("o");
    for folder in std::fs::read_dir(&outputs).into_iter().flatten().flatten() {
        for entry in std::fs::read_dir(folder.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            let is_object = path.to_string_lossy().ends_with("_zcu.o");
            if is_object && let Err(error) = std::fs::remove_file(&path) {
                eprintln!("guardian: {}: {error}", path.display());
            }
        }
    }
}

/// The mutants without a result yet that can go in one build, and that some test binary holds.
fn active(
    targets: &[Target],
    copyables: &[Vec<Copyable>],
    results: &Results,
    chosen: &Chosen,
) -> Vec<Active> {
    let mut active = Vec::new();
    for (file, target) in targets.iter().enumerate() {
        let is_held = match &chosen.units {
            Ok(units) => units.holding(&target.path).next().is_some(),
            Err(_) => true,
        };
        for (index, mutant) in target.mutants.iter().enumerate() {
            if results[file][index].is_some() || !is_held {
                continue;
            }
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
                    replacement: mutant.replacement.clone(),
                },
            });
        }
    }
    active
}

/// A test binary of the combined build, and what its unchanged run showed.
struct Binary {
    name: String,
    run: Invocation,
    /// The same with the second seed, if that could make a difference.
    again: Option<Invocation>,
    /// The seeds of `run` and `again`.
    seeds: [u32; 2],
    elapsed: Duration,
    limits: Limits,
    /// The functions it called, by the number of their first mutant.
    reached: BTreeSet<u32>,
    /// False when its own output looks like a failed test's.
    stops_at_failure: bool,
    /// Its tests that call mutated functions, quickest first. None when they can't be run one
    /// by one, so that it has to run whole.
    tests: Option<Vec<Timed>>,
    /// False when a run of the whole binary fails with no mutant chosen, so that only its
    /// tests that pass alone can judge a mutant.
    runs_whole: bool,
}

/// What running each test of a binary alone showed.
struct Tests {
    /// Those that pass alone and call mutated functions, quickest first.
    timed: Vec<Timed>,
    /// The names of those that fail alone with no mutant chosen.
    failing: Vec<String>,
}

/// A test that passes by itself, and what that run showed.
struct Timed {
    index: u32,
    elapsed: Duration,
    /// The functions it called, by the number of their first mutant.
    reached: BTreeSet<u32>,
}

impl Binary {
    /// The tests that call the function with this first mutant. None to run them all.
    fn callers(&self, first: u32) -> Option<Vec<session::Test>> {
        let tests = self.tests.as_ref()?;
        let callers = tests.iter().filter(|test| test.reached.contains(&first));
        Some(
            callers
                .map(|test| session::Test {
                    index: test.index,
                    limit: Limits::of_test(test.elapsed),
                })
                .collect(),
        )
    }

    /// How long its tests of that function take, unchanged.
    fn seconds(&self, first: u32) -> f64 {
        let elapsed = self.tests.as_ref().map_or(self.elapsed, |tests| {
            let callers = tests.iter().filter(|test| test.reached.contains(&first));
            callers.map(|test| test.elapsed).sum()
        });
        elapsed.as_secs_f64()
    }

    /// Runs one mutant in the worker's place.
    fn try_mutant(&self, run: &Invocation, number: u32, first: u32, place: &Path) -> End {
        let from = place.with_file_name("combined");
        let mut command = run.moved(&from, place).command(place);
        command.env(combine::VARIABLE, number.to_string());
        match self.callers(first) {
            Some(tests) if !tests.is_empty() => session::run(&mut command, &tests),
            // A whole run fails anyway. Its tests that pass don't call the function.
            Some(_) | None if !self.runs_whole => {
                End::NotRun("it fails with no mutant chosen".to_owned())
            }
            // It called the function only in a whole run.
            Some(_) | None => direct::run(&mut command, self.limits, self.stops_at_failure).end,
        }
    }
}

/// The combined build, in its copy of the project.
struct Build<'a> {
    copy: &'a Path,
    targets: &'a [Target],
    chosen: &'a Chosen,
}

impl Build<'_> {
    /// Builds with every active mutant, taking out those that don't compile, and returns what
    /// the build printed. None when it can't be made to compile, which leaves the rest to run
    /// one by one.
    fn compile(
        &self,
        copyables: &[Vec<Copyable>],
        active: &mut Vec<Active>,
        results: &mut Results,
        recorder: &Recorder<'_>,
    ) -> Option<String> {
        let library = Library::find(self.copy);
        for round in 1..=ROUNDS_MAX {
            let mutants = active.len();
            let name = format!("building {mutants} mutants into one program, round {round}");
            progress::phase(&name, 0.0);
            let expanded = write(self.copy, self.targets, copyables, active)?;
            let (outcome, output) = self.build_once();
            match outcome {
                // A run never says NoCoverage: that comes from what it reached.
                Outcome::Survived | Outcome::Caught | Outcome::NoCoverage => return Some(output),
                Outcome::NoCompile => {}
                Outcome::TimedOut => {
                    eprintln!(
                        "guardian: the combined build takes too long; mutants run one by one"
                    );
                    return None;
                }
            }
            let before = active.len();
            for places in combine::error_places(&output, |path| library.holds(path)) {
                let kinds: Vec<(usize, Line)> = places
                    .iter()
                    .filter_map(|(path, line)| {
                        let file = self
                            .targets
                            .iter()
                            .position(|target| names(path, &target.path))?;
                        let lines = &expanded[file].as_ref()?.lines;
                        Some((file, *lines.get(line.saturating_sub(1))?))
                    })
                    .collect();
                self.take_out(&kinds, active, results, recorder);
            }
            if active.is_empty() {
                return None;
            }
            if active.len() == before {
                eprintln!(
                    "guardian: the combined build doesn't compile; mutants run one by one\n{}",
                    crate::check::failure_text(LANGUAGE, &units::without_commands(&output))
                );
                return None;
            }
        }
        None
    }

    /// Takes out what an error's places are to blame on: the nearest mutant. Only with none in
    /// sight is it a function, whose copies can't be built this way and run by themselves.
    fn take_out(
        &self,
        kinds: &[(usize, Line)],
        active: &mut Vec<Active>,
        results: &mut Results,
        recorder: &Recorder<'_>,
    ) {
        let is_copy = |(_, kind): &(usize, Line)| matches!(kind, Line::Copy(_));
        let is_chooser = |(_, kind): &(usize, Line)| matches!(kind, Line::Chooser(_));
        let blamed = kinds
            .iter()
            .find(|entry| is_copy(entry))
            .or_else(|| kinds.iter().find(|entry| is_chooser(entry)));
        match blamed {
            Some(&(_, Line::Copy(number))) => {
                for entry in active.iter().filter(|entry| entry.choice.number == number) {
                    let verdict = Verdict::of(Outcome::NoCompile);
                    let target = &self.targets[entry.file];
                    recorder.found(target, &target.mutants[entry.mutant], &verdict);
                    results[entry.file][entry.mutant] = Some(verdict);
                }
                active.retain(|entry| entry.choice.number != number);
            }
            Some(&(file, Line::Chooser(function))) => {
                active.retain(|entry| !(entry.file == file && entry.choice.function == function));
            }
            Some((_, Line::Plain)) | None => {}
        }
    }

    /// Builds once, and runs the tests with every mutated function made to exit.
    fn build_once(&self) -> (Outcome, String) {
        let errors = self.copy.with_extension("build.stderr");
        let command = units::verbose(&self.chosen.command);
        let variable = (combine::VARIABLE, combine::TRAP);
        super::run_tests(
            LANGUAGE,
            self.copy,
            &command,
            self.chosen.timeout.max(BUILD_TIMEOUT),
            Some(variable),
            &errors,
        )
    }

    /// The test binaries that run mutated code, from what the build printed, each timed in an
    /// unchanged run and quickest first. Fails with the reason when one can't be run directly.
    fn binaries(&self, output: &str, places: &[PathBuf]) -> Result<Vec<Binary>, String> {
        progress::phase("timing each test binary", 0.0);
        let mut runs = Log::read(output).runs;
        if runs.is_empty() {
            runs = self.emit()?;
            // The workers' places were cloned before this binary was made, so each needs a copy.
            let binary = self.copy.join("guardian-test");
            if !runs.is_empty() {
                for place in places {
                    std::fs::copy(&binary, place.join("guardian-test"))
                        .map_err(|error| format!("{}: {error}", binary.display()))?;
                }
            }
        }
        let next = AtomicUsize::new(0);
        let mut binaries: Vec<Binary> = std::thread::scope(|scope| {
            let handles: Vec<_> = places
                .iter()
                .map(|place| {
                    let (next, runs) = (&next, &runs);
                    scope.spawn(move || {
                        let mut timed = Vec::new();
                        while let Some(run) = runs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            timed.push(self.time(run, place));
                        }
                        timed
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().expect("a timing thread doesn't panic"))
                .collect::<Result<_, String>>()
        })?;
        binaries.sort_by_key(|binary| binary.elapsed);
        Ok(binaries)
    }

    /// For `zig test <file>`, which prints no commands: compiles its one binary to a place that
    /// each worker's clone then gets too.
    fn emit(&self) -> Result<Vec<Invocation>, String> {
        let units = self.chosen.units.as_ref().map_err(String::clone)?;
        let [unit] = &units.units[..] else {
            return Ok(Vec::new()); // No test binary runs mutated code.
        };
        if units::verbose(&self.chosen.command) != self.chosen.command {
            return Ok(Vec::new());
        }
        let name = Path::new("guardian-test");
        let errors = self.copy.with_extension("build.stderr");
        let mut command = unit.compile_to(name).command(self.copy);
        let timeout = self.chosen.timeout.max(BUILD_TIMEOUT);
        let (outcome, output) =
            super::run_command(LANGUAGE, self.copy, &mut command, timeout, &errors);
        if outcome != Outcome::Survived {
            return Err(crate::check::failure_text(LANGUAGE, &output));
        }
        let mut runs = unit.runs.clone();
        for run in &mut runs {
            "./guardian-test".clone_into(&mut run.argv[0]);
        }
        Ok(runs)
    }

    /// Runs a binary with no mutant chosen, once for its time and once for what it calls, and
    /// each of its tests alone. A binary that fails whole is kept when some of its tests pass
    /// alone: those that fail alone are left out, and only the rest run its mutants.
    fn time(&self, run: &Invocation, place: &Path) -> Result<Binary, String> {
        let from = place.with_file_name(self.copy.file_name().expect("the copy has a name"));
        let file = run.name().to_owned();
        let name = if file == "guardian-test" {
            "test"
        } else {
            &file
        };
        let [seed, other] = self.chosen.seeds;
        let again = run.clone().direct(other);
        let run = run.clone().direct(seed);
        let limits = Limits::same(BASELINE_TIMEOUT);
        let ran = |seeded: &Invocation, value: &str| {
            let mut command = seeded.moved(&from, place).command(place);
            direct::run(command.env(combine::VARIABLE, value), limits, false)
        };
        let moved = run.moved(&from, place);
        let (mut timed, mut called, mut tests) = std::thread::scope(|scope| {
            let timed = scope.spawn(|| ran(&again, "0"));
            let called = scope.spawn(|| ran(&run, combine::REACH));
            let tests = tests_of(&moved, place);
            let joined = "a timing thread doesn't panic";
            (
                timed.join().expect(joined),
                called.join().expect(joined),
                tests,
            )
        });
        if !all_pass(&timed, &called, tests.as_ref()) {
            // Runs side by side can get in each other's way, such as by writing the same file.
            timed = ran(&again, "0");
            called = ran(&run, combine::REACH);
            tests = tests_of(&moved, place);
        }
        let (runs_whole, tests) = usable(name, &timed, &called, tests)?;
        let (reached, elapsed) = reached_and_elapsed(runs_whole, &timed, &called, tests.as_ref());
        let units = self.chosen.units.as_ref().map_err(String::clone)?;
        let draws = units
            .units
            .iter()
            .any(|unit| unit.name == name && unit.draws);
        Ok(Binary {
            name: name.to_owned(),
            run,
            again: (draws && self.chosen.skips_proven).then_some(again),
            seeds: self.chosen.seeds,
            tests: tests.map(|tests| tests.timed),
            runs_whole,
            elapsed,
            limits: Limits::from_baseline(&timed),
            reached,
            stops_at_failure: !direct::looks_failed(&timed.output),
        })
    }

    /// Runs each mutant in the binaries that call its function, and says what they showed.
    fn run_direct(
        &self,
        binaries: &[Binary],
        places: &[PathBuf],
        active: &[Active],
        recorder: &Recorder<'_>,
    ) -> (Vec<Option<Verdict>>, Shown) {
        let (verdicts, mut unnoticed) =
            run_direct(binaries, places, self.targets, active, recorder);
        if let Ok(units) = &self.chosen.units {
            drop_set_aside(&mut unnoticed, binaries, units, self.targets);
        }
        // One with tests set aside was timed failing, which says nothing of a passing run.
        let limits = binaries
            .iter()
            .filter(|binary| binary.runs_whole)
            .map(|binary| (binary.name.clone(), binary.limits));
        let shown = Shown {
            limits: limits.collect(),
            unnoticed,
        };
        (verdicts, shown)
    }

    /// Runs the whole command once per mutant, when it passes with none chosen. None when it
    /// doesn't, which leaves them all to run one by one.
    fn run_whole(
        &self,
        places: &[PathBuf],
        active: &[Active],
        recorder: &Recorder<'_>,
    ) -> Option<Vec<Option<Verdict>>> {
        if !self.passes_unchanged() {
            eprintln!(
                "guardian: the combined build fails with no mutant chosen; mutants run one by one"
            );
            return None;
        }
        eprintln!("guardian: each mutant runs the whole test command");
        Some(self.run_each(places, active, recorder))
    }

    /// Runs the whole command with no mutant chosen, in a clone of the copy so that the passes
    /// it leaves in the cache don't hide a mutant later.
    fn passes_unchanged(&self) -> bool {
        let clone = self.copy.with_extension("unchanged");
        super::clone_cache(self.copy, &clone);
        let errors = clone.with_extension("stderr");
        let variable = (combine::VARIABLE, "0");
        let (outcome, _) = super::run_tests(
            LANGUAGE,
            &clone,
            &self.chosen.command,
            self.chosen.timeout,
            Some(variable),
            &errors,
        );
        super::remove_directory(&clone);
        outcome == Outcome::Survived
    }

    /// Runs the whole command once per active mutant, a worker in each place. None for one that
    /// passed, or didn't compile here: it is checked again by itself.
    fn run_each(
        &self,
        places: &[PathBuf],
        active: &[Active],
        recorder: &Recorder<'_>,
    ) -> Vec<Option<Verdict>> {
        let work = u32::try_from(active.len()).map_or(0.0, f64::from);
        progress::phase("running each mutant", work);
        in_turn(places, active.len(), |place, index| {
            let entry = &active[index];
            let number = entry.choice.number.to_string();
            let errors = place.with_extension(format!("{number}.stderr"));
            let (outcome, _) = super::run_tests(
                LANGUAGE,
                place,
                &self.chosen.command,
                self.chosen.timeout,
                Some((combine::VARIABLE, number.as_str())),
                &errors,
            );
            if let Err(error) = std::fs::remove_file(&errors) {
                eprintln!("guardian: couldn't remove {}: {error}", errors.display());
            }
            progress::worked(1.0);
            match outcome {
                Outcome::Caught | Outcome::TimedOut => {
                    let verdict = Verdict::of(outcome);
                    let target = &self.targets[entry.file];
                    recorder.found(target, &target.mutants[entry.mutant], &verdict);
                    Some(verdict)
                }
                Outcome::Survived => {
                    // Its pass is in the cache now, and would hide the next.
                    super::remove_directory(place);
                    super::clone_cache(self.copy, place);
                    None
                }
                Outcome::NoCompile | Outcome::NoCoverage => None,
            }
        })
    }
}

/// Whether every unchanged run passed, and every test alone.
fn all_pass(timed: &direct::Ran, called: &direct::Ran, tests: Option<&Tests>) -> bool {
    let is_whole = timed.end == End::Passed && called.end == End::Passed;
    is_whole && tests.is_some_and(|tests| tests.failing.is_empty())
}

/// What a binary's unchanged runs called, by the number of each function's first mutant, and
/// how long they took: its whole runs where they pass, or else its tests that pass alone.
fn reached_and_elapsed(
    runs_whole: bool,
    timed: &direct::Ran,
    called: &direct::Ran,
    tests: Option<&Tests>,
) -> (BTreeSet<u32>, Duration) {
    let mut reached = if runs_whole {
        combine::reached(&called.output)
    } else {
        BTreeSet::new()
    };
    reached.extend(
        tests
            .iter()
            .flat_map(|tests| &tests.timed)
            .flat_map(|test| &test.reached),
    );
    let elapsed = match tests {
        Some(tests) if !runs_whole => tests.timed.iter().map(|test| test.elapsed).sum(),
        Some(_) | None => timed.elapsed,
    };
    (reached, elapsed)
}

/// Whether a binary runs whole, and which of its tests run one by one, from its unchanged runs.
/// Fails when it fails whole and no test of its own is to blame.
fn usable(
    name: &str,
    timed: &direct::Ran,
    called: &direct::Ran,
    tests: Option<Tests>,
) -> Result<(bool, Option<Tests>), String> {
    let runs_whole = timed.end == End::Passed && called.end == End::Passed;
    let failing = tests.as_ref().map_or(&[][..], |tests| &tests.failing[..]);
    if !runs_whole && failing.is_empty() {
        let unchanged = if timed.end == End::Passed {
            called
        } else {
            timed
        };
        return Err(format!(
            "`{name}` fails by itself with no mutant chosen ({:?})\n{}",
            unchanged.end,
            crate::check::failure_text(LANGUAGE, &unchanged.output)
        ));
    }
    let tests = if runs_whole {
        // Some of them fail alone but pass together, so the binary runs whole.
        tests.filter(|tests| tests.failing.is_empty())
    } else {
        tests
    };
    match &tests {
        None => {
            eprintln!("guardian: the tests of `{name}` can't be run one by one, so it runs whole");
        }
        Some(tests) if !runs_whole => {
            eprintln!(
                "guardian: `{name}` fails with no mutant chosen, so its mutants are judged \
                 without the tests that fail by themselves there (they may read the mutated \
                 source); a survivor still runs by itself with every test:"
            );
            for test in &tests.failing {
                eprintln!("    {test}");
            }
        }
        Some(_) => {}
    }
    Ok((runs_whole, tests))
}

/// Times each test in a process of its own, and sees what it calls. Names those that fail
/// alone. None when none passes alone, or those that do don't all pass in the order that
/// mutants will run them in.
fn tests_of(run: &Invocation, place: &Path) -> Option<Tests> {
    let command = |value: &str| {
        let mut command = run.command(place);
        command.env(combine::VARIABLE, value);
        command
    };
    let names = session::names(&mut command("0"))?;
    let count = u32::try_from(names.len()).ok()?;
    let mut tests = Vec::new();
    let mut failing = Vec::new();
    for index in 0..count {
        let test = session::Test {
            index,
            limit: BASELINE_TIMEOUT,
        };
        let Some((elapsed, output)) = session::alone(&mut command(combine::REACH), test) else {
            failing.push(names[usize::try_from(index).ok()?].clone());
            continue;
        };
        tests.push(Timed {
            index,
            elapsed,
            reached: combine::reached(&output),
        });
    }
    assert_eq!(tests.len() + failing.len(), names.len());
    if tests.is_empty() && !failing.is_empty() {
        return None; // Nothing here can judge a mutant.
    }
    tests.retain(|test| !test.reached.is_empty());
    tests.sort_by_key(|test| test.elapsed);
    let all: Vec<session::Test> = tests
        .iter()
        .map(|test| session::Test {
            index: test.index,
            limit: BASELINE_TIMEOUT,
        })
        .collect();
    let passes = all.is_empty() || session::run(&mut command("0"), &all) == End::Passed;
    passes.then_some(Tests {
        timed: tests,
        failing,
    })
}

/// Runs each mutant in the binaries that call its function, quickest first, up to the first
/// that notices. None for one that none noticed: it is checked again by itself.
fn run_direct(
    binaries: &[Binary],
    places: &[PathBuf],
    targets: &[Target],
    active: &[Active],
    recorder: &Recorder<'_>,
) -> (Vec<Option<Verdict>>, Unnoticed) {
    let first_numbers = first_numbers(active);
    let first_of = |entry: &Active| first_numbers[&(entry.file, entry.choice.function)];
    // For each function, the binaries whose tests call it, quickest first.
    let callers: BTreeMap<u32, Vec<&Binary>> = first_numbers
        .values()
        .map(|&first| {
            let mut callers: Vec<&Binary> = binaries
                .iter()
                .filter(|binary| binary.reached.contains(&first))
                .collect();
            callers.sort_by(|one, other| one.seconds(first).total_cmp(&other.seconds(first)));
            (first, callers)
        })
        .collect();
    let seconds = |entry: &Active| {
        let first = first_of(entry);
        let quickest = callers[&first].first();
        START_SECONDS + quickest.map_or(0.0, |binary| binary.seconds(first))
    };
    // The longest first, so that the last of them don't leave the other workers idle.
    let mut order: Vec<usize> = (0..active.len()).collect();
    order.sort_by(|&one, &other| seconds(&active[other]).total_cmp(&seconds(&active[one])));
    progress::phase("running each mutant", active.iter().map(seconds).sum());
    let mut verdicts = vec![None; active.len()];
    let found = in_turn(places, order.len(), |place, at| {
        let entry = &active[order[at]];
        let first = first_of(entry);
        let mut verdict = None;
        let mut is_unnoticed = true;
        let callers = &callers[&first];
        let tries = callers.iter().map(|binary| (binary, &binary.run));
        // What runs by itself after this gets the second seed there.
        let again = callers
            .iter()
            .filter_map(|binary| Some((binary, binary.again.as_ref()?)));
        let tries = tries.map(|(binary, run)| (binary, run, false));
        let again = again.map(|(binary, run)| (binary, run, true));
        for (binary, run, is_second) in tries.chain(again) {
            let outcome = match binary.try_mutant(run, entry.choice.number, first, place) {
                End::Passed => continue,
                End::Failed => Outcome::Caught,
                End::TimedOut => Outcome::TimedOut,
                End::NotRun(reason) => {
                    eprintln!(
                        "guardian: {}: {reason}; that mutant runs by itself",
                        binary.name
                    );
                    is_unnoticed = false;
                    break;
                }
            };
            let [seed, other] = binary.seeds;
            verdict = Some(Verdict {
                outcome,
                by: Some(binary.name.clone()),
                seed: Some(if is_second { other } else { seed }),
                by_chance: is_second && outcome == Outcome::Caught,
            });
            break;
        }
        if let Some(verdict) = &verdict {
            let target = &targets[entry.file];
            recorder.found(target, &target.mutants[entry.mutant], verdict);
        }
        progress::worked(seconds(entry));
        (verdict, is_unnoticed)
    });
    let mut unnoticed = BTreeMap::new();
    for (at, (verdict, is_unnoticed)) in order.into_iter().zip(found) {
        let entry = &active[at];
        if verdict.is_none() && is_unnoticed {
            let names = callers[&first_of(entry)]
                .iter()
                .map(|binary| binary.name.clone());
            unnoticed.insert((entry.file, entry.mutant), names.collect());
        }
        verdicts[at] = verdict;
    }
    (verdicts, unnoticed)
}

/// Takes out the mutants that nothing noticed in a file that a binary with tests set aside
/// holds: those tests may call their functions, so the combined build proves nothing about
/// them, and each is run by itself in full.
fn drop_set_aside(
    unnoticed: &mut Unnoticed,
    binaries: &[Binary],
    units: &units::Units,
    targets: &[Target],
) {
    let set_aside: Vec<&str> = binaries
        .iter()
        .filter(|binary| !binary.runs_whole)
        .map(|binary| binary.name.as_str())
        .collect();
    if set_aside.is_empty() {
        return;
    }
    unnoticed.retain(|&(file, _), _| {
        let mut holding = units.holding(&targets[file].path);
        !holding.any(|unit| set_aside.contains(&unit.name.as_str()))
    });
}

/// The number that a function's chooser gives for it: its first mutant's.
fn first_numbers(active: &[Active]) -> BTreeMap<(usize, usize), u32> {
    let mut first: BTreeMap<(usize, usize), u32> = BTreeMap::new();
    for entry in active {
        let number = first
            .entry((entry.file, entry.choice.function))
            .or_insert(entry.choice.number);
        *number = (*number).min(entry.choice.number);
    }
    first
}

/// Does `count` pieces of work, a worker in each place taking the next, and returns what each
/// gave, in order.
pub fn in_turn<T: Send>(
    places: &[PathBuf],
    count: usize,
    work: impl Fn(&Path, usize) -> T + Sync,
) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, T)> = std::thread::scope(|scope| {
        let handles: Vec<_> = places
            .iter()
            .map(|place| {
                let (next, work) = (&next, &work);
                scope.spawn(move || {
                    let mut done = Vec::new();
                    for _ in 0..count {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        done.push((index, work(place, index)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a mutation worker doesn't panic"))
            .collect()
    });
    done.sort_by_key(|&(index, _)| index);
    assert_eq!(done.len(), count);
    done.into_iter().map(|(_, value)| value).collect()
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
        let output = crate::process::output(Command::new("zig").arg("env").current_dir(copy));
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
            .map(|entry| entry.choice.clone())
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
