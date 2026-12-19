//! Most mutants from one build. Compiling takes most of mutation testing's time, so every
//! mutant that can be is compiled into one copy of the project (see `languages::combine`),
//! and the tests then run once per mutant, chosen by an environment variable. Its test binaries
//! are run directly, and for each mutant only those that call its function, quickest first, up
//! to the first that fails.
//!
//! What this says is checked before anything counts:
//!
//! - A mutant whose copy doesn't compile is counted as not compiling, and the rest are built
//!   again, up to `ROUNDS_MAX` times. An error elsewhere sends all of them to be run one by one.
//! - The tests must pass with no mutant chosen, or all of them are run one by one.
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

use super::direct::{self, End, Limits};
use super::session;
use super::{Chosen, Outcome, Recorder, Target, Verdict};
use crate::languages;
use crate::languages::combine::{self, Choice, Copyable, Expanded, Line};
use crate::languages::units::{self, Invocation, Log};
use crate::progress;
use crate::registry::Language;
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

/// By file and mutant: what became of each, or None for those to run by themselves.
pub type Results = Vec<Vec<Option<Verdict>>>;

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
    language: Language,
    build_root: &Path,
    targets: &[Target],
    chosen: &Chosen,
    workers: usize,
    recorder: &Recorder<'_>,
    results: &mut Results,
) -> Shown {
    let none = Shown::default();
    let copyables: Vec<Vec<Copyable>> = targets
        .iter()
        .zip(results.iter())
        .map(|(target, known)| {
            if known.iter().all(Option::is_some) {
                Vec::new()
            } else {
                combine::copyable(&target.text)
            }
        })
        .collect();
    let mut active = active(targets, &copyables, results, chosen);
    if active.len() < 2 {
        return none; // One mutant gains nothing from a build of its own.
    }
    let copy = match super::make_copies(language, build_root, &["combined"]) {
        Ok(mut copies) => copies.remove(0),
        Err(error) => {
            eprintln!("guardian: no combined build ({error}); mutants run one by one");
            return none;
        }
    };
    eprintln!("guardian: {} mutant(s) in one build", active.len());
    let build = Build {
        language,
        copy: &copy,
        targets,
        chosen,
    };
    let Some(output) = build.compile(&copyables, &mut active, results, recorder) else {
        return none;
    };
    if chosen.units.is_ok() {
        drop_debug_objects(language, &copy);
    }
    // Nothing compiles from here on, and a test binary mostly keeps one core busy.
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let runners = if chosen.units.is_ok() && workers == super::default_workers() {
        cores
    } else {
        workers
    };
    let places: Vec<PathBuf> = (0..runners.clamp(1, active.len()))
        .map(|worker| copy.with_extension(format!("worker{worker}")))
        .collect();
    progress::phase("copying the build for each worker", 0.0);
    for place in &places {
        super::clone_cache(&copy, place);
    }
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
            let (verdicts, unnoticed) = run_direct(&binaries, &places, targets, &active, recorder);
            let limits = binaries
                .iter()
                .map(|binary| (binary.name.clone(), binary.limits));
            let shown = Shown {
                limits: limits.collect(),
                unnoticed,
            };
            (verdicts, shown)
        }
        Err(reason) => {
            eprintln!("guardian: the test binaries can't be run directly: {reason}");
            if !build.passes_unchanged() {
                eprintln!(
                    "guardian: the combined build fails with no mutant chosen; mutants run one by one"
                );
                return none;
            }
            eprintln!("guardian: each mutant runs the whole test command");
            let verdicts = build.run_each(&places, &active, recorder);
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
fn drop_debug_objects(language: Language, copy: &Path) {
    let outputs = languages::copy_cache(language, copy).join("o");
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
            // It called the function only in a whole run.
            Some(_) | None => direct::run(&mut command, self.limits, self.stops_at_failure).end,
        }
    }
}

/// The combined build, in its copy of the project.
struct Build<'a> {
    language: Language,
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
                    crate::check::failure_text(&units::without_commands(&output))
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
        let is_copy = |(_, kind): &&(usize, Line)| matches!(kind, Line::Copy(_));
        let is_chooser = |(_, kind): &&(usize, Line)| matches!(kind, Line::Chooser(_));
        let blamed = kinds
            .iter()
            .find(is_copy)
            .or_else(|| kinds.iter().find(is_chooser));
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
            self.language,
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
            super::run_command(self.language, self.copy, &mut command, timeout, &errors);
        if outcome != Outcome::Survived {
            return Err(crate::check::failure_text(&output));
        }
        let mut runs = unit.runs.clone();
        for run in &mut runs {
            "./guardian-test".clone_into(&mut run.argv[0]);
        }
        Ok(runs)
    }

    /// Runs a binary with no mutant chosen, once for its time and once for what it calls.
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
        if timed.end != End::Passed || called.end != End::Passed || tests.is_none() {
            // Runs side by side can get in each other's way, such as by writing the same file.
            timed = ran(&again, "0");
            called = ran(&run, combine::REACH);
            tests = tests_of(&moved, place);
        }
        for unchanged in [&timed, &called] {
            if unchanged.end != End::Passed {
                return Err(format!(
                    "`{name}` fails by itself with no mutant chosen ({:?})\n{}",
                    unchanged.end,
                    crate::check::failure_text(&unchanged.output)
                ));
            }
        }
        if tests.is_none() {
            eprintln!("guardian: the tests of `{name}` can't be run one by one, so it runs whole");
        }
        let mut reached = combine::reached(&called.output);
        reached.extend(tests.iter().flatten().flat_map(|test| &test.reached));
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
            tests,
            elapsed: timed.elapsed,
            limits: Limits::from_baseline(&timed),
            reached,
            stops_at_failure: !direct::looks_failed(&timed.output),
        })
    }

    /// Runs the whole command with no mutant chosen, in a clone of the copy so that the passes
    /// it leaves in the cache don't hide a mutant later.
    fn passes_unchanged(&self) -> bool {
        let clone = self.copy.with_extension("unchanged");
        super::clone_cache(self.copy, &clone);
        let errors = clone.with_extension("stderr");
        let variable = (combine::VARIABLE, "0");
        let (outcome, _) = super::run_tests(
            self.language,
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
                self.language,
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

/// Times each test in a process of its own, and sees what it calls. None unless every test
/// passes alone, and all of them pass in the order that mutants will run them in.
fn tests_of(run: &Invocation, place: &Path) -> Option<Vec<Timed>> {
    let command = |value: &str| {
        let mut command = run.command(place);
        command.env(combine::VARIABLE, value);
        command
    };
    let count = session::count(&mut command("0"))?;
    let mut tests = Vec::new();
    for index in 0..count {
        let test = session::Test {
            index,
            limit: BASELINE_TIMEOUT,
        };
        let (elapsed, output) = session::alone(&mut command(combine::REACH), test)?;
        tests.push(Timed {
            index,
            elapsed,
            reached: combine::reached(&output),
        });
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
    passes.then_some(tests)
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
