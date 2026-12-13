//! Test helpers: a scratch directory removed when the test ends.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Tests run in parallel, so each directory gets its own number.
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
            .expect("git runs");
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

/// How many random inputs each seeded fuzz test tries: a few by default, so `cargo test`
/// stays fast; `GUARDIAN_FUZZ_RUNS` raises it. The deep fuzzing is `cargo fuzz` (see fuzz/).
pub fn fuzz_runs() -> u64 {
    std::env::var("GUARDIAN_FUZZ_RUNS")
        .ok()
        .and_then(|runs| runs.parse().ok())
        .unwrap_or(200)
}

/// The first seed: `GUARDIAN_SEED` replays a failure, which prints its seed.
pub fn fuzz_seed() -> u64 {
    std::env::var("GUARDIAN_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
        .unwrap_or(0x5eed)
}

/// A small, deterministic random generator (xorshift64*): enough to vary inputs, and the
/// same seed always gives the same inputs.
#[derive(Debug)]
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Random {
        Random(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number below `bound`, which must be above zero.
    pub fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0);
        let bound = u64::try_from(bound).expect("a usize fits in u64 on supported targets");
        usize::try_from(self.next() % bound).expect("the result is below a usize bound")
    }

    /// `text` with a few random edits: a span deleted, a span duplicated, or a piece of
    /// `pieces` inserted, at char boundaries so the result stays valid UTF-8.
    pub fn mutate(&mut self, text: &str, pieces: &[&str]) -> String {
        let mut result = text.to_owned();
        for _ in 0..=self.below(4) {
            let boundaries: Vec<usize> = (0..=result.len())
                .filter(|&at| result.is_char_boundary(at))
                .collect();
            let start = boundaries[self.below(boundaries.len())];
            let end = boundaries[self.below(boundaries.len())].max(start);
            match self.below(3) {
                0 => result.replace_range(start..end, ""),
                1 => {
                    let span = result[start..end].to_owned();
                    result.insert_str(start, &span);
                }
                _ => result.insert_str(start, pieces[self.below(pieces.len())]),
            }
        }
        result
    }
}
