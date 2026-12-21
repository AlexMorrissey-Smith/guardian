//! Running chosen tests of a Zig test binary, one by one in one process, as `zig build` does:
//! the build asks for each test by number over the binary's standard input, and hears on its
//! standard output how it went (`std.zig.Server` and `std.zig.Client`, Zig 0.17). So a mutant
//! runs only in the tests that call its function, and a hang is told by that test's own time.
//!
//! A binary that doesn't answer as expected is run whole instead (`direct`): another Zig may
//! change the protocol, and a project may have a test runner of its own.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::direct::End;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// What guardian asks for: the tags of `std.zig.Client.Message`.
const ASK_EXIT: u32 = 0;
const ASK_TESTS: u32 = 4;
const ASK_RUN: u32 = 5;
/// What the binary answers: the tags of `std.zig.Server.Message`.
const SAYS_TESTS: u32 = 3;
const SAYS_RESULT: u32 = 4;
/// A message's tag and the length of its body, each four bytes, lowest first.
const HEADER_BYTES: usize = 8;
/// A longer body isn't one of these messages.
const BODY_BYTES_MAX: usize = 256 * 1024 * 1024;
/// How long the binary may take to start and list its tests, on a busy machine.
const START_MAX: Duration = Duration::from_secs(30);
/// How long it may take to exit when asked.
const EXIT_MAX: Duration = Duration::from_secs(5);
/// Read at once.
const CHUNK_BYTES: usize = 16 * 1024;

/// One test to run: its number in the binary, and how long it may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Test {
    pub index: u32,
    pub limit: Duration,
}

/// What the binary wrote.
enum Heard {
    Message(u32, Vec<u8>),
    Error(Vec<u8>),
    /// Standard output closed: it exited, or crashed.
    Closed,
}

/// A test binary that has been started.
struct Session {
    child: Child,
    input: Option<ChildStdin>,
    heard: Receiver<Heard>,
    /// What it wrote to standard error, when that is kept.
    errors: Vec<u8>,
    has_exited: bool,
}

/// What asking for the next message gave.
enum Next {
    Message(u32, Vec<u8>),
    Closed,
    TimedOut,
}

impl Session {
    fn start(command: &mut Command, keeps_errors: bool) -> std::io::Result<Session> {
        command
            .arg("--listen=-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if keeps_errors {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = crate::process::spawn(command)?;
        let (sender, heard) = channel();
        if let Some(stderr) = child.stderr.take() {
            let sender = sender.clone();
            std::thread::spawn(move || read_errors(stderr, &sender));
        }
        let stdout = child.stdout.take().expect("standard output is piped");
        std::thread::spawn(move || read_messages(stdout, &sender));
        Ok(Session {
            input: child.stdin.take(),
            child,
            heard,
            errors: Vec::new(),
            has_exited: false,
        })
    }

    /// Asks for something. A failure shows in the answer, which then never comes.
    fn ask(&mut self, tag: u32, body: &[u8]) -> bool {
        let length = u32::try_from(body.len()).expect("a request is short");
        let mut message = tag.to_le_bytes().to_vec();
        message.extend(length.to_le_bytes());
        message.extend(body);
        self.input
            .as_mut()
            .is_some_and(|input| input.write_all(&message).is_ok() && input.flush().is_ok())
    }

    fn next(&mut self, deadline: Instant) -> Next {
        // R2 exception: ends at the deadline at the latest.
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.heard.recv_timeout(left) {
                Ok(Heard::Message(tag, body)) => return Next::Message(tag, body),
                Ok(Heard::Error(bytes)) => self.errors.extend(bytes),
                Ok(Heard::Closed) | Err(RecvTimeoutError::Disconnected) => return Next::Closed,
                Err(RecvTimeoutError::Timeout) => return Next::TimedOut,
            }
        }
    }

    /// The next message with this tag, past any other.
    fn wait_for(&mut self, tag: u32, limit: Duration) -> Next {
        let deadline = Instant::now() + limit;
        // R2 exception: ends at the deadline at the latest, since `next` does.
        loop {
            match self.next(deadline) {
                Next::Message(found, _) if found != tag => {}
                answer @ (Next::Message(..) | Next::Closed | Next::TimedOut) => return answer,
            }
        }
    }

    /// Runs one test. None when it passed.
    fn run(&mut self, test: Test) -> Option<End> {
        if !self.ask(ASK_RUN, &test.index.to_le_bytes()) {
            return Some(self.crashed());
        }
        match self.wait_for(SAYS_RESULT, test.limit) {
            Next::Message(_, body) => match passed(&body, test.index) {
                Some(true) => None,
                Some(false) => Some(End::Failed),
                None => Some(End::NotRun("its answer makes no sense".to_owned())),
            },
            Next::Closed => Some(self.crashed()),
            Next::TimedOut => Some(End::TimedOut),
        }
    }

    /// Why it stopped answering: a test crashed, or something from outside stopped it.
    fn crashed(&mut self) -> End {
        match self.wait_for_exit() {
            Some(status) => match super::direct::end_of(status) {
                End::Passed => End::Failed, // A test that ends the process hasn't passed.
                end @ (End::Failed | End::TimedOut | End::NotRun(_)) => end,
            },
            None => End::Failed,
        }
    }

    fn wait_for_exit(&mut self) -> Option<std::process::ExitStatus> {
        const INTERVAL: Duration = Duration::from_millis(1);
        let deadline = Instant::now() + EXIT_MAX;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = crate::process::poll(&mut self.child) {
                self.has_exited = true;
                return Some(status);
            }
            std::thread::sleep(INTERVAL);
        }
        None
    }

    /// Asks it to exit, so that what it wrote is all there, and returns that.
    fn finish(mut self) -> String {
        if self.ask(ASK_EXIT, &[]) {
            while let Next::Message(..) = self.next(Instant::now() + EXIT_MAX) {}
            // Standard error can close after standard output.
            while let Ok(Heard::Error(bytes)) = self.heard.recv_timeout(EXIT_MAX) {
                self.errors.extend(bytes);
            }
        }
        String::from_utf8_lossy(&std::mem::take(&mut self.errors)).into_owned()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Whatever it would still do, the answer is known. One that has exited has given up
        // its number, which could be another's by now.
        if !self.has_exited {
            crate::process::kill_group(&mut self.child);
        }
    }
}

fn read_errors(mut stream: impl Read, sender: &Sender<Heard>) {
    let mut chunk = vec![0; CHUNK_BYTES];
    while let Ok(length) = stream.read(&mut chunk) {
        if length == 0 || sender.send(Heard::Error(chunk[..length].to_vec())).is_err() {
            return;
        }
    }
}

fn read_messages(mut stream: impl Read, sender: &Sender<Heard>) {
    while let Some((tag, body)) = read_message(&mut stream) {
        if sender.send(Heard::Message(tag, body)).is_err() {
            return;
        }
    }
    if sender.send(Heard::Closed).is_err() {
        // Nobody is listening any more.
    }
}

fn read_message(stream: &mut impl Read) -> Option<(u32, Vec<u8>)> {
    let mut header = [0; HEADER_BYTES];
    stream.read_exact(&mut header).ok()?;
    let length = usize::try_from(number(&header, 4)?).ok()?;
    if length > BODY_BYTES_MAX {
        return None;
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    Some((number(&header, 0)?, body))
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Whether a result says the test passed, by the build's own rule: a leak or a logged error
/// fails it, and a skipped test doesn't. None when it isn't a result for this test.
fn passed(body: &[u8], index: u32) -> Option<bool> {
    const STATUS_MASK: u64 = 0b11;
    const FAILED: u64 = 1;
    const STATUS_MAX: u64 = 2;
    /// Past the status and the flag for fuzz tests: the logged errors, then the leaks.
    const COUNTS_SHIFT: u32 = 3;
    if body.len() != 12 || number(body, 0)? != index {
        return None;
    }
    let flags = u64::from(number(body, 4)?) | (u64::from(number(body, 8)?) << 32);
    let status = flags & STATUS_MASK;
    (status <= STATUS_MAX).then_some(status != FAILED && flags >> COUNTS_SHIFT == 0)
}

/// The names of the binary's tests, in its order, when it answers as Zig's own runner does.
pub fn names(command: &mut Command) -> Option<Vec<String>> {
    let mut session = Session::start(command, false).ok()?;
    if !session.ask(ASK_TESTS, &[]) {
        return None;
    }
    let Next::Message(_, body) = session.wait_for(SAYS_TESTS, START_MAX) else {
        return None;
    };
    names_of(&body)
}

/// The test names in a `std.zig.Server.TestMetadata` message: its two lengths, then where
/// each name starts in the strings, then each expected panic message's place, then the
/// strings, each ending in a zero byte.
fn names_of(body: &[u8]) -> Option<Vec<String>> {
    let strings_length = usize::try_from(number(body, 0)?).ok()?;
    let count = usize::try_from(number(body, 4)?).ok()?;
    let strings_start = HEADER_BYTES.checked_add(count.checked_mul(8)?)?;
    if body.len() != strings_start.checked_add(strings_length)? {
        return None;
    }
    let strings = &body[strings_start..];
    (0..count)
        .map(|index| {
            let start = usize::try_from(number(body, HEADER_BYTES + index * 4)?).ok()?;
            let rest = strings.get(start..)?;
            let end = rest.iter().position(|&byte| byte == 0)?;
            Some(String::from_utf8_lossy(&rest[..end]).into_owned())
        })
        .collect()
}

/// Runs one test in a process of its own. Returns how long it took and what it printed, or
/// None when it doesn't pass alone.
pub fn alone(command: &mut Command, test: Test) -> Option<(Duration, String)> {
    let mut session = Session::start(command, true).ok()?;
    // The first answer waits for the process to start, which isn't the test's time.
    if !session.ask(ASK_TESTS, &[])
        || !matches!(session.wait_for(SAYS_TESTS, START_MAX), Next::Message(..))
    {
        return None;
    }
    let started = Instant::now();
    if session.run(test).is_some() {
        return None;
    }
    let elapsed = started.elapsed();
    Some((elapsed, session.finish()))
}

/// Runs the tests in turn in one process, up to the first that doesn't pass.
pub fn run(command: &mut Command, tests: &[Test]) -> End {
    assert_ne!(tests, [], "nothing to run says nothing");
    let mut session = match Session::start(command, false) {
        Ok(session) => session,
        Err(error) => return End::NotRun(error.to_string()),
    };
    // Its first answer waits for the process to start, which isn't the first test's time.
    if session.ask(ASK_TESTS, &[]) {
        match session.wait_for(SAYS_TESTS, START_MAX) {
            Next::Message(..) => {}
            Next::Closed => return session.crashed(),
            Next::TimedOut => return End::NotRun("it doesn't start".to_owned()),
        }
    }
    for &test in tests {
        if let Some(end) = session.run(test) {
            return end;
        }
    }
    End::Passed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(index: u32, flags: u64) -> Vec<u8> {
        let mut body = index.to_le_bytes().to_vec();
        body.extend(flags.to_le_bytes());
        body
    }

    /// The build's rule: a failure, a leak or a logged error isn't a pass; a skip is.
    #[test]
    fn results_are_read_as_the_build_does() {
        assert_eq!(passed(&result(3, 0), 3), Some(true));
        assert_eq!(passed(&result(3, 2), 3), Some(true), "skipped");
        assert_eq!(passed(&result(3, 0b100), 3), Some(true), "a fuzz test");
        assert_eq!(passed(&result(3, 1), 3), Some(false));
        assert_eq!(passed(&result(3, 1 << 3), 3), Some(false), "logged");
        assert_eq!(passed(&result(3, 1 << 33), 3), Some(false), "leaked");
        assert_eq!(passed(&result(4, 0), 3), None);
        assert_eq!(passed(&[0; 5], 0), None);
    }

    /// Against Zig's own runner: tests are chosen by number, a crash, a hang and a failure are
    /// told apart, and one that isn't asked for doesn't run.
    #[test]
    fn chosen_tests_of_a_real_binary_run() {
        const SOURCE: &str = "\
const std = @import(\"std\");
test \"passes\" {}
test \"fails\" { return error.Wrong; }
test \"crashes\" { @panic(\"on purpose\"); }
test \"hangs\" { while (true) std.mem.doNotOptimizeAway(1); }
test \"leaks\" { _ = try std.testing.allocator.create(u32); }
";
        let dir = crate::testing::TempDir::new("session");
        dir.write("a.zig", SOURCE);
        let built = Command::new("zig")
            .args(["test", "a.zig", "--test-no-exec", "-femit-bin=tests"])
            .current_dir(dir.path())
            .env("ZIG_LOCAL_CACHE_DIR", dir.path().join("cache"))
            .output();
        let Ok(built) = built else {
            eprintln!("zig isn't installed; skipping");
            return;
        };
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let command = || Command::new(dir.path().join("tests"));
        let names = names(&mut command()).expect("Zig's runner lists its tests");
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "a.test.passes",
                "a.test.fails",
                "a.test.crashes",
                "a.test.hangs",
                "a.test.leaks"
            ]
        );
        let test = |index| Test {
            index,
            limit: Duration::from_secs(1),
        };
        assert!(alone(&mut command(), test(0)).is_some());
        assert!(alone(&mut command(), test(1)).is_none());
        assert_eq!(run(&mut command(), &[test(0)]), End::Passed);
        assert_eq!(run(&mut command(), &[test(0), test(1)]), End::Failed);
        assert_eq!(run(&mut command(), &[test(2)]), End::Failed);
        assert_eq!(run(&mut command(), &[test(0), test(3)]), End::TimedOut);
        assert_eq!(run(&mut command(), &[test(4)]), End::Failed);
    }

    /// What isn't a Zig test binary has no tests to choose from.
    #[cfg(unix)]
    #[test]
    fn another_program_has_no_count() {
        assert_eq!(names(&mut Command::new("true")), None);
        assert_eq!(names(Command::new("echo").arg("hello there, all")), None);
    }

    /// The metadata's lengths must agree with its body, and each name must be in its strings.
    #[test]
    fn names_are_read_from_the_metadata() {
        let mut body = 7_u32.to_le_bytes().to_vec(); // "\0ab\0c\0" and one more byte.
        body.extend(2_u32.to_le_bytes());
        for place in [1_u32, 4, 0, 0] {
            body.extend(place.to_le_bytes());
        }
        body.extend(b"\0ab\0c\0\0");
        assert_eq!(names_of(&body), Some(vec!["ab".to_owned(), "c".to_owned()]));
        assert_eq!(names_of(&body[..body.len() - 1]), None, "too short");
        let mut wrong = body.clone();
        wrong[HEADER_BYTES] = 40;
        assert_eq!(names_of(&wrong), None, "a name outside the strings");
    }
}
