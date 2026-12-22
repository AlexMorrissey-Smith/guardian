//! What the command-line tests share: scratch git repositories, and the guardian binary run in
//! them.
//!
//! R3 exception: test code, which allocates what each scratch project needs.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

// R6 exception: tests run in parallel threads, and each needs a directory of its own.
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A scratch repository, removed when the test ends.
pub struct Repo {
    pub path: PathBuf,
}

impl Repo {
    pub fn new(name: &str) -> Repo {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "guardian-cli-{}-{number}-{name}",
            std::process::id()
        ));
        if path.exists() {
            std::fs::remove_dir_all(&path).expect("a leftover scratch directory can be removed");
        }
        std::fs::create_dir_all(&path).expect("the temporary directory is writable");
        let repo = Repo {
            path: path.canonicalize().expect("the directory exists"),
        };
        repo.git(&["init", "-q"]);
        repo
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.path.join(relative);
        std::fs::create_dir_all(path.parent().expect("files have parents")).expect("writable");
        std::fs::write(path, contents).expect("writable");
    }

    pub fn git(&self, arguments: &[&str]) {
        let output = Command::new("git")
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
        assert!(output.status.success(), "git {arguments:?}: {output:?}");
    }

    pub fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "work"]);
    }

    pub fn guardian(&self, arguments: &[&str]) -> Output {
        self.guardian_with_input(arguments, "")
    }

    pub fn guardian_with_input(&self, arguments: &[&str], input: &str) -> Output {
        let mut child = guardian_command()
            .args(arguments)
            .current_dir(&self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("guardian runs");
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(input.as_bytes())
            .expect("stdin accepts input");
        child.wait_with_output().expect("guardian finishes")
    }

    pub fn file(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            eprintln!("{}: {error}", self.path.display());
        }
    }
}

/// guardian, without the settings of who runs these tests for where things build.
pub fn guardian_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_guardian"));
    for name in ["CARGO_TARGET_DIR", "GUARDIAN_BUILD_DIR"] {
        command.env_remove(name);
    }
    command
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn check_report(repo: &Repo) -> String {
    std::fs::read_to_string(repo.file(".guardian/check-report.txt")).expect("check writes a report")
}
