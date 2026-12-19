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
//! - Test binaries are run directly, not through `zig build`, and only those that could notice
//!   the mutant, quickest first, up to the first that fails (`languages::units`, `direct`).
//! - A run counts as hung after a multiple of the baseline test time, not a fixed 10 minutes,
//!   and the whole process group is killed, so no test process lingers.
//! - Each result is kept as soon as it is known, for the next run (`saved`).
//!
//! A mutant that doesn't compile is reported as such and left out of the score: it says
//! nothing about the tests.

mod accepted;
mod combined;
mod direct;
mod first_pass;
mod probes;
mod saved;
mod session;

pub use saved::replace;

use crate::config;
use crate::finding::Finding;
use crate::git::{self, ChangedLines};
use crate::languages;
use crate::languages::units::{self, History, Log, Unit, Units};
use crate::progress;
use crate::project::Project;
use crate::registry::{Language, Registry};
use crate::report::{FileFindings, Show, append};
use direct::{End, Limits};
use probes::Needed;
use saved::{Depends, Saved};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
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
/// What the project's build has run with `CACHE`, kept inside it.
const HISTORY: &str = ".guardian/cache/guardian-history.txt";
/// Every mutant's result, as it came.
const RESULTS_LOG: &str = ".guardian/steps/mutate.log";
/// The unchanged project's test run, kept for when it fails.
const BASELINE_LOG: &str = ".guardian/steps/mutate-baseline.log";
/// A whole test command this many times slower than the baseline is taken to be a hang the
/// mutant caused, and counts as caught. A test binary by itself has `direct::Limits`.
const TIMEOUT_FACTOR: u32 = 20;
/// The shortest hang timeout: a mutant recompiles, which the baseline run may not have.
const TIMEOUT_MIN: Duration = Duration::from_secs(60);
/// How often a running test is checked for having finished.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Workers default to two-thirds of the cores, at most this many. Each test run compiles,
/// and the compiler uses threads of its own: on 12 cores, 8 workers ran 7.7 times faster
/// than 1, and 12 only a little faster again.
const WORKERS_DEFAULT_MAX: usize = 8;
/// How often removing a folder is tried.
const REMOVES_MAX: usize = 20;
/// More files than this in one project copy means the copy started in the wrong place.
const COPY_FILES_MAX: usize = 100_000;

/// One mutant: a token's replacement, where it is, and the function it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    pub line: usize,
    pub column: usize,
    /// Byte range of what it changes.
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub replacement: String,
    pub kind: Kind,
    /// The first and last line of the function it is in, if any.
    pub function: Option<(usize, usize)>,
    /// The name of the function it is in, or `file`.
    pub owner: String,
}

/// What sort of change a mutant makes, for the hint on a survivor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// `<`, `<=`, `>` or `>=` swapped.
    Comparison,
    /// `==` and `!=` swapped.
    Equality,
    /// `and` and `or` swapped.
    Logic,
    /// An arithmetic operator, `+=` and `-=`, or `@max` and `@min` swapped.
    Arithmetic,
    /// `0` and `1`, or `true` and `false`, swapped.
    Constant,
    /// A `!` taken out of a condition.
    Negation,
    /// An `if`'s whole condition replaced with `true` or `false`.
    Condition,
    /// A statement taken out.
    Statement,
    /// A function's body replaced with a plain value of its return type.
    DefaultReturn,
    /// What `orelse` or `catch` does replaced with `unreachable`.
    Unreachable,
    /// What an `errdefer` does taken out.
    Errdefer,
    /// A number compared with moved by one.
    Boundary,
    /// One more turn of a loop over a range.
    RangeEnd,
    /// A `switch` prong taken out, so that `else` handles its values.
    Prong,
}

impl Kind {
    /// What a survivor of this kind says is missing from the tests.
    pub fn hint(self) -> &'static str {
        match self {
            Kind::Comparison | Kind::Boundary => "no test uses the exact boundary value",
            Kind::Equality => "no test separates the two cases",
            Kind::Logic => "no test has one condition true and the other false",
            Kind::Arithmetic => {
                "no test uses values where the result differs (try non-zero, non-one)"
            }
            Kind::Constant => "no test checks this starting value",
            Kind::Negation | Kind::Condition => "no test has this condition both true and false",
            Kind::Statement => "no test sees this line's effect",
            Kind::DefaultReturn => "no test checks this function's result or effect",
            Kind::Unreachable => "no test reaches the null or error path",
            Kind::Errdefer => {
                "no test fails after allocating here, or the allocator doesn't check leaks"
            }
            Kind::RangeEnd => "no test checks how many times the loop runs",
            Kind::Prong => "no test reaches this prong with a value `else` handles differently",
        }
    }

    /// Whether the change can leave a name unused, which Zig rejects before it compiles.
    pub fn can_orphan(self) -> bool {
        matches!(
            self,
            Kind::Condition
                | Kind::Statement
                | Kind::DefaultReturn
                | Kind::Unreachable
                | Kind::Errdefer
                | Kind::Prong
        )
    }
}

/// A file to mutate: its path relative to the build root, its text, and its mutants.
#[derive(Debug)]
pub struct Target {
    pub path: String,
    pub text: String,
    pub mutants: Vec<Mutant>,
}

impl Target {
    fn copy(&self) -> Target {
        Target {
            path: self.path.clone(),
            text: self.text.clone(),
            mutants: self.mutants.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Caught,
    Survived,
    NoCompile,
    TimedOut,
    /// It survived, and no test calls its function while the tests run: Stryker's "no
    /// coverage". It says to write a test, not to sharpen one.
    NoCoverage,
}

/// What became of a mutant, which test binary decided it, when one did, and with which seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    outcome: Outcome,
    by: Option<String>,
    /// The seed the tests ran with when they decided it, if a binary ran directly.
    seed: Option<u32>,
    /// Caught with the second seed after the first missed it: the test's random inputs only
    /// sometimes reach the change.
    by_chance: bool,
}

impl Verdict {
    fn of(outcome: Outcome) -> Verdict {
        Verdict {
            outcome,
            by: None,
            seed: None,
            by_chance: false,
        }
    }
}

/// What mutation testing found in one file.
#[derive(Debug, Default)]
pub struct Tally {
    pub path: String,
    pub caught: usize,
    pub no_compile: usize,
    /// Mutants dropped before building, since the compiler's first pass rejects them.
    pub left_out: usize,
    pub survivors: Vec<Mutant>,
    /// The caught mutants, to find entries of the accepted list that are now caught.
    pub caught_mutants: Vec<Mutant>,
    /// Of those, the ones only timing out caught.
    pub timed_out: usize,
    /// Of those, the ones a second seed caught after the first missed, with that seed.
    pub by_chance: Vec<(Mutant, u32)>,
    /// Mutants in functions no test calls: not run, or run and not noticed.
    pub no_coverage: Vec<Mutant>,
    /// Mutants that can't go in the combined build (outside a function, or in one that runs
    /// only at compile time), so each costs a build of its own.
    pub alone_static: usize,
    /// Of those, the ones `[mutate] static = "skip"` left out.
    pub skipped_static: usize,
    /// The seeds that decided this file's results, to replay them with `--seed`.
    pub seeds: std::collections::BTreeSet<u32>,
}

impl Tally {
    /// Detected over valid, as Stryker defines its score: caught and timed out over those and
    /// the survivors and the mutants no test covers. What didn't compile, and what the project
    /// accepted, don't count. None with nothing valid.
    pub fn score(&self, accepted: usize) -> Option<f64> {
        let valid = self.caught + self.survivors.len() - accepted + self.no_coverage.len();
        (valid > 0).then(|| {
            let detected = u32::try_from(self.caught).map_or(f64::MAX, f64::from);
            let valid = u32::try_from(valid).map_or(f64::MAX, f64::from);
            100.0 * detected / valid
        })
    }
}

#[derive(Debug, Default)]
struct Options {
    changed: Option<String>,
    workers: Option<usize>,
    /// The tests' first seed, to replay a run; the second is derived from it.
    seed: Option<u32>,
    paths: Vec<String>,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let options = parse(arguments)?;
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    let build_root = project.build_root(&cwd);
    let _watch = progress::Watch::begin(&project.root)?;
    let _step = progress::Step::start("mutate");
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
                "usage: guardian mutate [--changed[=<ref>]] [--workers <n>] [--seed <n>] [<file>...]"
                    .to_owned(),
            );
        };
        paths = changed.keys().cloned().collect();
    }
    let language = languages::language_for(&build_root, languages::Step::Mutation)?;
    let targets = targets(&project, &build_root, language, &paths, changed.as_ref())?;
    let tallies = run(
        language,
        &build_root,
        &targets,
        options.workers.unwrap_or_else(default_workers),
        !options.paths.is_empty(),
        options.seed,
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
            "--seed" => {
                let seed = rest.next().and_then(|seed| parse_seed(seed));
                options.seed = Some(seed.ok_or("--seed needs a number, decimal or 0x hex")?);
            }
            flag if flag.starts_with('-') => {
                return Err(format!("mutate: unknown option `{flag}`"));
            }
            path => options.paths.push(path.to_owned()),
        }
    }
    Ok(options)
}

/// A seed as `--seed` and the reports write it: decimal, or hex after `0x`.
fn parse_seed(text: &str) -> Option<u32> {
    match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// The two seeds a run's tests get: the second far from the first, since a test can count up
/// from its seed.
fn seeds_from(seed: u32) -> [u32; 2] {
    [seed, seed ^ 0x5555_5555]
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
) -> Result<Vec<Target>, String> {
    let skipped = skipped_calls(build_root)?;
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
        mutants.retain(|mutant| {
            mutant.kind != Kind::Statement
                || !languages::callee(language, &mutant.original)
                    .is_some_and(|callee| skipped.iter().any(|name| is_call_to(&callee, name)))
        });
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
    Ok(targets)
}

/// Calls that only make things faster or say what happens: no test can see one taken out.
const SKIP_CALLS_DEFAULT: [&str; 8] = [
    "ensureTotalCapacity",
    "ensureTotalCapacityPrecise",
    "ensureUnusedCapacity",
    "log.debug",
    "log.info",
    "log.warn",
    "log.err",
    "debug.print",
];

/// The calls that aren't taken out: the defaults, unless `[mutate] skip_calls_defaults =
/// false`, and those in `[mutate] skip_calls`.
fn skipped_calls(build_root: &Path) -> Result<Vec<String>, String> {
    let wrong =
        |name: &str, what: &str| format!("{}: `[mutate] {name}` must be {what}", config::FILE);
    let defaults = match config::nearest(build_root, "mutate", "skip_calls_defaults")? {
        None => true,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| wrong("skip_calls_defaults", "true or false"))?,
    };
    let mut names: Vec<String> = if defaults {
        SKIP_CALLS_DEFAULT
            .iter()
            .map(|&name| name.to_owned())
            .collect()
    } else {
        Vec::new()
    };
    if let Some(value) = config::nearest(build_root, "mutate", "skip_calls")? {
        let listed: Option<Vec<String>> = value.as_array().and_then(|entries| {
            entries
                .iter()
                .map(|name| name.as_str().map(str::to_owned))
                .collect()
        });
        names.extend(listed.ok_or_else(|| wrong("skip_calls", "a list of names"))?);
    }
    Ok(names)
}

/// Whether a call to `callee`, such as `std.log.debug`, is one that `name` names: by its last
/// part when `name` has no dot, and by its last parts when it has, as `log.debug` does.
fn is_call_to(callee: &str, name: &str) -> bool {
    if name.contains('.') {
        callee == name || callee.ends_with(&format!(".{name}"))
    } else {
        callee.rsplit('.').next() == Some(name)
    }
}

/// The targets with no mutants left in the files that only tests use: a change there tests the
/// tests, not the product. Which files those are needs the build's module roots, which `zig
/// build` names in its compile commands; without them every file is kept.
fn without_tests(
    language: Language,
    build_root: &Path,
    targets: &[Target],
    chosen: &Chosen,
) -> Result<Vec<Target>, String> {
    let Ok(units) = &chosen.units else {
        return Ok(targets.iter().map(Target::copy).collect());
    };
    let project = Project::containing(build_root);
    let prefix = project
        .relative(build_root)
        .unwrap_or_else(|| ".".to_owned());
    let files: Vec<(String, String)> = project
        .sources(&[prefix])?
        .iter()
        .filter_map(|path| {
            let absolute = project.root.join(path);
            let relative = absolute.strip_prefix(build_root).ok()?;
            let relative = relative.to_string_lossy().replace('\\', "/");
            Some((relative, std::fs::read_to_string(&absolute).ok()?))
        })
        .collect();
    let roots = units.module_roots(build_root);
    let support = languages::test_support(language, &files, &roots);
    let mut left = Vec::new();
    let kept = targets
        .iter()
        .map(|target| {
            let mut kept = target.copy();
            if support.contains(&target.path) && !target.mutants.is_empty() {
                left.push(target.path.as_str());
                kept.mutants.clear();
            }
            kept
        })
        .collect();
    if !left.is_empty() {
        eprintln!(
            "guardian: only tests use {}, so {} not mutated",
            left.join(", "),
            if left.len() == 1 { "it is" } else { "they are" }
        );
    }
    Ok(kept)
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
    given: &[Target],
    workers: usize,
    keeps_tests: bool,
    seed: Option<u32>,
) -> Result<Vec<Tally>, String> {
    let mut tallies: Vec<Tally> = given
        .iter()
        .map(|target| Tally {
            path: target.path.clone(),
            ..Tally::default()
        })
        .collect();
    if given.iter().all(|target| target.mutants.is_empty()) {
        return Ok(tallies);
    }
    let files: Vec<String> = given
        .iter()
        .filter(|target| !target.mutants.is_empty())
        .map(|target| target.path.clone())
        .collect();
    let lock = lock(build_root)?
        .ok_or_else(|| format!("another mutation run is using {}", build_root.display()))?;
    if build_root.join(WORK_ROOT).is_dir() {
        stop_in_copies(build_root);
    }
    remove_copies(build_root);
    progress::copies_in(Some(build_root.join(WORK_ROOT)));
    let cache = build_root.join(CACHE);
    // Without its history, a pass in the cache would hide a test binary.
    if is_larger(&cache, CACHE_BYTES_MAX) || !build_root.join(HISTORY).is_file() {
        remove_directory(&cache);
    }
    progress::phase("running the unchanged tests", 0.0);
    let chosen = choose_command(language, build_root, &files, seed)?;
    let mut owned = if keeps_tests {
        given.iter().map(Target::copy).collect()
    } else {
        without_tests(language, build_root, given, &chosen)?
    };
    progress::phase("leaving out mutants that can't compile", 0.0);
    let left_out = first_pass::drop_failing(language, build_root, &mut owned);
    for (tally, count) in tallies.iter_mut().zip(left_out) {
        tally.left_out = count;
    }
    let skips_static = skips_static(build_root)?;
    for (target, tally) in owned.iter_mut().zip(tallies.iter_mut()) {
        let copyables = crate::languages::combine::copyable(&target.text);
        let is_static = |mutant: &Mutant| {
            crate::languages::combine::function_of(&copyables, mutant.start, mutant.end).is_none()
        };
        tally.alone_static = target.mutants.iter().filter(|&m| is_static(m)).count();
        if skips_static {
            target.mutants.retain(|mutant| !is_static(mutant));
            tally.skipped_static = tally.alone_static;
        }
    }
    let targets = owned.as_slice();
    // Counted once the files that only tests use, and what can't compile, are left out.
    progress::mutation(targets.iter().map(|target| target.mutants.len()).sum());
    let depends = match &chosen.units {
        Ok(units) => {
            if let Some(other) = units.others.first() {
                eprintln!(
                    "guardian: the test command also runs `{other}`, so survivors are checked \
                     with the whole command"
                );
            }
            Depends::On(units.clone())
        }
        Err(reason) => {
            eprintln!("guardian: each mutant runs the whole test command: {reason}");
            Depends::Everything(hash_everything(language, build_root))
        }
    };
    let saved = Saved::open(build_root, &saved::identity(&chosen.command), depends);
    let recorder = Recorder::new(build_root, &saved);
    let mut results: combined::Results = targets
        .iter()
        .map(|target| {
            let known = |mutant| saved.get(&target.path, mutant);
            target.mutants.iter().map(known).collect()
        })
        .collect();
    for (target, verdicts) in targets.iter().zip(&results) {
        for (mutant, verdict) in target.mutants.iter().zip(verdicts) {
            if let Some(verdict) = verdict {
                recorder.reused(target, mutant, verdict);
            }
        }
    }
    let ran = combined::run(
        language,
        build_root,
        targets,
        &chosen,
        workers,
        &recorder,
        &mut results,
    );
    let jobs: Vec<(usize, usize)> = results
        .iter()
        .enumerate()
        .flat_map(|(file, verdicts)| {
            verdicts
                .iter()
                .enumerate()
                .filter(|(_, verdict)| verdict.is_none())
                .map(move |(mutant, _)| (file, mutant))
        })
        .collect();
    if !jobs.is_empty() {
        let alone = Alone {
            language,
            build_root,
            chosen: &chosen,
            limits: ran.limits,
            unnoticed: ran.unnoticed,
        };
        for (index, verdict) in alone.run(targets, &jobs, workers, &recorder)? {
            let (file, mutant) = jobs[index];
            results[file][mutant] = Some(verdict);
        }
    }
    for (file, verdicts) in results.iter().enumerate() {
        let tally = &mut tallies[file];
        for (mutant, verdict) in verdicts.iter().enumerate() {
            let mutant = targets[file].mutants[mutant].clone();
            let verdict = verdict.as_ref().expect("every mutant ran");
            tally.seeds.extend(verdict.seed);
            match verdict.outcome {
                Outcome::Caught | Outcome::TimedOut => {
                    tally.caught += 1;
                    if verdict.outcome == Outcome::TimedOut {
                        tally.timed_out += 1;
                    }
                    if let (true, Some(second)) = (verdict.by_chance, verdict.seed) {
                        tally.by_chance.push((mutant.clone(), second));
                    }
                    tally.caught_mutants.push(mutant);
                }
                Outcome::NoCompile => tally.no_compile += 1,
                Outcome::Survived => tally.survivors.push(mutant),
                Outcome::NoCoverage => tally.no_coverage.push(mutant),
            }
        }
    }
    remove_copies(build_root);
    progress::copies_in(None);
    drop(lock);
    Ok(tallies)
}

/// A hash of every file that could change a result when the tests can only be run whole: the
/// project's, and those of the dependencies beside it.
fn hash_everything(language: Language, build_root: &Path) -> String {
    let mut hash = units::hash_folder(build_root);
    for path in languages::outside_dependencies(language, build_root) {
        hash.push_str(&units::hash_folder(&build_root.join(path)));
    }
    hash
}

/// Where results go as they come: the kept ones, the log, and the progress.
struct Recorder<'a> {
    saved: &'a Saved,
    log: Option<Mutex<std::fs::File>>,
}

impl Recorder<'_> {
    fn new<'a>(build_root: &Path, saved: &'a Saved) -> Recorder<'a> {
        let path = build_root.join(RESULTS_LOG);
        let parent = path.parent().expect("the log is in a folder");
        let log = std::fs::create_dir_all(parent).and_then(|()| std::fs::File::create(&path));
        if let Err(error) = &log {
            eprintln!("guardian: {}: {error}", path.display());
        }
        Recorder {
            saved,
            log: log.ok().map(Mutex::new),
        }
    }

    /// A final result, just found.
    fn found(&self, target: &Target, mutant: &Mutant, verdict: &Verdict) {
        self.saved.put(&target.path, mutant, verdict);
        self.note(target, mutant, verdict, false);
    }

    /// One kept from an earlier run.
    fn reused(&self, target: &Target, mutant: &Mutant, verdict: &Verdict) {
        self.note(target, mutant, verdict, true);
    }

    fn note(&self, target: &Target, mutant: &Mutant, verdict: &Verdict, is_reused: bool) {
        let shown = format!("{}:{}: {}", target.path, mutant.line, describe(mutant));
        if let Some(log) = &self.log {
            let by = verdict.by.as_deref().unwrap_or("-");
            let kept = if is_reused { " (kept)" } else { "" };
            let seed = verdict
                .seed
                .map_or_else(String::new, |seed| format!(" seed {seed:#x}"));
            let chance = if verdict.by_chance { " by chance" } else { "" };
            let line = format!(
                "{}:{}:{}: {}: {}{chance} by {by}{seed}{kept}\n",
                target.path,
                mutant.line,
                mutant.column,
                describe(mutant),
                label(verdict.outcome)
            );
            let mut log = log.lock().expect("no writer panics");
            if let Err(error) = log.write_all(line.as_bytes()) {
                eprintln!("guardian: {RESULTS_LOG}: {error}");
            }
        }
        let kind = match verdict.outcome {
            Outcome::Caught => progress::Kind::Caught,
            Outcome::Survived | Outcome::NoCoverage => progress::Kind::Survived,
            Outcome::NoCompile => progress::Kind::NoCompile,
            Outcome::TimedOut => progress::Kind::TimedOut,
        };
        progress::result(kind, &shown, is_reused);
    }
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
    crate::process::stop_leftovers(&Project::containing(build_root).root);
    if !build_root.join(WORK_ROOT).is_dir() {
        return;
    }
    // Without the lock, a run may be using them; the next call tries again.
    if let Ok(Some(_lock)) = lock(build_root) {
        stop_in_copies(build_root);
        remove_copies(build_root);
    }
}

/// Stops what still builds or tests in copies that no run holds. Their cache is inside
/// `WORK_ROOT`, where only guardian puts one, so whoever has it in the environment is guardian's.
fn stop_in_copies(build_root: &Path) {
    let cache = build_root.join(WORK_ROOT).join("");
    for (name, place) in languages::cache_environment(Language::Zig, &cache) {
        let killed = crate::process::kill_marked(&format!(" {name}={}", place.display()));
        if killed > 0 {
            eprintln!("guardian: stopped {killed} process(es) that a killed run left behind");
        }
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

/// Mutants that run by themselves, in the plain code.
struct Alone<'a> {
    language: Language,
    build_root: &'a Path,
    chosen: &'a Chosen,
    /// How long each test binary may take, for those whose unchanged run was timed.
    limits: BTreeMap<String, Limits>,
    unnoticed: combined::Unnoticed,
}

impl Alone<'_> {
    /// Runs each job by itself, each worker in its own copy: writes the mutant, runs the tests
    /// and puts the file back. Returns each job's place in `jobs` with its verdict.
    fn run(
        &self,
        targets: &[Target],
        jobs: &[(usize, usize)],
        workers: usize,
        recorder: &Recorder<'_>,
    ) -> Result<Vec<(usize, Verdict)>, String> {
        let workers = workers.clamp(1, jobs.len());
        eprintln!(
            "guardian: {} mutant(s) one by one, {workers} worker(s)",
            jobs.len()
        );
        let names: Vec<String> = (0..workers).map(|worker| worker.to_string()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let copies = make_copies(self.language, self.build_root, &names)?;
        progress::phase("finding which test binaries use what is left", 0.0);
        let needed = match &self.chosen.units {
            Ok(units) if units.others.is_empty() => {
                probes::needed(self, units, &copies, targets, jobs)
            }
            Ok(_) | Err(_) => vec![Needed::All; jobs.len()],
        };
        let proven = needed.iter().filter(|&needed| *needed == Needed::Proven);
        let proven = proven.count();
        if proven > 0 {
            eprintln!(
                "guardian: {proven} of them survived the combined build and nothing runs them \
                 while compiling, so they aren't compiled again (`[mutate] recheck`)"
            );
        }
        let work = u32::try_from(jobs.len() - proven).map_or(0.0, f64::from);
        progress::later(0.0);
        progress::phase("running the rest one by one", work);
        let next = AtomicUsize::new(0);
        let verdicts = std::thread::scope(|scope| {
            let handles: Vec<_> = copies
                .iter()
                .map(|copy| {
                    scope.spawn(|| {
                        let mut finished: Vec<(usize, Verdict)> = Vec::new();
                        for _ in 0..jobs.len() {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(&(file, mutant)) = jobs.get(index) else {
                                break;
                            };
                            if !finished.is_empty()
                                && finished.len().is_multiple_of(MUTANTS_PER_CACHE)
                            {
                                let cache = languages::copy_cache(self.language, copy);
                                remove_directory(&cache);
                                clone_cache(&self.build_root.join(CACHE), &cache);
                            }
                            let target = &targets[file];
                            let mutant = &target.mutants[mutant];
                            let callers = self.unnoticed.get(&jobs[index]);
                            let verdict =
                                self.run_mutant(copy, target, mutant, &needed[index], callers);
                            recorder.found(target, mutant, &verdict);
                            if needed[index] != Needed::Proven {
                                progress::worked(1.0);
                            }
                            finished.push((index, verdict));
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
        assert_eq!(verdicts.len(), jobs.len());
        Ok(verdicts)
    }

    /// Writes one mutant into the worker's copy, runs the tests there, and puts the file back.
    fn run_mutant(
        &self,
        copy: &Path,
        target: &Target,
        mutant: &Mutant,
        needed: &Needed,
        callers: Option<&std::collections::BTreeSet<String>>,
    ) -> Verdict {
        // The combined build ran it, and no test binary called its function.
        let is_uncalled = callers.is_some_and(std::collections::BTreeSet::is_empty);
        let survived = if is_uncalled {
            Outcome::NoCoverage
        } else {
            Outcome::Survived
        };
        if *needed == Needed::Proven {
            return Verdict::of(survived);
        }
        let path = copy.join(&target.path);
        let mutated = format!(
            "{}{}{}",
            &target.text[..mutant.start],
            mutant.replacement,
            &target.text[mutant.end..]
        );
        if std::fs::write(&path, mutated).is_err() {
            return Verdict::of(Outcome::NoCompile);
        }
        let verdict = match &self.chosen.units {
            Ok(units) if units.others.is_empty() => {
                self.run_units(copy, units, &target.path, needed)
            }
            Ok(_) | Err(_) => None,
        };
        let mut verdict = verdict.unwrap_or_else(|| {
            let errors = copy.with_extension("stderr");
            let (command, timeout) = (&self.chosen.command, self.chosen.timeout);
            let (outcome, _) = run_tests(self.language, copy, command, timeout, None, &errors);
            Verdict::of(outcome)
        });
        if verdict.outcome == Outcome::Survived {
            verdict.outcome = survived;
        }
        if let Err(error) = std::fs::write(&path, &target.text) {
            eprintln!("guardian: couldn't restore {}: {error}", path.display());
        }
        verdict
    }

    /// Compiles and runs what holds the changed file, or of those only the `needed` ones, lowest
    /// layer first, up to the first that notices. None when one can't be run this way.
    fn run_units(
        &self,
        copy: &Path,
        units: &Units,
        path: &str,
        needed: &Needed,
    ) -> Option<Verdict> {
        let mut holding: Vec<&Unit> = units
            .holding(path)
            .filter(|unit| match needed {
                Needed::All => true,
                Needed::Only(names) => names.contains(&unit.name),
                Needed::Proven => false,
            })
            .collect();
        holding.sort_by_key(|unit| unit.size());
        for unit in holding {
            let binary = copy.with_extension("test");
            let compile = in_copy(
                self.language,
                self.build_root,
                copy,
                &unit.compile_to(&binary),
            );
            let errors = copy.with_extension("stderr");
            let timeout = self.chosen.timeout;
            let mut command = compile.command(copy);
            let (outcome, _) = run_command(self.language, copy, &mut command, timeout, &errors);
            match outcome {
                Outcome::Survived | Outcome::NoCoverage => {}
                Outcome::NoCompile | Outcome::TimedOut => return Some(Verdict::of(outcome)),
                Outcome::Caught => return None, // It failed, but not at the project's code.
            }
            let limits = self.limits.get(&unit.name).copied();
            let limits = limits.unwrap_or_else(|| Limits::same(timeout));
            for run in &unit.runs {
                let mut run = in_copy(self.language, self.build_root, copy, run);
                run.argv[0] = binary.to_string_lossy().into_owned();
                let run = run.direct(self.chosen.seeds[1]);
                let noticed = match direct::run(&mut run.command(copy), limits, true).end {
                    End::Passed => continue,
                    End::Failed => Outcome::Caught,
                    End::TimedOut => Outcome::TimedOut,
                    End::NotRun(_) => return None,
                };
                // One that the combined build missed is caught here for running while compiling,
                // not by the chance of a seed: that build tried both.
                return Some(Verdict {
                    outcome: noticed,
                    by: Some(unit.name.clone()),
                    seed: Some(self.chosen.seeds[1]),
                    by_chance: false,
                });
            }
        }
        Some(Verdict::of(Outcome::Survived))
    }
}

/// A command of the build in `build_root`, with its cache in `CACHE`, as the copy's own build
/// would run it.
fn in_copy(
    language: Language,
    build_root: &Path,
    copy: &Path,
    command: &units::Invocation,
) -> units::Invocation {
    let cache = languages::copy_cache(language, copy);
    let shown = cache.strip_prefix(copy).unwrap_or(&cache);
    command
        .moved(&build_root.join(CACHE), &cache)
        .moved(Path::new(CACHE), shown)
        .moved(build_root, Path::new("\0")) // So that a copy's own path isn't moved again.
        .moved(
            Path::new("\0/.guardian/mutate"),
            &build_root.join(WORK_ROOT),
        )
        .moved(Path::new("\0"), copy)
}

/// The change, as `a` -> `b`, or what was taken out.
fn describe(mutant: &Mutant) -> String {
    match mutant.kind {
        Kind::DefaultReturn => {
            // What is left once the parameters are discarded.
            let value: Vec<&str> = mutant
                .replacement
                .split_terminator(';')
                .map(str::trim)
                .filter(|statement| !statement.is_empty() && !statement.starts_with("_ ="))
                .collect();
            let value = match value.as_slice() {
                [] => "{}".to_owned(),
                statements => format!("{};", statements.join("; ")),
            };
            format!("body of `{}` -> `{value}`", mutant.owner)
        }
        Kind::Unreachable | Kind::Errdefer | Kind::RangeEnd => {
            let original = mutant.original.lines().next().unwrap_or_default().trim();
            let more = if mutant.original.contains('\n') {
                " ..."
            } else {
                ""
            };
            format!("`{original}{more}` -> `{}`", mutant.replacement)
        }
        Kind::Comparison
        | Kind::Equality
        | Kind::Logic
        | Kind::Arithmetic
        | Kind::Constant
        | Kind::Negation
        | Kind::Condition
        | Kind::Statement
        | Kind::Boundary
        | Kind::Prong => {
            if mutant.replacement.is_empty() {
                format!("`{}` taken out", mutant.original)
            } else {
                format!("`{}` -> `{}`", mutant.original, mutant.replacement)
            }
        }
    }
}

/// A test command that passes on the unchanged project.
struct Chosen {
    command: Vec<String>,
    /// How long one run of it may take.
    timeout: Duration,
    /// Its test binaries, or why they can't be run without it.
    units: Result<Units, String>,
    /// For the tests' random numbers: new each run, as `zig build` has them, and the same for
    /// every mutant. One that the first doesn't catch is tried with the second, since a test of
    /// random inputs can miss it by bad luck.
    seeds: [u32; 2],
    /// Whether one that `probes::Needed::Proven` describes counts as a survivor as it is.
    skips_proven: bool,
}

fn label(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Caught => "caught",
        Outcome::Survived => "SURVIVED",
        Outcome::NoCompile => "did not compile",
        Outcome::TimedOut => "caught (timed out)",
        Outcome::NoCoverage => "SURVIVED (no test calls its function)",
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
    seed: Option<u32>,
) -> Result<Chosen, String> {
    let skips_proven = skips_proven(build_root)?;
    let mut last_error = String::new();
    let log = build_root.join(BASELINE_LOG);
    let commands = match configured_command(build_root)? {
        Some(command) => vec![command],
        None => languages::test_commands(language, build_root, files),
    };
    for command in commands {
        let started = Instant::now();
        let shown = units::verbose(&command);
        let mut history = read_history(build_root);
        let mut process = Command::new(&shown[0]);
        process
            .args(&shown[1..])
            .envs(languages::cache_environment(
                language,
                &build_root.join(CACHE),
            ))
            .current_dir(build_root);
        let ended = crate::process::run_logged(&mut process, &log, crate::process::idle_limit());
        let elapsed = started.elapsed();
        let written = std::fs::read_to_string(&log).unwrap_or_default();
        let ran = Log::read(&written);
        history.add(&ran);
        write_history(build_root, &history);
        let output = units::without_commands(&written);
        match ended {
            crate::process::Ended::Exited(status) if status.success() => {
                let units = units::units(build_root, &command, &ran, &history);
                let since = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
                let seed = seed.unwrap_or_else(|| since.subsec_nanos());
                return Ok(Chosen {
                    command,
                    timeout: (elapsed * TIMEOUT_FACTOR).max(TIMEOUT_MIN),
                    units,
                    seeds: seeds_from(seed),
                    skips_proven,
                });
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

/// What builds with the cache have run. It is taken away until the next build has ended, so
/// that one that is killed leaves none, and the cache is made anew.
fn read_history(build_root: &Path) -> History {
    let path = build_root.join(HISTORY);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if let Err(error) = std::fs::remove_file(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("guardian: {}: {error}", path.display());
    }
    History::parse(&text)
}

fn write_history(build_root: &Path, history: &History) {
    if let Err(error) = replace(&build_root.join(HISTORY), &history.text()) {
        eprintln!("guardian: {HISTORY}: {error}");
    }
}

/// The test command for mutation testing that the nearest `guardian.toml` names, as
/// `[mutate] test = ["zig", "build", "unit"]`. A project whose usual test step also lints or
/// checks formatting names one that only runs the tests: those checks would see mutants.
pub fn configured_command(build_root: &Path) -> Result<Option<Vec<String>>, String> {
    config::test_command(build_root, "mutate")
}

/// Which mutants that survived the combined build are run again in plain code, from
/// `[mutate] recheck`: only the `"unproven"` ones, as when it isn't set, or `"all"` of them.
/// Whether `[mutate] static = "skip"` leaves out the mutants that can't go in the combined
/// build: Stryker's `ignoreStatic`. Each costs a build of its own.
fn skips_static(build_root: &Path) -> Result<bool, String> {
    match config::nearest(build_root, "mutate", "static")? {
        None => Ok(false),
        Some(value) => match value.as_str() {
            Some("skip") => Ok(true),
            Some("run") => Ok(false),
            Some(_) | None => Err(format!(
                "{}: `[mutate] static` must be \"run\" or \"skip\"",
                config::FILE
            )),
        },
    }
}

fn skips_proven(build_root: &Path) -> Result<bool, String> {
    match config::nearest(build_root, "mutate", "recheck")? {
        None => Ok(true),
        Some(value) => match value.as_str() {
            Some("all") => Ok(false),
            Some("unproven") => Ok(true),
            Some(_) | None => Err(format!(
                "{}: `[mutate] recheck` must be \"all\" or \"unproven\"",
                config::FILE
            )),
        },
    }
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
    let mut process = Command::new(&command[0]);
    process.args(&command[1..]).envs(variable).current_dir(copy);
    run_command(language, copy, &mut process, timeout, errors)
}

fn run_command(
    language: Language,
    copy: &Path,
    process: &mut Command,
    timeout: Duration,
    errors: &Path,
) -> (Outcome, String) {
    let Ok(stderr_file) = std::fs::File::create(errors) else {
        return (Outcome::NoCompile, String::new());
    };
    process
        .envs(languages::copy_environment(language, copy))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_file);
    let Ok(mut child) = crate::process::spawn(process) else {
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
        match crate::process::poll(child) {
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
    let cloned = crate::process::output(command.arg(source).arg(target));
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

/// Removes a folder, again if something was still writing to it.
pub fn remove_directory(directory: &Path) {
    let mut failed = None;
    for _ in 0..REMOVES_MAX {
        match std::fs::remove_dir_all(directory) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => failed = Some(error),
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    if let Some(error) = failed {
        eprintln!("guardian: couldn't remove {}: {error}", directory.display());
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
        let compiled = tally.caught + tally.survivors.len() + tally.no_coverage.len();
        append(
            &mut summary,
            format_args!("mutate {path}: {} of {compiled} caught", tally.caught),
        );
        if let Some(score) = tally.score(kept.len()) {
            append(&mut summary, format_args!(", score {score:.0}%"));
        }
        if tally.timed_out > 0 {
            append(
                &mut summary,
                format_args!("; {} timed out", tally.timed_out),
            );
        }
        if !tally.by_chance.is_empty() {
            append(
                &mut summary,
                format_args!("; {} caught by chance", tally.by_chance.len()),
            );
        }
        if !tally.no_coverage.is_empty() {
            append(
                &mut summary,
                format_args!("; {} in functions no test calls", tally.no_coverage.len()),
            );
        }
        if !kept.is_empty() {
            append(&mut summary, format_args!("; {} accepted", kept.len()));
        }
        if tally.no_compile > 0 {
            append(
                &mut summary,
                format_args!("; {} did not compile", tally.no_compile),
            );
        }
        if tally.left_out > 0 {
            append(
                &mut summary,
                format_args!("; {} left out: wouldn't compile", tally.left_out),
            );
        }
        if tally.skipped_static > 0 {
            append(
                &mut summary,
                format_args!(
                    "; {} left out: outside the combined build (`[mutate] static`)",
                    tally.skipped_static
                ),
            );
        } else if tally.alone_static > 0 {
            append(
                &mut summary,
                format_args!(
                    "; {} outside the combined build, each built alone \
                     (`[mutate] static = \"skip\"` leaves them out)",
                    tally.alone_static
                ),
            );
        }
        if !tally.seeds.is_empty() {
            let seeds: Vec<String> = tally
                .seeds
                .iter()
                .map(|seed| format!("{seed:#x}"))
                .collect();
            append(&mut summary, format_args!("; seeds {}", seeds.join(", ")));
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
                    "{} survived: {}. If no test can notice it, add `{}` to {} with the reason",
                    describe(mutant),
                    mutant.kind.hint(),
                    key(mutant),
                    accepted::FILE
                );
                Finding::at("S15", mutant.line, mutant.column, message)
            })
            .chain(tally.by_chance.iter().map(|(mutant, seed)| {
                let message = format!(
                    "{} was caught only by the second seed ({seed:#x}): the test's random \
                     inputs rarely reach this line, so another run may miss it. Test the \
                     case directly; `guardian mutate --seed {:#x}` replays it",
                    describe(mutant),
                    seed ^ 0x5555_5555
                );
                Finding::at("S15", mutant.line, mutant.column, message)
            }))
            .chain(uncovered(&tally.no_coverage))
            .collect();
        files.push(FileFindings {
            unfollowed: Vec::new(),
            path,
            findings,
            notes: Vec::new(),
        });
    }
    Ok((summary, files))
}

/// One S15 finding per function that no test calls, however many of its mutants survived:
/// Stryker's "no coverage", which needs a test, not a sharper one.
fn uncovered(mutants: &[Mutant]) -> impl Iterator<Item = Finding> + '_ {
    let mut by_function: BTreeMap<(usize, &str), Vec<&Mutant>> = BTreeMap::new();
    for mutant in mutants {
        let first = mutant.function.map_or(mutant.line, |(first, _)| first);
        by_function
            .entry((first, mutant.owner.as_str()))
            .or_default()
            .push(mutant);
    }
    by_function.into_iter().map(|((line, owner), found)| {
        let message = format!(
            "no test calls `{owner}`, so none of its {} mutant(s) can be caught; test it",
            found.len()
        );
        let mut finding = Finding::at("S15", line, 1, message);
        if let Some((_, last)) = found[0].function {
            finding.line_last = last;
        }
        finding
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name with a dot matches the end of the call's path; one without, its last part.
    #[test]
    fn calls_are_matched_by_their_last_parts() {
        assert!(is_call_to(
            "list.ensureTotalCapacity",
            "ensureTotalCapacity"
        ));
        assert!(is_call_to("std.log.debug", "log.debug"));
        assert!(is_call_to("log.debug", "log.debug"));
        assert!(!is_call_to("catalog.debug", "log.debug"));
        assert!(!is_call_to("std.log.debugger", "log.debug"));
        assert!(!is_call_to("self.debug", "log.debug"));
    }

    /// Seeds read as the reports write them, and the second is far from the first.
    #[test]
    fn seeds_parse_in_hex_and_decimal() {
        assert_eq!(parse_seed("0x1234"), Some(0x1234));
        assert_eq!(parse_seed("4660"), Some(0x1234));
        assert_eq!(parse_seed("0xnope"), None);
        let [first, second] = seeds_from(0x1234);
        assert_eq!(first, 0x1234);
        assert_eq!(second ^ 0x5555_5555, first);
    }

    /// Survivors in a function no test calls make one finding for the function.
    #[test]
    fn uncalled_functions_are_reported_once() {
        let mutant = |line| Mutant {
            line,
            column: 5,
            start: line,
            end: line + 1,
            original: "+".to_owned(),
            replacement: "-".to_owned(),
            kind: Kind::Arithmetic,
            function: Some((3, 9)),
            owner: "halve".to_owned(),
        };
        let found: Vec<Finding> = uncovered(&[mutant(4), mutant(6), mutant(7)]).collect();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].line_last), (3, 9));
        assert!(found[0].message.contains("its 3 mutant(s)"), "{found:?}");
    }

    /// The score is detected over valid: what didn't compile and what is accepted don't count.
    #[test]
    fn the_score_counts_only_valid_mutants() {
        let mut tally = Tally {
            caught: 3,
            no_compile: 5,
            ..Tally::default()
        };
        assert_eq!(tally.score(0), Some(100.0));
        tally.survivors = vec![Mutant {
            line: 1,
            column: 1,
            start: 0,
            end: 1,
            original: "<".to_owned(),
            replacement: "<=".to_owned(),
            kind: Kind::Comparison,
            function: None,
            owner: "file".to_owned(),
        }];
        assert_eq!(tally.score(0), Some(75.0));
        assert_eq!(tally.score(1), Some(100.0));
        assert_eq!(Tally::default().score(0), None);
    }

    /// The defaults apply unless turned off, and the project's names are added.
    #[test]
    fn skipped_calls_come_from_the_defaults_and_the_project() {
        let dir = crate::testing::TempDir::new("skip-calls");
        assert_eq!(skipped_calls(dir.path()).map(|names| names.len()), Ok(8));
        dir.write(config::FILE, "[mutate]\nskip_calls = [\"prefetch\"]\n");
        let names = skipped_calls(dir.path()).expect("the list reads");
        assert_eq!(
            (names.len(), names.last().map(String::as_str)),
            (9, Some("prefetch"))
        );
        dir.write(
            config::FILE,
            "[mutate]\nskip_calls = [\"prefetch\"]\nskip_calls_defaults = false\n",
        );
        assert_eq!(skipped_calls(dir.path()), Ok(vec!["prefetch".to_owned()]));
        dir.write(config::FILE, "[mutate]\nskip_calls = \"prefetch\"\n");
        assert!(skipped_calls(dir.path()).is_err());
    }

    fn mutant(line: usize, function: Option<(usize, usize)>) -> Mutant {
        Mutant {
            line,
            column: 1,
            start: 0,
            end: 1,
            original: "<".to_owned(),
            replacement: "<=".to_owned(),
            kind: crate::mutate::Kind::Comparison,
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
        // A process that another test is starting can hold the lock's file for a moment, and
        // then the next call tries again.
        for _ in 0..REMOVES_MAX {
            remove_leftovers(dir.path());
            if !copies.exists() {
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        assert!(!copies.exists());
    }

    /// Survivors the combined build proves aren't run again, unless the project asks for all.
    #[test]
    fn recheck_defaults_to_the_unproven() {
        let dir = crate::testing::TempDir::new("recheck");
        assert_eq!(skips_proven(dir.path()), Ok(true));
        dir.write(config::FILE, "[mutate]\nrecheck = \"all\"\n");
        assert_eq!(skips_proven(dir.path()), Ok(false));
        dir.write(config::FILE, "[mutate]\nrecheck = \"unproven\"\n");
        assert_eq!(skips_proven(dir.path()), Ok(true));
        dir.write(config::FILE, "[mutate]\nrecheck = \"some\"\n");
        assert!(skips_proven(dir.path()).is_err());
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
