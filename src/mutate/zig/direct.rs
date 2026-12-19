//! Running a test binary by itself, and stopping it as soon as the answer is known: at its
//! first failed test, or when it has hung.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// How often a running binary is checked for having ended.
const POLL_INTERVAL: Duration = Duration::from_millis(5);
/// How long after a binary ends its output may stay open. Longer means that a process it
/// started still holds it.
const DRAIN_MAX: Duration = Duration::from_millis(500);
/// Read from the binary at once.
const CHUNK_BYTES: usize = 16 * 1024;
/// Output kept: enough for what `combine::REACH` prints.
const OUTPUT_BYTES_MAX: usize = 64 * 1024 * 1024;

/// A run this many times slower than the baseline is taken to be a hang.
const FACTOR: u32 = 10;
/// The shortest limit. Nothing compiles here, but the machine can be busy.
pub const LIMIT_MIN: Duration = Duration::from_secs(3);

/// How long a run may take, and how long it may print nothing: the runner prints each test's
/// name when it starts, so a silence is one test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub total: Duration,
    pub silence: Duration,
}

impl Limits {
    /// For a binary whose unchanged run was this one.
    pub fn from_baseline(ran: &Ran) -> Limits {
        Limits {
            total: (ran.elapsed * FACTOR).max(LIMIT_MIN),
            silence: (ran.silence * FACTOR).max(LIMIT_MIN),
        }
    }

    /// For one test that took this long unchanged.
    pub fn of_test(elapsed: Duration) -> Duration {
        (elapsed * FACTOR).max(LIMIT_MIN)
    }

    pub fn same(limit: Duration) -> Limits {
        Limits {
            total: limit,
            silence: limit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Passed,
    Failed,
    TimedOut,
    /// It didn't start, or something else stopped it, so it says nothing.
    NotRun(String),
}

#[derive(Debug)]
pub struct Ran {
    pub end: End,
    pub output: String,
    pub elapsed: Duration,
    /// The longest time it printed nothing.
    pub silence: Duration,
}

/// Runs the binary. With `stops_at_failure`, a test that is reported as failed ends it: the
/// rest can't make it pass.
pub fn run(command: &mut Command, limits: Limits, stops_at_failure: bool) -> Ran {
    assert!(limits.total >= limits.silence || limits.total >= LIMIT_MIN);
    let started = Instant::now();
    let mut ran = Ran {
        end: End::TimedOut,
        output: String::new(),
        elapsed: Duration::ZERO,
        silence: Duration::ZERO,
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = match crate::process::spawn(command) {
        Ok(child) => child,
        Err(error) => {
            ran.end = End::NotRun(error.to_string());
            return ran;
        }
    };
    let mut stream = child.stderr.take().expect("standard error is piped");
    let (sender, chunks) = channel::<Vec<u8>>();
    // It ends when the last process that holds the pipe does, so nobody waits for it.
    std::thread::spawn(move || {
        let mut chunk = vec![0; CHUNK_BYTES];
        while let Ok(length) = stream.read(&mut chunk) {
            if length == 0 || sender.send(chunk[..length].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut output: Vec<u8> = Vec::new();
    let mut line_start = 0;
    let mut heard = started;
    let mut is_open = true;
    let mut ended = None;
    // R2 exception: ends with the run, at a failure, or at its idle limit.
    loop {
        let chunk = if is_open {
            chunks.recv_timeout(POLL_INTERVAL)
        } else {
            std::thread::sleep(POLL_INTERVAL);
            Err(RecvTimeoutError::Timeout)
        };
        match chunk {
            Ok(chunk) => {
                ran.silence = ran.silence.max(heard.elapsed());
                heard = Instant::now();
                if output.len() < OUTPUT_BYTES_MAX {
                    output.extend(chunk);
                }
                if stops_at_failure && ended.is_none() && has_failure(&output, &mut line_start) {
                    crate::process::kill_group(&mut child);
                    ran.end = End::Failed;
                    break;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => is_open = false,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some((at, end)) = ended.take() {
            let waited: Instant = at;
            if is_open && waited.elapsed() < DRAIN_MAX {
                ended = Some((at, end));
                continue;
            }
            if is_open {
                // A process of its group holds the pipe, so the group is still its own.
                crate::process::kill_rest(child.id());
            }
            ran.end = end;
            break;
        }
        match crate::process::poll(&mut child) {
            Ok(Some(status)) => {
                ended = Some((Instant::now(), end_of(status)));
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                crate::process::kill_group(&mut child);
                ran.end = End::NotRun(error.to_string());
                break;
            }
        }
        if started.elapsed() >= limits.total || heard.elapsed() >= limits.silence {
            crate::process::kill_group(&mut child);
            ran.end = End::TimedOut;
            break;
        }
    }
    ran.silence = ran.silence.max(heard.elapsed());
    ran.elapsed = started.elapsed();
    ran.output = String::from_utf8_lossy(&output).into_owned();
    ran
}

/// A crash is a failure, but a process that was asked to stop from outside says nothing about
/// the tests.
pub fn end_of(status: std::process::ExitStatus) -> End {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        const STOPPED: [i32; 4] = [1, 2, 9, 15];
        if let Some(signal) = status.signal()
            && STOPPED.contains(&signal)
        {
            return End::NotRun(format!("stopped by signal {signal}"));
        }
    }
    if status.success() {
        End::Passed
    } else {
        End::Failed
    }
}

/// Whether the lines from `line_start` have one where Zig's test runner reports a failed test:
/// `3/7 a.test.b...FAIL (Wrong)`, or `FAIL (Wrong)` alone when the test printed lines of its
/// own. Moves `line_start` past the whole lines.
fn has_failure(output: &[u8], line_start: &mut usize) -> bool {
    while let Some(length) = output[*line_start..].iter().position(|&byte| byte == b'\n') {
        let line = &output[*line_start..*line_start + length];
        *line_start += length + 1;
        if is_failure(&String::from_utf8_lossy(line)) {
            return true;
        }
    }
    false
}

fn is_failure(line: &str) -> bool {
    let is_count = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let is_report = line
        .split_once(' ')
        .and_then(|(count, _)| count.split_once('/'))
        .is_some_and(|(place, total)| is_count(place) && is_count(total));
    (line.starts_with("FAIL (") || (is_report && line.contains("...FAIL ("))) && line.ends_with(')')
}

/// Whether an unchanged run's output already looks like a failure, which would end every run.
pub fn looks_failed(output: &str) -> bool {
    output.lines().any(is_failure)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    /// A failed test ends the run, whatever would have come after.
    #[test]
    fn a_run_stops_at_the_first_failure() {
        let script = "echo '1/2 a.test.b...FAIL (Wrong)' >&2; sleep 30; exit 0";
        let limits = Limits::same(Duration::from_secs(60));
        let ran = run(&mut shell(script), limits, true);
        assert_eq!(ran.end, End::Failed);
        assert!(ran.elapsed < Duration::from_secs(20));
    }

    /// A hang is a failure in its own right, and a crash is a plain one.
    #[test]
    fn hangs_and_crashes_are_told_apart() {
        let limits = Limits::same(Duration::from_secs(5));
        let hung = run(&mut shell("sleep 60 & wait"), limits, true);
        assert_eq!(hung.end, End::TimedOut);
        assert!(hung.elapsed < Duration::from_secs(30));
        assert_eq!(
            run(&mut shell("kill -ABRT $$"), limits, true).end,
            End::Failed
        );
        assert_eq!(run(&mut shell("exit 0"), limits, true).end, End::Passed);
        let stopped = run(&mut shell("kill -9 $$"), limits, true);
        assert!(matches!(stopped.end, End::NotRun(_)), "{stopped:?}");
    }

    /// A process that outlives the binary is stopped, and doesn't hold the run up.
    #[test]
    fn a_process_left_behind_is_stopped() {
        let limits = Limits::same(Duration::from_secs(50));
        let ran = run(&mut shell("sleep 40 & echo $! >&2"), limits, true);
        assert_eq!(ran.end, End::Passed);
        assert!(ran.elapsed < Duration::from_secs(20));
        // A killed process keeps its number until the system has collected it.
        let is_gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            let left = shell(&format!("kill -0 {}", ran.output.trim())).output();
            !left.expect("sh runs").status.success()
        });
        assert!(is_gone);
    }

    #[test]
    fn failures_are_read_as_the_runner_prints_them() {
        assert!(is_failure("3/7 a.test.b...FAIL (Wrong)"));
        assert!(is_failure("FAIL (Wrong)"));
        assert!(!is_failure("3/7 a.test.b...OK"));
        assert!(!is_failure("the text ...FAIL (x)"));
        assert!(!is_failure("3/7 a.test.b...SKIP"));
    }

    /// The limits follow the baseline, down to a floor.
    #[test]
    fn limits_follow_the_baseline() {
        let ran = |millis| Ran {
            end: End::Passed,
            output: String::new(),
            elapsed: Duration::from_millis(millis),
            silence: Duration::from_millis(millis / 2),
        };
        let quick = Limits::from_baseline(&ran(20));
        assert_eq!(quick, Limits::same(LIMIT_MIN));
        let slow = Limits::from_baseline(&ran(3000));
        assert_eq!(slow.total, Duration::from_secs(30));
        assert_eq!(slow.silence, Duration::from_secs(15));
    }
}
