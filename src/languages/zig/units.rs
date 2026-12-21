//! The test binaries of a Zig build: how each is compiled, how it is run, and the files it is
//! made from. `zig build --verbose` prints every command it runs, so guardian compiles and runs
//! a binary exactly as the build does, without `zig build` in between.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::git::{FILES_MAX, Fingerprint, collect_files};
use crate::registry::Language;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What `zig build --verbose` puts before each command.
const MARK: &str = "info(verbose): ";
/// Makes a test binary talk to the build in place of the terminal.
pub const LISTEN: &str = "--listen=-";
const SEED: &str = "--seed=";
/// Compiler commands that only make files. Their failure is a compile error, so they notice a
/// mutant only by not compiling.
const MAKES_FILES: [&str; 5] = ["test", "build-exe", "build-lib", "build-obj", "translate-c"];
/// Programs the build asks about the system.
const ASKS_SYSTEM: [&str; 3] = ["pkg-config", "xcrun", "xcode-select"];
/// Options whose value is a folder that isn't a source.
const FOLDER_OPTIONS: [&str; 5] = [
    "--cache-dir",
    "--global-cache-dir",
    "--build-root",
    "--zig-lib-dir",
    "-iframework",
];
/// A command as the build runs it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Invocation {
    /// None for the build root.
    pub folder: Option<String>,
    /// What the build adds to its own environment.
    pub environment: Vec<(String, String)>,
    pub argv: Vec<String>,
}

impl Invocation {
    /// The last part of the program's path.
    pub fn name(&self) -> &str {
        base(&self.argv[0])
    }

    /// The same, for a copy of the build at `to`.
    #[must_use]
    pub fn moved(&self, from: &Path, to: &Path) -> Invocation {
        let (from, to) = (from.to_string_lossy(), to.to_string_lossy());
        let change = |text: &String| text.replace(&*from, &to);
        Invocation {
            folder: self.folder.as_ref().map(change),
            environment: self
                .environment
                .iter()
                .map(|(name, value)| (name.clone(), change(value)))
                .collect(),
            argv: self.argv.iter().map(change).collect(),
        }
    }

    /// With this seed, and reporting to the terminal: the runner then prints each test as it
    /// goes, so a failure is seen at once.
    #[must_use]
    pub fn direct(mut self, seed: u32) -> Invocation {
        self.argv.retain(|word| word != LISTEN);
        for word in &mut self.argv {
            if word.starts_with(SEED) {
                *word = format!("{SEED}{seed:#x}");
            }
        }
        self
    }

    /// As one line that [`parse`] reads back.
    fn line(&self) -> String {
        let mut line = String::new();
        if let Some(folder) = &self.folder {
            line = format!("cd {folder} && ");
        }
        for (name, value) in &self.environment {
            line.extend([name, "=", &quoted(value), " "]);
        }
        let words: Vec<String> = self.argv.iter().map(|word| quoted(word)).collect();
        line + &words.join(" ")
    }

    pub fn command(&self, place: &Path) -> std::process::Command {
        let folder = self.folder.as_ref().map_or_else(
            || place.to_path_buf(),
            |folder| place.join(folder), // An absolute folder stays as it is.
        );
        // A relative program is looked for from guardian's own folder, not the command's.
        let program = if self.argv[0].contains('/') {
            folder.join(&self.argv[0])
        } else {
            PathBuf::from(&self.argv[0])
        };
        let mut command = std::process::Command::new(program);
        command
            .args(&self.argv[1..])
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .current_dir(folder);
        command
    }
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// What a build ran, read from its output.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Log {
    /// The compiler's commands that make files.
    pub compiles: Vec<Invocation>,
    /// The test binaries it ran. One whose pass was cached isn't here.
    pub runs: Vec<Invocation>,
    /// Anything else, such as a linter, a script or a format check: only the build can run it.
    pub others: Vec<String>,
}

impl Log {
    pub fn read(output: &str) -> Log {
        let mut log = Log::default();
        let commands = output
            .lines()
            .filter_map(|line| line.split_once(MARK))
            .filter_map(|(_, command)| parse(command));
        for command in commands {
            let action = command.argv.get(1).map_or("", String::as_str);
            let is_zig = command.name() == "zig";
            if is_zig && MAKES_FILES.contains(&action) {
                push_new(&mut log.compiles, command);
            } else if command.argv.iter().any(|word| word == LISTEN) && !is_zig {
                push_new(&mut log.runs, command);
            } else if !ASKS_SYSTEM.contains(&command.name()) {
                push_new(&mut log.others, command.line());
            }
        }
        log
    }
}

fn push_new<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// The output without the commands `--verbose` added, for people to read.
pub fn without_commands(output: &str) -> String {
    output
        .lines()
        .filter(|line| !line.contains(MARK))
        .flat_map(|line| [line, "\n"])
        .collect()
}

/// The command with `--verbose`, when it is a `zig build`.
pub fn verbose(command: &[String]) -> Vec<String> {
    let mut command = command.to_vec();
    if is_build(&command) && !command.iter().any(|word| word == "--verbose") {
        command.insert(2, "--verbose".to_owned());
    }
    command
}

fn is_build(command: &[String]) -> bool {
    command.len() > 1 && base(&command[0]) == "zig" && command[1] == "build"
}

/// A command as Zig's `allocPrintCmd` writes it: `cd <folder> && NAME=value program words`,
/// with words quoted where a shell needs it.
fn parse(text: &str) -> Option<Invocation> {
    let (folder, rest) = match text.strip_prefix("cd ") {
        Some(rest) => {
            let (folder, rest) = rest.split_once(" && ")?;
            (Some(folder.to_owned()), rest)
        }
        None => (None, text),
    };
    let mut environment = Vec::new();
    let mut argv: Vec<String> = Vec::new();
    for (word, name_length) in words(rest)? {
        match name_length {
            Some(length) if argv.is_empty() => {
                environment.push((word[..length].to_owned(), word[length + 1..].to_owned()));
            }
            Some(_) | None => argv.push(word),
        }
    }
    (!argv.is_empty()).then_some(Invocation {
        folder,
        environment,
        argv,
    })
}

/// The words, each with how long the name before its first unquoted `=` is, if it has one.
fn words(text: &str) -> Option<Vec<(String, Option<usize>)>> {
    let mut words = Vec::new();
    let mut letters = text.bytes().peekable();
    while letters.peek().is_some() {
        let mut word: Vec<u8> = Vec::new();
        let mut name_length = None;
        let mut is_quoted = false;
        while let Some(letter) = letters.next() {
            match letter {
                b' ' if !is_quoted => break,
                b'"' => is_quoted = !is_quoted,
                b'\\' if is_quoted => word.push(escape(&mut letters)?),
                b'=' if !is_quoted && name_length.is_none() => {
                    name_length = Some(word.len());
                    word.push(letter);
                }
                _ => word.push(letter),
            }
        }
        if is_quoted {
            return None;
        }
        words.push((String::from_utf8(word).ok()?, name_length));
    }
    Some(words)
}

/// What follows a backslash: one letter, or three octal digits.
fn escape(letters: &mut impl Iterator<Item = u8>) -> Option<u8> {
    let letter = letters.next()?;
    Some(match letter {
        b'a' => 7,
        b'b' => 8,
        b't' => b'\t',
        b'n' => b'\n',
        b'v' => 11,
        b'f' => 12,
        b'r' => b'\r',
        b'E' => 27,
        b'0'..=b'3' => {
            let (second, third) = (letters.next()?, letters.next()?);
            let digit = |byte: u8| byte.checked_sub(b'0').filter(|&value| value < 8);
            digit(letter)? * 64 + digit(second)? * 8 + digit(third)?
        }
        other => other,
    })
}

fn quoted(word: &str) -> String {
    let is_plain = |letter: char| letter.is_ascii_alphanumeric() || "%+,-./:@_".contains(letter);
    if !word.is_empty() && word.chars().all(is_plain) {
        return word.to_owned();
    }
    let mut text = String::from("\"");
    for byte in word.bytes() {
        match byte {
            b'!' | b'"' | b'$' | b'\\' | b'`' => {
                text.push('\\');
                text.push(char::from(byte));
            }
            b' '..=b'~' => text.push(char::from(byte)),
            _ => text.extend(["\\", &format!("{byte:03o}")]),
        }
    }
    text.push('"');
    text
}

/// One thing the build compiles: a test binary, or a program it makes but doesn't test.
#[derive(Debug, Clone)]
pub struct Unit {
    pub name: String,
    /// The command that compiles it, from the build root.
    pub compile: Invocation,
    /// How its tests are run, with the binary's own path still to fill in as the first word.
    /// Empty for one that is only compiled.
    pub runs: Vec<Invocation>,
    /// Every file it is made from, relative to the build root. None when that can't be told.
    files: Option<BTreeSet<String>>,
    /// Whether its tests could draw numbers from the seed they are given.
    pub draws: bool,
    /// Of its command, its runs and the contents of its files.
    pub hash: String,
}

impl Unit {
    pub fn holds(&self, path: &str) -> bool {
        self.files.as_ref().is_none_or(|files| files.contains(path))
    }

    /// How much there is to compile: a lower layer's tests are made from fewer files.
    pub fn size(&self) -> usize {
        self.files.as_ref().map_or(FILES_MAX, BTreeSet::len)
    }

    /// The compile command that only checks the code.
    pub fn compile_only(&self) -> Invocation {
        let mut command = self.compile_to(Path::new(""));
        command.argv.pop();
        command.argv.push("-fno-emit-bin".to_owned());
        command
    }

    /// The compile command that writes the binary to `binary` and doesn't run it.
    pub fn compile_to(&self, binary: &Path) -> Invocation {
        let mut command = self.compile.clone();
        command.argv.retain(|word| word != LISTEN);
        if command.argv[1] == "test" {
            command.argv.push("--test-no-exec".to_owned());
        }
        command
            .argv
            .push(format!("-femit-bin={}", binary.display()));
        command
    }
}

/// The units of a build, and whether running them is all its test command does.
#[derive(Debug, Clone)]
pub struct Units {
    pub units: Vec<Unit>,
    /// What else the test command runs that could notice a mutant.
    pub others: Vec<String>,
}

impl Units {
    /// The root file of each module that the units are compiled from, as `-M<name>=<file>` or
    /// a bare file names it, by its path from the build root.
    pub fn module_roots(&self, build_root: &Path) -> BTreeSet<String> {
        let mut roots = BTreeSet::new();
        for unit in &self.units {
            let folder = unit.compile.folder.as_deref().unwrap_or("");
            for word in &unit.compile.argv[1..] {
                let file = word
                    .strip_prefix("-M")
                    .and_then(|named| named.split_once('=').map(|(_, file)| file))
                    .unwrap_or(word);
                if !is_zig(file) || file.starts_with('-') {
                    continue;
                }
                let path = Path::new(folder).join(file);
                let path = path.strip_prefix(build_root).unwrap_or(&path);
                let path = path.to_string_lossy().replace('\\', "/");
                roots.insert(path.trim_start_matches("./").to_owned());
            }
        }
        roots
    }

    /// The units whose files include this one.
    pub fn holding<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Unit> {
        self.units.iter().filter(move |unit| unit.holds(path))
    }

    /// Of everything a result that every unit agreed on depends on.
    pub fn hash_holding(&self, path: &str) -> String {
        hash_of(self.holding(path))
    }

    /// Of what a failure of the unit with this name depends on. None when there is no such unit.
    pub fn hash_named(&self, name: &str) -> Option<String> {
        let named: Vec<&Unit> = self.units.iter().filter(|unit| unit.name == name).collect();
        (!named.is_empty()).then(|| hash_of(named.into_iter()))
    }
}

fn hash_of<'a>(units: impl Iterator<Item = &'a Unit>) -> String {
    let mut hashes: Vec<&str> = units.map(|unit| unit.hash.as_str()).collect();
    hashes.sort_unstable();
    let mut fingerprint = Fingerprint::new();
    for hash in hashes {
        fingerprint.update(hash.as_bytes());
    }
    fingerprint.hex()
}

/// The units of `command` in `root`, from what it just ran (`log`) and what it has run before
/// with the same cache (`history`, from [`remember`]): it runs a test binary only when its pass
/// isn't cached. Fails with the reason when its tests can't be run without it.
pub fn units(
    root: &Path,
    command: &[String],
    log: &Log,
    history: &History,
) -> Result<Units, String> {
    if command.len() == 3 && base(&command[0]) == "zig" && command[1] == "test" {
        return Ok(Units {
            units: vec![unit(
                root,
                Invocation {
                    folder: None,
                    environment: Vec::new(),
                    argv: command.to_vec(),
                },
                vec![Invocation {
                    folder: None,
                    environment: Vec::new(),
                    argv: vec!["test".to_owned(), format!("{SEED}0")],
                }],
            )],
            others: Vec::new(),
        });
    }
    if !is_build(command) {
        return Err(format!(
            "`{}` is neither `zig build` nor `zig test <file>`",
            command.join(" ")
        ));
    }
    let mut found = Vec::new();
    for compile in &log.compiles {
        if compile.argv[1] == "translate-c" {
            continue; // Its output is a file of the units that use it.
        }
        let name = name_of(compile);
        let runs = history.runs.iter().filter(|run| run.name() == name);
        found.push(unit(root, compile.clone(), runs.cloned().collect()));
    }
    if !found.iter().any(|unit| !unit.runs.is_empty()) {
        return Err("`zig build --verbose` shows no test binary being run".to_owned());
    }
    let mut others = history.others.clone();
    // build.zig isn't mutated, but a file it imports can be, and then the build itself changes.
    others.extend(
        found
            .iter()
            .filter(|unit| unit.name == "configurer" && imports_sources(unit))
            .map(|_| "build.zig, which imports other files".to_owned()),
    );
    found.retain(|unit| unit.name != "configurer");
    Ok(Units {
        units: found,
        others,
    })
}

/// Whether the program that runs `build.zig` is made from project files beside it.
fn imports_sources(configurer: &Unit) -> bool {
    configurer.files.as_ref().is_none_or(|files| {
        files.iter().any(|file| {
            is_zig(file)
                && base(file) != "build.zig"
                && super::super::detect(file) == Some(Language::Zig)
                && !file.starts_with('/')
                && !file.starts_with("..")
        })
    })
}

/// The name the build gives what it compiles, which is also the binary's file name.
fn name_of(compile: &Invocation) -> String {
    let at = compile.argv.iter().position(|word| word == "--name");
    at.and_then(|at| compile.argv.get(at + 1))
        .cloned()
        .unwrap_or_else(|| "test".to_owned())
}

fn unit(root: &Path, compile: Invocation, runs: Vec<Invocation>) -> Unit {
    let files = files(root, &compile.argv);
    let mut fingerprint = Fingerprint::new();
    for run in std::iter::once(&compile).chain(&runs) {
        let words = run.moved(root, Path::new("{root}")).line();
        fingerprint.update(words.as_bytes());
    }
    let mut draws = files.is_none();
    match &files {
        Some(files) => {
            for file in files {
                let contents = std::fs::read(root.join(file)).unwrap_or_default();
                fingerprint.update(file.as_bytes());
                fingerprint.update(&contents);
                draws |= String::from_utf8_lossy(&contents).contains("random_seed");
            }
        }
        None => fingerprint.update(hash_folder(root).as_bytes()),
    }
    Unit {
        name: name_of(&compile),
        compile,
        runs,
        files,
        draws,
        hash: fingerprint.hex(),
    }
}

/// A hash of every file under `root` but build outputs and caches.
pub fn hash_folder(root: &Path) -> String {
    let mut fingerprint = Fingerprint::new();
    fingerprint.folder(root);
    fingerprint.hex()
}

/// Every file the compiler reads for this command, but Zig's own library: what the command
/// names, and what those Zig files name in a string, as `@import` and `@embedFile` need. None
/// when a file puts an embedded file's name together, which a reader can't follow.
fn files(root: &Path, argv: &[String]) -> Option<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    let mut pending = Vec::new();
    let mut is_value = false;
    for word in &argv[2..] {
        if std::mem::replace(&mut is_value, FOLDER_OPTIONS.contains(&word.as_str())) {
            continue;
        }
        let path = match word
            .strip_prefix("-M")
            .and_then(|rest| rest.split_once('='))
        {
            Some((_, path)) => path,
            None => word.strip_prefix("-I").unwrap_or(word),
        };
        if path.is_empty() || path.starts_with('-') || path.len() > 4096 {
            continue;
        }
        let full = root.join(path);
        if full.is_file() {
            pending.push(normalize(path));
        } else if full.is_dir() && full.starts_with(root) {
            collect_files(root, &full, &mut files);
        }
    }
    while let Some(file) = pending.pop() {
        if files.len() >= FILES_MAX {
            return None;
        }
        if !files.insert(file.clone()) || !is_zig(&file) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&file)) else {
            continue;
        };
        if joins_names(&text) {
            return None;
        }
        let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
        let library_root = file.starts_with('/') && folder.ends_with("/lib/zig/compiler");
        for name in strings(&text).filter(|_| !library_root) {
            let path = normalize(&format!("{folder}/{name}"));
            if !files.contains(&path) && root.join(&path).is_file() {
                pending.push(path);
            }
        }
    }
    Some(files)
}

pub fn is_zig(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|end| end == "zig")
}

/// Whether an `@embedFile` is given anything but one whole string.
fn joins_names(text: &str) -> bool {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| line.split("@embedFile(").skip(1))
        .any(|rest| {
            let is_one = rest
                .trim_start()
                .strip_prefix('"')
                .and_then(|rest| rest.split_once('"'))
                .is_some_and(|(_, after)| after.trim_start().starts_with([')', ',']));
            !is_one && !rest.trim().is_empty()
        })
}

/// What stands between quotes on each line and could be a file's name. Generous: a string that
/// names no file is dropped by the caller.
fn strings(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| line.split('"').skip(1))
        .filter(|name| !name.is_empty() && name.len() < 200 && name.contains('.'))
}

/// The path with `.` and inner `..` taken out. Leading `..` stay: they leave the build root.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let start = if path.starts_with('/') { "/" } else { "" };
    format!("{start}{}", parts.join("/"))
}

/// What a build has run with one cache. It is kept beside the cache, because a pass in the cache
/// stops the build from showing that run again.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct History {
    runs: Vec<Invocation>,
    others: Vec<String>,
}

impl History {
    /// Reads [`History::text`].
    pub fn parse(text: &str) -> History {
        let mut history = History::default();
        for line in text.lines() {
            if let Some(run) = line.strip_prefix("run ") {
                history.runs.extend(parse(run));
            } else if let Some(other) = line.strip_prefix("other ") {
                history.others.push(other.to_owned());
            }
        }
        history
    }

    pub fn text(&self) -> String {
        let runs = self.runs.iter().map(|run| format!("run {}\n", run.line()));
        let others = self.others.iter().map(|other| format!("other {other}\n"));
        runs.chain(others).collect()
    }

    /// Adds what a build just ran. The binary's folder and the seed differ each time, and
    /// aren't kept.
    pub fn add(&mut self, log: &Log) {
        for run in &log.runs {
            let mut run = run.clone().direct(0);
            let name = run.name().to_owned();
            run.argv[0] = name;
            push_new(&mut self.runs, run);
        }
        for other in &log.others {
            push_new(&mut self.others, other.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a command reads: the files it names, what those import, and the folders under the
    /// root, but not options, values or folders outside it.
    #[test]
    fn the_files_of_a_command_are_followed() {
        let dir = crate::testing::TempDir::new("unit-files");
        dir.write("p/src/a.zig", "const b = @import(\"b.zig\");\n");
        dir.write("p/src/b.zig", "const a = @import(\"a.zig\");\n");
        dir.write("p/src/notes.txt", "\"c.zig\"");
        dir.write("p/src/c.zig", "");
        dir.write("p/include/a.h", "");
        dir.write("other/b.h", "");
        let root = dir.path().join("p");
        let outside = dir.path().join("other").to_string_lossy().into_owned();
        let argv = [
            "zig",
            "test",
            "-Mroot=src/a.zig",
            "src/notes.txt",
            "-Iinclude",
            "-lc",
            "",
        ];
        let mut argv = argv.map(str::to_owned).to_vec();
        argv.push(outside);
        let found = files(&root, &argv).expect("no name is put together");
        let found: Vec<&str> = found.iter().map(String::as_str).collect();
        assert_eq!(
            found,
            ["include/a.h", "src/a.zig", "src/b.zig", "src/notes.txt"]
        );
    }

    const OUTPUT: &str = "\
info(verbose): /z/bin/zig build-exe --name configurer -Mroot=/z/lib/zig/compiler/configurer.zig \
-M@build=build.zig --listen=-
info(verbose): /z/bin/zig test -Odebug --dep core -Mroot=src/a.zig -Mcore=src/core.zig \
--cache-dir .zig-cache --name a --listen=-
info(verbose): pkg-config --list-all
info(verbose): cd /p/x && NAME=\"a b\" ./.zig-cache/o/12/a --cache-dir=./.zig-cache --seed=0x12 \
--listen=-
error: 'a.test.b' failed
";

    /// Compiles, runs and the rest are told apart, with folders, variables and quotes.
    #[test]
    fn verbose_output_is_read() {
        let log = Log::read(OUTPUT);
        assert_eq!(log.compiles.len(), 2);
        assert!(log.others.is_empty(), "{:?}", log.others);
        assert_eq!(log.runs.len(), 1);
        let run = log.runs[0].clone().direct(3);
        assert_eq!(run.folder.as_deref(), Some("/p/x"));
        assert_eq!(run.environment, [("NAME".to_owned(), "a b".to_owned())]);
        assert_eq!(
            run.argv,
            [
                "./.zig-cache/o/12/a",
                "--cache-dir=./.zig-cache",
                "--seed=0x3"
            ]
        );
        assert_eq!(parse(&run.line()), Some(run));
        assert_eq!(without_commands(OUTPUT), "error: 'a.test.b' failed\n");
    }

    /// A linter, a script or a format check is something only the build can run.
    #[test]
    fn other_commands_are_noticed() {
        let log = Log::read(
            "info(verbose): python3 tools/x.py\ninfo(verbose): /z/zig fmt --check src\n\
             info(verbose): .zig-cache/o/1/lint .\n",
        );
        assert_eq!(log.others.len(), 3, "{:?}", log.others);
        assert_eq!(log.runs, []);
    }

    #[test]
    fn words_round_trip_through_quotes() {
        for word in ["", "a b", "x=1", "q\"\\$`!", "é\n\t", "plain-1.2"] {
            let read = words(&quoted(word)).expect("what is written can be read");
            if word.is_empty() {
                continue; // An empty word has no letters to start it.
            }
            assert_eq!(read[0].0, word);
        }
        assert_eq!(words("\"open"), None);
    }

    /// A unit changes with a file it embeds or imports, and not with any other.
    #[test]
    fn units_hash_the_files_they_are_made_from() {
        let dir = crate::testing::TempDir::new("units");
        dir.write("src/a.zig", "const b = @import(\"b.zig\");\n");
        dir.write("src/b.zig", "const d = @embedFile(\"data.bin\");\n");
        dir.write("src/data.bin", "1");
        dir.write("src/core.zig", "");
        dir.write("src/other.zig", "");
        let mut log = Log::read(OUTPUT);
        log.compiles.remove(0);
        let mut history = History::default();
        history.add(&log);
        let history = History::parse(&history.text());
        let command = ["zig", "build", "test"].map(str::to_owned);
        let read = || units(dir.path(), &command, &log, &history).expect("it has a test binary");
        let before = read();
        assert_eq!(before.units.len(), 1);
        assert_eq!(before.units[0].runs.len(), 1);
        for path in ["src/a.zig", "src/b.zig", "src/core.zig", "src/data.bin"] {
            assert!(before.units[0].holds(path), "{path}");
        }
        assert!(!before.units[0].holds("src/other.zig"));
        dir.write("src/other.zig", "const x = 1;\n");
        assert_eq!(read().units[0].hash, before.units[0].hash);
        dir.write("src/data.bin", "2");
        assert_ne!(read().units[0].hash, before.units[0].hash);
        // A name that is put together could be any file's.
        dir.write("src/b.zig", "const d = @embedFile(\"data\" ++ end);\n");
        assert!(read().units[0].holds("src/other.zig"));
    }

    #[test]
    fn a_command_of_another_kind_has_no_units() {
        let command = ["make", "test"].map(str::to_owned);
        let reason = units(
            Path::new("/"),
            &command,
            &Log::default(),
            &History::default(),
        );
        assert!(reason.is_err());
    }
}
