//! Test helpers: a scratch directory removed when the test ends, and property tests.
//!
//! Property tests follow matklad's arbtest and "finite PRNG": a test draws every choice from a
//! `Gen`, which either reads a fixed buffer of random bytes or counts through every choice like
//! an odometer. A test that runs out of bytes stops, and that isn't a failure.
//!
//! - `check` searches: buffers from 32 bytes, three seeds a size, each size 5/4 of the last.
//!   A failure is then minimised by trying new seeds at smaller sizes, and reported as one
//!   seed, `GUARDIAN_SEED=0x…`, whose low 32 bits are the buffer's size and high 32 the
//!   generator's state. That one number replays the run, size included.
//! - `exhaustive` tries every sequence of choices up to a depth, in order, so the first
//!   failure it finds is the smallest. For small input spaces it proves the property for all
//!   of them.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Tests run in parallel, so each directory gets its own number.
// R6 exception: tests run in parallel threads, and each needs a directory of its own.
static NEXT: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let process = std::process::id();
        let path = std::env::temp_dir().join(format!("guardian-test-{process}-{number}-{name}"));
        remove(&path); // A leftover from an aborted run, if any.
        std::fs::create_dir_all(&path).expect("the temporary directory is writable");
        TempDir {
            path: path.canonicalize().expect("the new directory exists"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.path.join(relative);
        let parent = path.parent().expect("a file in the directory has a parent");
        std::fs::create_dir_all(parent).expect("the temporary directory is writable");
        std::fs::write(path, contents).expect("the temporary directory is writable");
    }

    /// Runs git in the directory, failing the test if git fails.
    pub fn git(&self, arguments: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.path)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(arguments)
            .output()
            .expect("tests need git on the PATH");
        assert!(status.status.success(), "git {arguments:?}: {status:?}");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        remove(&self.path);
    }
}

/// Removes a test directory. A failure leaves files in the OS's temporary directory, which
/// it cleans up itself, so it only matters to the next run of the same test, which retries.
fn remove(path: &Path) {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("{}: {error}", path.display());
        }
        Ok(()) | Err(_) => {}
    }
}

/// How many inputs `check` tries: a few by default, so `cargo test` stays fast;
/// `GUARDIAN_FUZZ_RUNS` raises it. The deep fuzzing is `cargo fuzz` (see fuzz/).
pub fn fuzz_runs() -> u64 {
    std::env::var("GUARDIAN_FUZZ_RUNS")
        .ok()
        .and_then(|runs| runs.parse().ok())
        .unwrap_or(200)
}

/// A seed from `GUARDIAN_SEED`, decimal or `0x` hex, to replay one failure.
fn replay_seed() -> Option<u64> {
    let text = std::env::var("GUARDIAN_SEED").ok()?;
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// Why a property test stopped early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The input ran out before the test made all its choices: not a failure.
    OutOfEntropy,
    /// The property doesn't hold, and why.
    Failed(String),
}

/// What a property's body returns.
pub type Outcome = Result<(), Stop>;

/// Fails the property with a message unless `condition` holds.
pub fn ensure(condition: bool, message: impl FnOnce() -> String) -> Outcome {
    if condition {
        Ok(())
    } else {
        Err(Stop::Failed(message()))
    }
}

/// The largest buffer `check` grows to.
const SIZE_MAX: u32 = 64 * 1024;
/// The smallest buffer `check` starts from.
const SIZE_START: u32 = 32;
/// Seeds tried at each size while searching.
const SEEDS_PER_SIZE: u64 = 3;
/// Tries at minimising one failure.
const MINIMISE_TRIES: u32 = 2_000;

/// Where a `Gen`'s choices come from.
#[derive(Debug)]
enum Source {
    /// A buffer of bytes, read in order.
    Bytes { bytes: Vec<u8>, at: usize },
    /// Every choice so far, as (value, bound): the odometer's current reading.
    Odometer {
        choices: Vec<(usize, usize)>,
        at: usize,
        depth: usize,
    },
}

/// The choices a property test makes, from random bytes or from an odometer.
#[derive(Debug)]
pub struct Gen {
    source: Source,
}

impl Gen {
    /// The input a seed names: `seed`'s low 32 bits of bytes from a generator started at its
    /// high 32.
    pub fn from_seed(seed: u64) -> Gen {
        let size = usize::try_from(seed & 0xffff_ffff).expect("a u32 fits in usize");
        let mut state = (seed >> 32).max(1);
        let mut bytes = Vec::with_capacity(size);
        for _ in 0..size {
            state = xorshift(state);
            bytes.push(state.to_le_bytes()[7]);
        }
        Gen {
            source: Source::Bytes { bytes, at: 0 },
        }
    }

    /// A number below `bound`, which must be above zero.
    pub fn below(&mut self, bound: usize) -> Result<usize, Stop> {
        assert!(bound > 0, "a choice needs at least one option");
        match &mut self.source {
            Source::Bytes { bytes, at } => {
                // As many bytes as the bound needs, so small choices use little of the input.
                let width = usize::try_from((bound - 1).bit_width())
                    .expect("a bit count fits in usize")
                    .div_ceil(8);
                let taken = bytes.get(*at..*at + width).ok_or(Stop::OutOfEntropy)?;
                *at += width;
                let value = taken
                    .iter()
                    .rev()
                    .fold(0_u64, |value, &byte| value << 8 | u64::from(byte));
                let bound64 = u64::try_from(bound).expect("a usize fits in u64");
                Ok(usize::try_from(value % bound64).expect("below a usize bound"))
            }
            Source::Odometer { choices, at, depth } => {
                if *at >= *depth {
                    return Err(Stop::OutOfEntropy);
                }
                if *at == choices.len() {
                    choices.push((0, bound));
                }
                let (value, recorded) = &mut choices[*at];
                *recorded = bound;
                *at += 1;
                Ok((*value).min(bound - 1))
            }
        }
    }

    /// One of `items`, which must not be empty.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Result<&'a T, Stop> {
        Ok(&items[self.below(items.len())?])
    }

    /// `text` with a few edits: a span deleted, a span duplicated, or a piece of `pieces`
    /// inserted, at char boundaries so the result stays valid UTF-8. No edits at all is a
    /// choice too, so the smallest input is the text itself.
    pub fn mutate(&mut self, text: &str, pieces: &[&str]) -> Result<String, Stop> {
        let mut result = text.to_owned();
        for _ in 0..self.below(5)? {
            let boundaries: Vec<usize> = (0..=result.len())
                .filter(|&at| result.is_char_boundary(at))
                .collect();
            let start = *self.pick(&boundaries)?;
            let end = (*self.pick(&boundaries)?).max(start);
            match self.below(3)? {
                0 => result.replace_range(start..end, ""),
                1 => {
                    let span = result[start..end].to_owned();
                    result.insert_str(start, &span);
                }
                _ => result.insert_str(start, self.pick(pieces)?),
            }
        }
        Ok(result)
    }
}

fn xorshift(mut state: u64) -> u64 {
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    state.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

fn seed_of(size: u32, state: u32) -> u64 {
    u64::from(state) << 32 | u64::from(size)
}

/// Runs the property on one seed. A run out of entropy passes.
fn run_seed(property: &mut impl FnMut(&mut Gen) -> Outcome, seed: u64) -> Option<String> {
    match property(&mut Gen::from_seed(seed)) {
        Ok(()) | Err(Stop::OutOfEntropy) => None,
        Err(Stop::Failed(message)) => Some(message),
    }
}

/// Searches for an input that breaks `property`, and panics with the smallest seed found
/// that does. `GUARDIAN_SEED` runs that one seed alone.
pub fn check(name: &str, mut property: impl FnMut(&mut Gen) -> Outcome) {
    if let Some(seed) = replay_seed() {
        if let Some(message) = run_seed(&mut property, seed) {
            panic!("{name}: GUARDIAN_SEED={seed:#x}: {message}");
        }
        return;
    }
    let mut states = xorshift(0x5eed);
    let mut size = SIZE_START;
    for run in 0..fuzz_runs() {
        states = xorshift(states);
        let state = u32::try_from(states >> 32).expect("the high half fits in u32");
        let seed = seed_of(size, state);
        if let Some(message) = run_seed(&mut property, seed) {
            let (seed, message) = minimise(&mut property, seed, message, &mut states);
            panic!(
                "{name}: GUARDIAN_SEED={seed:#x} (an input of {} bytes): {message}",
                seed & 0xffff_ffff
            );
        }
        if (run + 1) % SEEDS_PER_SIZE == 0 {
            size = (size + size / 4).min(SIZE_MAX);
        }
    }
}

/// Tries new seeds at smaller sizes, keeping each that still fails: arbtest's minimiser.
/// It never shrinks a value's structure, only the bytes it is drawn from.
fn minimise(
    property: &mut impl FnMut(&mut Gen) -> Outcome,
    seed: u64,
    message: String,
    states: &mut u64,
) -> (u64, String) {
    let mut best = (seed, message);
    for attempt in 0..MINIMISE_TRIES {
        let size = u32::try_from(best.0 & 0xffff_ffff).expect("the low half fits in u32");
        if size == 0 {
            break;
        }
        let smaller = match attempt % 3 {
            0 => size / 2,
            1 => size / 10 * 9,
            _ => size - 1,
        };
        *states = xorshift(*states);
        let state = u32::try_from(*states >> 32).expect("the high half fits in u32");
        let candidate = seed_of(smaller, state);
        if let Some(failure) = run_seed(property, candidate) {
            best = (candidate, failure);
        }
    }
    best
}

/// Runs `property` on every sequence of choices up to `depth` deep, at most `cases_max` of
/// them, and panics at the first failure, which is the smallest. Returns how many cases ran,
/// and whether that was all of them.
pub fn exhaustive(
    name: &str,
    depth: usize,
    cases_max: u64,
    mut property: impl FnMut(&mut Gen) -> Outcome,
) -> (u64, bool) {
    let mut choices: Vec<(usize, usize)> = Vec::new();
    for case in 0..cases_max {
        let mut generator = Gen {
            source: Source::Odometer {
                choices: std::mem::take(&mut choices),
                at: 0,
                depth,
            },
        };
        let outcome = property(&mut generator);
        let Source::Odometer {
            choices: made, at, ..
        } = generator.source
        else {
            unreachable!("an odometer stays one");
        };
        if let Err(Stop::Failed(message)) = outcome {
            let shown: Vec<usize> = made[..at].iter().map(|&(value, _)| value).collect();
            panic!("{name}: case {case}, choices {shown:?}: {message}");
        }
        choices = made;
        // Choices past this run's last are another input's: drop them, then move on one.
        choices.truncate(at);
        while choices
            .last()
            .is_some_and(|&(value, bound)| value + 1 >= bound)
        {
            choices.pop();
        }
        let Some(last) = choices.last_mut() else {
            return (case + 1, true);
        };
        last.0 += 1;
    }
    (cases_max, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seed replays exactly: the same size, and the same bytes.
    #[test]
    fn a_seed_names_one_input() {
        let draw = |seed| {
            let mut generator = Gen::from_seed(seed);
            (0..64)
                .map_while(|_| generator.below(1000).ok())
                .collect::<Vec<_>>()
        };
        let seed = seed_of(40, 7);
        assert_eq!(draw(seed), draw(seed));
        assert_ne!(draw(seed), draw(seed_of(40, 8)));
        // 40 bytes give 20 choices below 1000, two bytes each.
        assert_eq!(draw(seed).len(), 20);
    }

    /// A planted bug shrinks to the smallest input that shows it: a list with a 7 in it fails,
    /// and the minimiser gets it down to a list of one.
    #[test]
    fn a_failure_shrinks_to_the_smallest_input() {
        let property = |generator: &mut Gen| {
            let length = generator.below(100)?;
            let mut items = Vec::new();
            for _ in 0..length {
                items.push(generator.below(8)?);
            }
            ensure(!items.contains(&7), || format!("{items:?}"))
        };
        let mut property = property;
        let mut states = xorshift(1);
        let mut size = SIZE_START;
        let failing = (0..10_000_u32)
            .find_map(|_| {
                states = xorshift(states);
                let state = u32::try_from(states >> 32).expect("fits");
                size = (size + 1).min(2048);
                let seed = seed_of(size, state);
                run_seed(&mut property, seed).map(|message| (seed, message))
            })
            .expect("some input has a 7");
        let (seed, message) = minimise(&mut property, failing.0, failing.1, &mut states);
        assert!(seed & 0xffff_ffff <= 4, "{seed:#x}: {message}");
        assert_eq!(message, "[7]");
    }

    /// The odometer goes through every sequence of choices, each once, and stops.
    #[test]
    fn the_odometer_counts_every_case_once() {
        let mut seen = Vec::new();
        let (cases, is_all) = exhaustive("pairs", 4, 1000, |generator| {
            let first = generator.below(3)?;
            let second = generator.below(first + 1)?;
            seen.push((first, second));
            Ok(())
        });
        assert!(is_all);
        assert_eq!(cases, 6);
        assert_eq!(seen, [(0, 0), (1, 0), (1, 1), (2, 0), (2, 1), (2, 2)]);
    }

    /// The first failure the odometer finds is the smallest.
    #[test]
    fn the_odometer_finds_the_smallest_failure_first() {
        let result = std::panic::catch_unwind(|| {
            exhaustive("sum", 6, 100_000, |generator| {
                let count = generator.below(4)?;
                let mut sum = 0;
                for _ in 0..count {
                    sum += generator.below(10)?;
                }
                ensure(sum < 9, || format!("{sum}"))
            })
        });
        let message = result
            .expect_err("a sum of 9 is reachable")
            .downcast::<String>()
            .expect("the panic carries a message");
        assert!(message.contains("choices [1, 9]"), "{message}");
    }
}
