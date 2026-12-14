//! Running the project's own commands: each in a process group of its own, so stopping it
//! stops everything it started, with its output in a log file that stays after the run.
//!
//! A step that prints nothing for [`idle_limit`] is stopped: compilers and test runners print
//! as they go, so a long silence is a hung test, not slow work. Total time isn't limited, so
//! a large build that keeps printing is never cut short.

use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// How often a running step is looked at, in milliseconds.
const WATCH_MILLIS: u64 = 250;
const WATCH_INTERVAL: Duration = Duration::from_millis(WATCH_MILLIS);
/// How long a step may stay silent by default.
const IDLE_MINUTES_DEFAULT: u64 = 15;
/// Overrides [`IDLE_MINUTES_DEFAULT`].
const IDLE_VARIABLE: &str = "GUARDIAN_IDLE_MINUTES";
/// The longest any step runs, so the watch loop has a bound: a week.
const RUN_SECONDS_MAX: u64 = 7 * 24 * 60 * 60;

/// How a watched step ended.
#[derive(Debug)]
pub enum Ended {
    Exited(ExitStatus),
    /// It printed nothing for this long, and was stopped.
    Silent(Duration),
    /// It couldn't be started, or its log couldn't be written.
    NotRun(String),
}

/// How long a step may print nothing: `GUARDIAN_IDLE_MINUTES`, else 15 minutes.
pub fn idle_limit() -> Duration {
    let minutes = std::env::var(IDLE_VARIABLE)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|&minutes| minutes > 0)
        .unwrap_or(IDLE_MINUTES_DEFAULT);
    assert!(minutes > 0);
    let limit = Duration::from_secs(minutes.saturating_mul(60));
    assert!(limit >= Duration::from_secs(60));
    limit
}

/// Runs `command` with its standard output and error in `log`, and stops it, and everything
/// it started, once the log has stopped growing for `idle`.
pub fn run_logged(command: &mut Command, log: &Path, idle: Duration) -> Ended {
    assert!(!idle.is_zero());
    assert!(!command.get_program().is_empty(), "a step names a program");
    if let Some(parent) = log.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return Ended::NotRun(format!("{}: {error}", parent.display()));
    }
    let file = match std::fs::File::create(log) {
        Ok(file) => file,
        Err(error) => return Ended::NotRun(format!("{}: {error}", log.display())),
    };
    let stdout = match file.try_clone() {
        Ok(stdout) => stdout,
        Err(error) => return Ended::NotRun(format!("{}: {error}", log.display())),
    };
    command.stdout(stdout).stderr(file);
    new_process_group(command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Ended::NotRun(error.to_string()),
    };
    watch(&mut child, log, idle)
}

/// Waits for `child`, stopping it when `log` stays the same size for `idle`.
fn watch(child: &mut Child, log: &Path, idle: Duration) -> Ended {
    assert!(!idle.is_zero());
    let polls = RUN_SECONDS_MAX * 1000 / WATCH_MILLIS;
    assert!(polls > 0);
    let mut length = 0;
    let mut quiet_since = Instant::now();
    for _ in 0..polls {
        match child.try_wait() {
            Ok(Some(status)) => return Ended::Exited(status),
            Ok(None) => {}
            Err(error) => {
                kill_group(child);
                return Ended::NotRun(error.to_string());
            }
        }
        let now = std::fs::metadata(log).map_or(length, |metadata| metadata.len());
        if now != length {
            length = now;
            quiet_since = Instant::now();
        } else if quiet_since.elapsed() >= idle {
            kill_group(child);
            return Ended::Silent(idle);
        }
        std::thread::sleep(WATCH_INTERVAL);
    }
    kill_group(child);
    Ended::Silent(idle)
}

/// Puts the command in a process group of its own, so [`kill_group`] reaches its children.
#[cfg(unix)]
pub fn new_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
pub fn new_process_group(_command: &mut Command) {}

/// Kills the command and everything it started: `zig build` and `cargo test` run the tests in
/// child processes, which outlive a kill of the parent alone.
pub fn kill_group(child: &mut Child) {
    assert!(child.id() > 0);
    // Its group is its own (`new_process_group`), never guardian's.
    assert_ne!(child.id(), std::process::id());
    #[cfg(unix)]
    {
        let group = format!("-{}", child.id());
        let killed = Command::new("kill").args(["-9", "--", &group]).status();
        if killed.is_ok_and(|status| status.success()) {
            reap(child);
            return;
        }
    }
    if let Err(error) = child.kill() {
        eprintln!("guardian: couldn't stop a hung command: {error}");
    }
    reap(child);
}

/// Waits for a killed child, so it doesn't linger as a zombie.
fn reap(child: &mut Child) {
    if let Err(error) = child.wait() {
        eprintln!("guardian: couldn't collect a stopped command: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command that finishes is reported with its status, and its output is in the log.
    #[test]
    fn a_finished_command_keeps_its_output() {
        let dir = crate::testing::TempDir::new("process-log");
        let log = dir.path().join("steps/echo.log");
        let mut command = Command::new("sh");
        command.args(["-c", "echo out; echo err >&2; exit 3"]);
        let ended = run_logged(&mut command, &log, Duration::from_secs(60));
        assert!(matches!(ended, Ended::Exited(status) if status.code() == Some(3)));
        let text = std::fs::read_to_string(&log).expect("the log is written");
        assert!(text.contains("out"), "{text}");
        assert!(text.contains("err"), "{text}");
    }

    /// A command that goes silent is stopped, with the processes it started.
    #[test]
    fn a_silent_command_is_stopped() {
        let dir = crate::testing::TempDir::new("process-silent");
        let log = dir.path().join("sleep.log");
        let mut command = Command::new("sh");
        command.args(["-c", "echo starting; sleep 60 & wait"]);
        let started = Instant::now();
        let ended = run_logged(&mut command, &log, Duration::from_secs(1));
        assert!(matches!(ended, Ended::Silent(_)), "{ended:?}");
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    /// The idle limit is never zero, whatever the environment says.
    #[test]
    fn the_idle_limit_is_positive() {
        assert!(idle_limit() >= Duration::from_secs(60));
    }
}
