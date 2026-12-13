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
