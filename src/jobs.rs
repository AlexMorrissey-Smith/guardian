//! One limit on compile jobs for every cargo command of a run. Each cargo by itself starts as
//! many compilers as there are cores, so four at once would start four times as many, which
//! is slower for all of them and can run out of memory.
//!
//! The limit is a jobserver, make's protocol, which cargo and rustc follow: a pipe that holds
//! one byte for each job, taken to start one and put back when it ends. A named pipe needs
//! nothing of the commands but its path. Each cargo also has one job of its own that it never
//! asks for, so none waits for ever, even if a killed one took bytes with it.
//!
//! R3 exception: guardian is a short-lived tool, which allocates what each command needs.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where cargo looks for a jobserver. make and Zig look elsewhere, and get none from this.
pub const VARIABLE: &str = "CARGO_MAKEFLAGS";
/// The variable, and the setting in cargo's configuration, that limit one cargo command.
const LIMIT_VARIABLE: &str = "CARGO_BUILD_JOBS";
const CONFIGURATIONS: [&str; 2] = [".cargo/config.toml", ".cargo/config"];
/// More than this and the pipe could fill up, which would stop guardian.
const JOBS_MAX: usize = 512;
/// How the name of each pipe starts, before the number of guardian's process.
const NAME: &str = "guardian-jobs-";

/// The jobs that the cargo commands started from here on share, while it lives.
#[derive(Debug)]
pub struct Jobs {
    /// Kept open: a pipe that nobody has open forgets what is in it.
    _pipe: File,
    path: PathBuf,
}

impl Jobs {
    /// A limit for the commands that run in `root`. None where there can be no named pipe, or
    /// where guardian was started with a limit already: each cargo then has that one.
    pub fn begin(root: &Path) -> Option<Jobs> {
        assert!(root.is_absolute(), "commands run in other folders");
        if !cfg!(unix) || std::env::var_os(VARIABLE).is_some() {
            return None;
        }
        // Not under `root`: the value is split at spaces, which a project's path can have.
        let name = format!("{NAME}{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        if !path.is_absolute() || path.to_str().is_none_or(|text| text.contains(' ')) {
            return None;
        }
        let made = crate::process::output(Command::new("mkfifo").arg(&path));
        if !made.is_ok_and(|output| output.status.success()) {
            return None;
        }
        // Open both ways, it waits for no other end.
        let opened = File::options().read(true).write(true).open(&path);
        let filled = opened.and_then(|mut pipe| {
            let jobs = limit(root).clamp(1, JOBS_MAX);
            assert!(jobs <= JOBS_MAX);
            std::io::Write::write_all(&mut pipe, &vec![b'+'; jobs])?;
            Ok(pipe)
        });
        match filled {
            Ok(pipe) => {
                crate::process::share_jobs(Some(path.clone()));
                Some(Jobs { _pipe: pipe, path })
            }
            Err(error) => {
                eprintln!("guardian: {}: {error}", path.display());
                remove(&path);
                None
            }
        }
    }
}

/// The value of [`VARIABLE`] for a command that shares the jobs in this pipe.
pub fn flags(pipe: &Path) -> String {
    let path = pipe.to_string_lossy();
    assert!(pipe.is_absolute(), "commands run in other folders");
    assert!(!path.contains(' '), "`begin` refuses such a path");
    format!("-j --jobserver-auth=fifo:{path}")
}

impl Drop for Jobs {
    fn drop(&mut self) {
        crate::process::share_jobs(None);
        remove(&self.path);
    }
}

pub fn remove(path: &Path) {
    assert!(path.is_absolute(), "`begin` names it in full");
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    assert!(name.starts_with(NAME), "only a pipe of guardian's goes");
    if let Err(error) = std::fs::remove_file(path) {
        eprintln!("guardian: {}: {error}", path.display());
    }
}

/// How many jobs one cargo command in `root` would run: cargo's own setting, else the cores.
fn limit(root: &Path) -> usize {
    assert!(root.is_absolute(), "its folders are looked in");
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let variable = std::env::var(LIMIT_VARIABLE).ok();
    let set = variable.and_then(|text| text.trim().parse().ok());
    let home = std::env::home_dir();
    let mut folders = root.ancestors().chain(home.as_deref());
    let set = set.or_else(|| folders.find_map(configured));
    let limit = set.map_or(cores, |jobs| counted(jobs, cores));
    assert!(limit > 0, "or nothing would build");
    limit
}

/// `build.jobs` in the cargo configuration of one folder.
fn configured(folder: &Path) -> Option<i64> {
    assert!(!folder.as_os_str().is_empty(), "or it is read from here");
    CONFIGURATIONS.iter().find_map(|name| {
        assert!(!name.starts_with('/'), "it is inside the folder");
        let text = std::fs::read_to_string(folder.join(name)).ok()?;
        let table: toml::Table = text.parse().ok()?;
        table.get("build")?.get("jobs")?.as_integer()
    })
}

/// As cargo counts them: a negative number is that many fewer than the cores.
fn counted(jobs: i64, cores: usize) -> usize {
    assert!(cores > 0, "something runs guardian");
    let Ok(size) = usize::try_from(jobs.unsigned_abs()) else {
        // More than can be counted: every core, or every core fewer.
        return if jobs < 0 { 1 } else { cores };
    };
    let counted = if jobs < 0 {
        cores.saturating_sub(size)
    } else {
        size
    };
    assert!(jobs > 0 || counted <= cores);
    counted.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn jobs_are_counted_as_cargo_does() {
        assert_eq!(counted(4, 12), 4);
        assert_eq!(counted(-2, 12), 10);
        assert_eq!(counted(-20, 12), 1);
    }

    #[test]
    fn a_projects_own_limit_is_kept() {
        let dir = TempDir::new("jobs");
        dir.write(".cargo/config.toml", "[build]\njobs = 3\n");
        assert_eq!(configured(dir.path()), Some(3));
        assert_eq!(configured(&dir.path().join("inner")), None);
    }

    /// The pipe holds a byte for each job, and goes when the run ends.
    #[cfg(unix)]
    #[test]
    fn the_pipe_holds_the_jobs() {
        let dir = TempDir::new("jobs-pipe");
        dir.write(".cargo/config.toml", "[build]\njobs = 3\n");
        let Some(jobs) = Jobs::begin(dir.path()) else {
            assert!(std::env::var_os(VARIABLE).is_some(), "cargo gave one");
            return;
        };
        let path = jobs.path.clone();
        assert!(flags(&path).ends_with(&*path.to_string_lossy()));
        assert!(path.exists());
        drop(jobs);
        assert!(!path.exists());
    }
}
