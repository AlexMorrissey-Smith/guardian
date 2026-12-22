//! What a long command is doing, for whoever waits for it: each step's name and time, a line
//! every ten seconds while mutants run, and the same in `.guardian/progress.txt` for another
//! process to read. It also sees to an orderly end when guardian is asked to stop.
//!
//! S13 exception: progress goes to standard error, which isn't buffered, so it shows at once
//! in a file or a pipe too.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::report::append;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub const FILE: &str = ".guardian/progress.txt";
/// How often a line is printed while mutants run.
const LINE_INTERVAL: Duration = Duration::from_secs(10);
/// How often the file is written.
const FILE_INTERVAL: Duration = Duration::from_secs(2);
/// How often a signal is looked for.
const SIGNAL_INTERVAL: Duration = Duration::from_millis(50);

/// What became of a mutant, for the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Caught,
    TimedOut,
    NoCompile,
    Survived,
}

/// Mutation testing under way.
#[derive(Debug)]
struct Mutation {
    started: Instant,
    phase: String,
    phase_started: Instant,
    /// The phase's work, in seconds of testing or in mutants; 0 when it can't be told.
    work: f64,
    work_done: f64,
    /// A guess at the seconds that later phases take.
    later: f64,
    total: usize,
    reused: usize,
    caught: usize,
    timed_out: usize,
    no_compile: usize,
    survivors: Vec<String>,
}

/// The project a partial report is for, and what its first lines say.
#[derive(Debug, Clone)]
pub struct Partial {
    pub path: PathBuf,
    pub header: String,
    /// The steps that have finished, as the whole report would have them, in its order. Four
    /// lines of steps go on beside each other.
    pub steps: [String; 4],
}

#[derive(Debug)]
struct State {
    /// Where `.guardian` is. None when nothing long is running.
    root: Option<PathBuf>,
    started: Instant,
    /// Those under way: fuzzing goes on beside the others.
    steps: Vec<(String, Instant)>,
    mutation: Option<Mutation>,
    partial: Option<Partial>,
    /// Folders to remove when stopped.
    copies: Option<PathBuf>,
    last_line: Instant,
}

// R6 exception: a signal can stop guardian at any point, and needs what to report and clean up.
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Changes the state, when a command that keeps one is running.
fn change(with: impl FnOnce(&mut State)) {
    if let Some(state) = state().as_mut() {
        with(state);
    }
}

/// One long command, until it is dropped.
#[derive(Debug)]
pub struct Watch {
    root: PathBuf,
    _run: crate::process::Run,
}

impl Watch {
    /// Starts watching: signals are caught from here on, and what a killed run left is stopped.
    pub fn begin(root: &Path) -> Result<Watch, String> {
        let run = crate::process::Run::begin(root)?;
        let now = Instant::now();
        *state() = Some(State {
            root: Some(root.to_path_buf()),
            started: now,
            steps: Vec::new(),
            mutation: None,
            partial: None,
            copies: None,
            last_line: now,
        });
        crate::process::catch_signals();
        std::thread::spawn(watch);
        Ok(Watch {
            root: root.to_path_buf(),
            _run: run,
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let last = state().take().map(|mut state| {
            state.steps.clear();
            state.text("finished")
        });
        if let Some(text) = last {
            write(&self.root, &text);
        }
    }
}

/// Looks for signals, and reports, until the command is over.
fn watch() {
    let mut last_file: Option<Instant> = None;
    // R2 exception: ends when the command does, which takes the state away.
    loop {
        if let Some(signal) = crate::process::signal() {
            interrupted(signal);
        }
        {
            let mut held = state();
            let Some(state) = held.as_mut() else {
                return;
            };
            if state.mutation.is_some() && state.last_line.elapsed() >= LINE_INTERVAL {
                state.print_line();
            }
            if last_file.is_none_or(|last| last.elapsed() >= FILE_INTERVAL) {
                last_file = Some(Instant::now());
                state.write("running");
            }
        }
        std::thread::sleep(SIGNAL_INTERVAL);
    }
}

/// Stops everything, says how far it got, and ends guardian as the signal would have.
fn interrupted(signal: i32) -> ! {
    crate::process::stop_all();
    if let Some(state) = state().as_ref() {
        eprintln!("guardian: stopped by signal {signal}; INCOMPLETE");
        if let Some(mutation) = &state.mutation {
            eprintln!("guardian: {}", mutation.line());
        }
        state.write("INCOMPLETE");
        if let Some(partial) = &state.partial {
            let text = state.partial_report(partial);
            if let Err(error) = crate::mutate::replace(&partial.path, &text) {
                eprintln!("guardian: {}: {error}", partial.path.display());
            }
        }
        if let Some(copies) = &state.copies {
            crate::mutate::remove_directory(copies);
        }
        if let Some(root) = &state.root {
            crate::process::forget_run(root);
        }
    }
    std::process::exit(128 + signal);
}

impl State {
    fn text(&self, status: &str) -> String {
        let mut text = format!(
            "status: {status}\nprocess: {}\nelapsed: {}\n",
            std::process::id(),
            shown(self.started.elapsed())
        );
        for (name, started) in &self.steps {
            append(
                &mut text,
                format_args!("step: {name}, {}\n", shown(started.elapsed())),
            );
        }
        if let Some(mutation) = &self.mutation {
            append(&mut text, format_args!("{}\n", mutation.line()));
            for survivor in &mutation.survivors {
                append(&mut text, format_args!("survived: {survivor}\n"));
            }
        }
        text
    }

    fn write(&self, status: &str) {
        if let Some(root) = &self.root {
            write(root, &self.text(status));
        }
    }

    fn print_line(&mut self) {
        self.last_line = Instant::now();
        if let Some(mutation) = &self.mutation {
            eprintln!("guardian: {}", mutation.line());
        }
    }

    /// The report of a run that was stopped. Only `result: pass` is a pass.
    fn partial_report(&self, partial: &Partial) -> String {
        let mut text = format!(
            "{}result: INCOMPLETE\n{}",
            partial.header,
            partial.steps.concat()
        );
        for (name, _) in &self.steps {
            append(
                &mut text,
                format_args!("{name}: INCOMPLETE: stopped before it ended\n"),
            );
        }
        if let Some(mutation) = &self.mutation {
            append(&mut text, format_args!("  {}\n", mutation.line()));
            for survivor in &mutation.survivors {
                append(&mut text, format_args!("  survived so far: {survivor}\n"));
            }
        }
        text
    }
}

fn write(root: &Path, text: &str) {
    let path = root.join(FILE);
    if let Err(error) = crate::mutate::replace(&path, text) {
        eprintln!("guardian: {}: {error}", path.display());
    }
}

impl Mutation {
    fn done(&self) -> usize {
        self.caught + self.timed_out + self.no_compile + self.survivors.len()
    }

    fn line(&self) -> String {
        let mut line = format!(
            "mutate: {} / {} done, {} caught, {} survived, {} timed out",
            self.done(),
            self.total,
            self.caught + self.timed_out,
            self.survivors.len(),
            self.timed_out,
        );
        if self.no_compile > 0 {
            append(
                &mut line,
                format_args!(", {} did not compile", self.no_compile),
            );
        }
        if self.reused > 0 {
            append(
                &mut line,
                format_args!(", {} kept from before", self.reused),
            );
        }
        append(
            &mut line,
            format_args!(
                "; {} elapsed; {}",
                shown(self.started.elapsed()),
                self.phase
            ),
        );
        if let Some(left) = self.left() {
            append(&mut line, format_args!(", about {} left", shown(left)));
        }
        line
    }

    /// The time still needed, if the rest of this phase goes as fast as what is done.
    fn left(&self) -> Option<Duration> {
        if self.work <= 0.0 || self.work_done <= 0.0 {
            return None;
        }
        let rest = (self.work - self.work_done).max(0.0) / self.work_done;
        let later = Duration::from_secs_f64(self.later);
        Some(self.phase_started.elapsed().mul_f64(rest) + later)
    }
}

/// `1m05s`, or `3.2s` below ten seconds.
pub fn shown(time: Duration) -> String {
    let seconds = time.as_secs();
    if seconds < 10 {
        return format!("{:.1}s", time.as_secs_f64());
    }
    if seconds < 60 {
        return format!("{seconds}s");
    }
    format!("{}m{:02}s", seconds / 60, seconds % 60)
}

/// A step under way: it says when it starts, and when it ends and how long it took.
#[derive(Debug)]
pub struct Step {
    name: String,
    started: Instant,
}

impl Step {
    pub fn start(name: &str) -> Step {
        eprintln!("guardian: {name} started");
        let started = Instant::now();
        change(|state| {
            state.steps.push((name.to_owned(), started));
            state.write("running");
        });
        Step {
            name: name.to_owned(),
            started,
        }
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        eprintln!(
            "guardian: {} took {}",
            self.name,
            shown(self.started.elapsed())
        );
        change(|state| {
            let ended = state.steps.iter().position(|(name, _)| *name == self.name);
            if let Some(at) = ended {
                state.steps.remove(at);
            }
            if self.name == "mutate" {
                state.mutation = None;
            }
        });
    }
}

/// Where the report of a stopped run goes, and its first lines.
pub fn report_to(path: &Path, header: String) {
    change(|state| {
        state.partial = Some(Partial {
            path: path.to_path_buf(),
            header,
            steps: std::array::from_fn(|_| String::new()),
        });
    });
}

/// The steps of this line finished so far, for the report of a stopped run.
pub fn finished(line: usize, steps: &str) {
    change(|state| {
        if let Some(partial) = &mut state.partial {
            steps.clone_into(&mut partial.steps[line]);
        }
    });
}

/// The folder to remove if guardian is stopped now.
pub fn copies_in(folder: Option<PathBuf>) {
    change(|state| state.copies = folder);
}

/// Mutation testing starts, with this many mutants.
pub fn mutation(total: usize) {
    let now = Instant::now();
    change(|state| {
        state.last_line = now;
        state.mutation = Some(Mutation {
            started: now,
            phase: "starting".to_owned(),
            phase_started: now,
            work: 0.0,
            work_done: 0.0,
            later: 0.0,
            total,
            reused: 0,
            caught: 0,
            timed_out: 0,
            no_compile: 0,
            survivors: Vec::new(),
        });
    });
}

/// The next part of mutation testing, and how much work it is, if that is known.
pub fn phase(name: &str, work: f64) {
    change(|state| {
        if let Some(mutation) = &mut state.mutation {
            name.clone_into(&mut mutation.phase);
            mutation.phase_started = Instant::now();
            mutation.work = work;
            mutation.work_done = 0.0;
        }
        state.print_line();
    });
}

/// A guess at the seconds that the phases after this one take.
pub fn later(seconds: f64) {
    assert!(seconds.is_finite(), "{seconds}");
    assert!(seconds >= 0.0, "{seconds}");
    change(|state| {
        if let Some(mutation) = &mut state.mutation {
            mutation.later = seconds;
        }
    });
}

pub fn worked(work: f64) {
    change(|state| {
        if let Some(mutation) = &mut state.mutation {
            mutation.work_done += work;
        }
    });
}

/// A mutant's final result. A survivor is printed at once.
pub fn result(kind: Kind, shown: &str, is_reused: bool) {
    if kind == Kind::Survived {
        let from = if is_reused { " (kept from before)" } else { "" };
        eprintln!("guardian: SURVIVED {shown}{from}");
    }
    change(|state| {
        let Some(mutation) = &mut state.mutation else {
            return;
        };
        mutation.reused += usize::from(is_reused);
        match kind {
            Kind::Caught => mutation.caught += 1,
            Kind::TimedOut => mutation.timed_out += 1,
            Kind::NoCompile => mutation.no_compile += 1,
            Kind::Survived => mutation.survivors.push(shown.to_owned()),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mutation_of(total: usize) -> Mutation {
        let now = Instant::now();
        Mutation {
            started: now,
            phase: "running".to_owned(),
            phase_started: now.checked_sub(Duration::from_secs(60)).unwrap_or(now),
            work: 100.0,
            work_done: 25.0,
            later: 0.0,
            total,
            reused: 2,
            caught: 5,
            timed_out: 1,
            no_compile: 1,
            survivors: vec!["a.zig:1: `<` -> `<=`".to_owned()],
        }
    }

    /// The line has every count, and the time left follows from the work done.
    #[test]
    fn the_line_counts_every_result() {
        let mutation = mutation_of(20);
        let line = mutation.line();
        assert!(
            line.starts_with("mutate: 8 / 20 done, 6 caught, 1 survived, 1 timed out"),
            "{line}"
        );
        let left = mutation.left().expect("some work is done").as_secs();
        assert!((175..=185).contains(&left), "{left}");
    }

    /// A stopped run's report says so, and is never read as a pass.
    #[test]
    fn a_partial_report_is_no_pass() {
        let now = Instant::now();
        let state = State {
            root: None,
            started: now,
            steps: vec![("mutate".to_owned(), now)],
            mutation: Some(mutation_of(20)),
            partial: None,
            copies: None,
            last_line: now,
        };
        let text = state.partial_report(&Partial {
            path: PathBuf::new(),
            header: "commit: a\nfingerprint: b\nbase: c\n".to_owned(),
            steps: [
                "test-debug: pass\n".to_owned(),
                String::new(),
                String::new(),
                String::new(),
            ],
        });
        assert!(text.contains("result: INCOMPLETE\n"), "{text}");
        assert!(text.contains("survived so far: a.zig:1"), "{text}");
        assert!(!text.lines().any(|line| line == "result: pass"), "{text}");
    }

    #[test]
    fn times_are_short() {
        assert_eq!(shown(Duration::from_millis(3210)), "3.2s");
        assert_eq!(shown(Duration::from_secs(42)), "42s");
        assert_eq!(shown(Duration::from_secs(65)), "1m05s");
    }
}
