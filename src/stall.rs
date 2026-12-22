//! What a step that has gone quiet is doing: what its last output says, and, before it is
//! stopped, which of its processes were there and where each was in its code. A step that is
//! stopped for silence would otherwise leave nothing to say why.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::report::append;
use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How much of a log's end is read to say what a step is doing.
const TAIL_BYTES: u64 = 8 * 1024;
/// The most that text can be, where each byte that isn't UTF-8 became a character of three.
const TAIL_LENGTH_MAX: usize = 3 * 8 * 1024;
/// The longest line of a step's output that a progress line repeats, in characters.
const LINE_LENGTH_MAX: usize = 100;
/// The processes whose stacks are taken: the last in the family, which do the work.
const SAMPLED_MAX: usize = 3;
/// Processes named in the report; the record has them all.
const SHOWN_MAX: usize = 12;
/// How long taking one stack may last, and how often that is looked at.
const SAMPLE_LIMIT: Duration = Duration::from_secs(15);
const SAMPLE_POLL: Duration = Duration::from_millis(50);

/// What a step's last output says it was at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    /// Another cargo command has the build folder.
    Waiting,
    Compiling,
    Testing,
    Unknown,
}

impl Doing {
    /// For a progress line, after how long the step has been quiet; and for a step that was
    /// stopped, what is probably wrong.
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            Doing::Waiting => (
                "waiting for cargo's lock, which another cargo command has",
                "it was waiting for cargo's lock: another cargo command, such as an editor's or \
                 another terminal's, is using the same build folder. Let that end, then run this \
                 again",
            ),
            Doing::Compiling => (
                "compiling",
                "it was compiling: a crate or its build script is stuck, or needs longer",
            ),
            Doing::Testing => (
                "running tests",
                "it was running tests: one is probably hung",
            ),
            Doing::Unknown => ("it doesn't say at what", "it is probably hung"),
        }
    }
}

/// The end of a log, or nothing when it can't be read: then there is nothing to go by.
pub fn tail(log: &Path) -> String {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(log)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(TAIL_BYTES)))?;
        let mut bytes = Vec::new();
        file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read().ok();
    let is_short = |found: &Vec<u8>| u64::try_from(found.len()).is_ok_and(|n| n <= TAIL_BYTES);
    assert!(bytes.as_ref().is_none_or(is_short));
    let text = bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    assert!(!log.as_os_str().is_empty(), "a log is a file");
    text.unwrap_or_default()
}

/// What the last line that tells says.
pub fn doing(tail: &str) -> Doing {
    assert!(
        tail.len() <= TAIL_LENGTH_MAX,
        "only a log's end is looked at"
    );
    let found = tail.lines().rev().find_map(line_says);
    assert_ne!(
        found,
        Some(Doing::Unknown),
        "a line that says nothing is passed over"
    );
    found.unwrap_or(Doing::Unknown)
}

fn line_says(line: &str) -> Option<Doing> {
    let line = line.trim_start();
    if line.starts_with("Blocking waiting for file lock") {
        return Some(Doing::Waiting);
    }
    let first = line.split_whitespace().next()?;
    assert!(!line.contains('\n'), "it is one line");
    assert!(!first.is_empty(), "a word has letters");
    match first {
        "Compiling" | "Checking" | "Building" | "Downloading" | "Downloaded" | "Updating"
        | "Locking" => Some(Doing::Compiling),
        "Running" | "Doc-tests" | "running" | "test" | "Starting" | "Nextest" | "PASS" | "FAIL"
        | "SLOW" | "TIMEOUT" => Some(Doing::Testing),
        _ => None,
    }
}

/// The last line that a person could read, cut to fit. None when there is none. Cargo's messages
/// for programs are JSON, and are left out.
pub fn last_line(tail: &str) -> Option<String> {
    let mut lines = tail.lines().rev().map(str::trim);
    let line =
        lines.find(|line| line.chars().any(char::is_alphanumeric) && !line.starts_with('{'))?;
    let mut shown: String = line.chars().take(LINE_LENGTH_MAX).collect();
    if shown.len() < line.len() {
        shown.push('…');
    }
    assert!(!shown.is_empty(), "it has a letter or a digit");
    assert!(
        shown.chars().count() <= LINE_LENGTH_MAX + 1,
        "it is cut to fit"
    );
    Some(shown)
}

/// Where the record of what was stopped goes, beside the step's log.
pub fn record_path(log: &Path) -> PathBuf {
    let path = log.with_extension("stuck.txt");
    assert_ne!(path, log, "the log stays");
    assert_eq!(path.parent(), log.parent(), "they are beside each other");
    path
}

/// Removes an earlier run's record, so that one is there only if this run was stopped.
pub fn forget(log: &Path) {
    assert!(log.file_name().is_some(), "a log is a file");
    match std::fs::remove_file(record_path(log)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("guardian: {}: {error}", record_path(log).display());
        }
        Ok(()) | Err(_) => {}
    }
}

/// One process, as `ps` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    number: u32,
    parent: u32,
    /// Its line, for the record.
    line: String,
}

/// Every process that `leader` started, and those that they did. nextest gives each test a group
/// of its own, so stopping nextest's group leaves its tests running.
pub fn under(leader: u32) -> Vec<u32> {
    assert!(leader > 0, "a process has a number");
    let family = family(&processes(), leader);
    let numbers = family.iter().map(|one| one.number);
    let under: Vec<u32> = numbers.filter(|&number| number != leader).collect();
    assert!(
        !under.contains(&std::process::id()),
        "guardian is above them"
    );
    assert!(!under.contains(&leader));
    under
}

/// Writes down the processes that `leader` started, itself included, and the stacks of those
/// at the end of the line, while they are still there.
pub fn record(leader: u32, log: &Path) {
    assert!(leader > 0, "a process has a number");
    assert!(log.file_name().is_some(), "a log is a file");
    let family = family(&processes(), leader);
    assert!(family.iter().all(|one| !one.line.is_empty()));
    let mut text = String::from(
        "What was there when the step was stopped for silence. A process that has used little of \
         its time was waiting for something.\n    PID  PARENT  ELAPSED  CPU TIME  COMMAND\n",
    );
    for process in &family {
        append(&mut text, format_args!("{}\n", process.line));
    }
    for (index, number) in last_of(&family).into_iter().take(SAMPLED_MAX).enumerate() {
        let stacks = log.with_extension(format!("stuck-{}.txt", index + 1));
        if sample(number, &stacks) {
            append(
                &mut text,
                format_args!("stacks of {number}: {}\n", stacks.display()),
            );
        }
    }
    let path = record_path(log);
    if let Err(error) = std::fs::write(&path, text) {
        eprintln!("guardian: {}: {error}", path.display());
    }
}

/// The record's lines for the report, and where it is. Nothing when the step left none.
pub fn recorded(log: &Path) -> String {
    let path = record_path(log);
    assert!(path.file_name().is_some(), "a record is a file");
    let Ok(record) = std::fs::read_to_string(&path) else {
        return String::new();
    };
    let mut text =
        String::from("    what was running (PID, parent, elapsed, CPU time, command):\n");
    let lines = record.lines().map(str::trim_start);
    let listed = lines.filter(|line| line.starts_with(|c: char| c.is_ascii_digit()));
    for line in listed.take(SHOWN_MAX) {
        let line: String = line.trim().chars().take(LINE_LENGTH_MAX * 2).collect();
        append(&mut text, format_args!("      {line}\n"));
    }
    append(
        &mut text,
        format_args!("    all of it, with stacks: {}\n", path.display()),
    );
    assert!(text.ends_with('\n'));
    text
}

/// Every process there is.
fn processes() -> Vec<Process> {
    let mut command = Command::new("ps");
    command.args(["-axww", "-o", "pid=,ppid=,etime=,time=,command="]);
    assert_eq!(command.get_args().count(), 3);
    match crate::process::output(&mut command) {
        Ok(output) => parsed(&String::from_utf8_lossy(&output.stdout)),
        Err(error) => {
            eprintln!("guardian: ps: {error}");
            Vec::new()
        }
    }
}

fn parsed(listed: &str) -> Vec<Process> {
    let process = |line: &str| {
        let mut words = line.split_whitespace();
        Some(Process {
            number: words.next()?.parse().ok()?,
            parent: words.next()?.parse().ok()?,
            line: line.trim_end().to_owned(),
        })
    };
    let found: Vec<Process> = listed.lines().filter_map(process).collect();
    assert!(found.len() <= listed.lines().count());
    assert!(found.iter().all(|one| !one.line.contains('\n')));
    found
}

/// `leader` and everything under it. By parent, not by group: nextest gives each test a group
/// of its own.
fn family(all: &[Process], leader: u32) -> Vec<Process> {
    assert!(leader > 0, "a process has a number");
    let mut numbers = BTreeSet::from([leader]);
    // Each round finds one more generation, so there are fewer rounds than processes.
    for _ in 0..all.len() {
        let before = numbers.len();
        let children = all.iter().filter(|one| numbers.contains(&one.parent));
        let children: Vec<u32> = children.map(|one| one.number).collect();
        numbers.extend(children);
        if numbers.len() == before {
            break;
        }
    }
    let family = all.iter().filter(|one| numbers.contains(&one.number));
    let family: Vec<Process> = family.cloned().collect();
    assert!(family.len() <= numbers.len());
    assert!(family.len() <= all.len());
    family
}

/// Those that started none of the others.
fn last_of(family: &[Process]) -> Vec<u32> {
    let parents: BTreeSet<u32> = family.iter().map(|one| one.parent).collect();
    let last = family.iter().map(|one| one.number);
    let last: Vec<u32> = last.filter(|number| !parents.contains(number)).collect();
    assert!(family.is_empty() || !last.is_empty(), "a family ends");
    assert!(last.len() <= family.len());
    last
}

/// Has macOS write what each thread of a process is at. Elsewhere there is no such tool that
/// is always there.
fn sample(number: u32, to: &Path) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    assert!(number > 0, "a process has a number");
    let mut command = Command::new("/usr/bin/sample");
    command
        .args([&number.to_string(), "1", "-mayDie", "-file"])
        .arg(to)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = crate::process::spawn(&mut command) else {
        return false;
    };
    assert!(to.parent().is_some_and(Path::is_dir), "the log's folder");
    let polls = SAMPLE_LIMIT.as_millis() / SAMPLE_POLL.as_millis();
    assert!(polls > 0, "it is looked at");
    for _ in 0..polls {
        match crate::process::poll(&mut child) {
            Ok(None) => std::thread::sleep(SAMPLE_POLL),
            Ok(Some(status)) => return status.success(),
            Err(_) => break,
        }
    }
    crate::process::kill_group(&mut child);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The last line that tells decides, whatever came before it or says nothing after it.
    #[test]
    fn the_last_output_says_what_a_step_is_at() {
        let lock = "   Compiling a v0.1.0\n    Blocking waiting for file lock on build directory\n";
        assert_eq!(doing(lock), Doing::Waiting);
        assert_eq!(
            doing("   Compiling a v0.1.0\nwarning: b\n"),
            Doing::Compiling
        );
        let tests = "    Finished `test` profile\n        SLOW [> 60.000s] (---) a it::hangs\n";
        assert_eq!(doing(tests), Doing::Testing);
        assert_eq!(
            doing("test a::b has been running for over 60 seconds\n"),
            Doing::Testing
        );
        assert_eq!(doing(""), Doing::Unknown);
        assert!(Doing::Waiting.words().1.contains("another cargo command"));
        assert!(Doing::Testing.words().1.contains("probably hung"));
    }

    /// A progress line repeats words, not rules, JSON or a whole screen of text.
    #[test]
    fn the_last_line_is_one_a_person_can_read() {
        let output = "   Compiling a v0.1.0\n{\"reason\":\"x\"}\n────\n\n";
        assert_eq!(last_line(output).as_deref(), Some("Compiling a v0.1.0"));
        assert_eq!(last_line("\n"), None);
        let long = last_line(&"é".repeat(300)).expect("it has letters");
        assert_eq!(long.chars().count(), LINE_LENGTH_MAX + 1);
    }

    /// A family is found through its parents, and the last of it are those that do the work.
    #[test]
    fn a_family_is_followed_down() {
        let listed = "    1     0 10:00 0:01.00 launchd\n\
                      \x20  20     1 05:00 0:00.10 cargo nextest\n\
                      \x20  21    20 04:00 0:00.00 a-1 --exact b\n\
                      \x20  30     1 01:00 0:09.00 other\nx\n";
        let all = parsed(listed);
        assert_eq!(all.len(), 4);
        let family = family(&all, 20);
        let numbers: Vec<u32> = family.iter().map(|one| one.number).collect();
        assert_eq!(numbers, [20, 21]);
        assert_eq!(last_of(&family), [21]);
        assert!(family[1].line.ends_with("a-1 --exact b"));
    }
}
