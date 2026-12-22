//! `guardian reduce <file> <ID|unparsed|crash>`: the smallest part of a file that guardian still
//! says the same of. It turns a file that shows a bug in guardian, or in a grammar it reads
//! with, into a report of a few lines.
//!
//! What stands between braces is tried first, the longest first, then lines, then words: large
//! cuts first make every later try quicker.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::languages;
use crate::registry::{self, Language, Registry};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "usage: guardian reduce <file> <ID|unparsed|crash>";
/// Cuts tried in all. A parse takes about a millisecond, and a formatter ten.
const TRIES_MAX: u32 = 20_000;
/// Passes over the whole text. Each but the last makes it shorter.
const ROUNDS_MAX: u32 = 20;

/// What the smallest file must still show.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wanted {
    /// This finding.
    Finding(String),
    /// Code that the language's own formatter reads, and guardian's parser doesn't.
    Unparsed,
    /// A crash of guardian's lint.
    Crash,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    let [path, wanted] = arguments else {
        return Err(USAGE.to_owned());
    };
    let wanted = wanted_from(wanted).ok_or(USAGE)?;
    let language = languages::detect(path).ok_or("it is neither a Zig nor a Rust file")?;
    let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let scratch = Scratch::new(path)?;
    let mut keeps = |cut: &str| match &wanted {
        Wanted::Finding(id) => {
            let linted = languages::lint_waived(registry, language, path, cut);
            linted.unparsed.is_none() && linted.findings.iter().any(|found| found.id == id)
        }
        Wanted::Unparsed => is_unparsed(registry, language, cut) && is_valid(language, cut),
        Wanted::Crash => scratch.crashes(cut),
    };
    assert!(Path::new(path).is_file(), "it was just read");
    if !keeps(&text) {
        return Err(format!(
            "{path} doesn't show that, so there is nothing to keep"
        ));
    }
    let smallest = shrink(&text, &mut keeps);
    assert!(smallest.len() <= text.len());
    let count = |of: &str| of.lines().count();
    eprintln!("guardian: {} of {} line(s)", count(&smallest), count(&text));
    println!("{smallest}");
    Ok(ExitCode::SUCCESS)
}

fn wanted_from(argument: &str) -> Option<Wanted> {
    assert!(registry::interned("unparsed").is_none(), "no ID is a word");
    assert!(registry::interned("crash").is_none(), "no ID is a word");
    match argument {
        "unparsed" => Some(Wanted::Unparsed),
        "crash" => Some(Wanted::Crash),
        id => registry::interned(id).map(|id| Wanted::Finding(id.to_owned())),
    }
}

fn is_unparsed(registry: &Registry, language: Language, text: &str) -> bool {
    match language {
        Language::Zig => languages::zig::has_unparsed(text),
        Language::Rust => {
            let linted = languages::lint_waived(registry, language, "src/a.rs", text);
            assert!(linted.waived.len() <= text.len());
            linted.unparsed.is_some()
        }
    }
}

/// Whether the language's own formatter can read it.
fn is_valid(language: Language, text: &str) -> bool {
    let argv: &[&str] = match language {
        Language::Zig => &["zig", "fmt", "--stdin"],
        Language::Rust => &["rustfmt", "--edition", "2024"],
    };
    assert!(argv.len() > 1, "a formatter reads stdin when told to");
    let child = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    assert!(argv.iter().all(|word| !word.is_empty()));
    let Ok(mut child) = child else {
        return false;
    };
    // Dropping stdin closes it, which is where the formatter's input ends. One that stops
    // reading early says why in its exit status.
    let written = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(text.as_bytes()));
    assert!(written.is_some(), "it was piped");
    child.wait().is_ok_and(|status| status.success())
}

/// A file outside the project, to run guardian itself on.
struct Scratch {
    folder: PathBuf,
    file: PathBuf,
}

impl Scratch {
    fn new(path: &str) -> Result<Scratch, String> {
        let folder = std::env::temp_dir().join(format!("guardian-reduce-{}", std::process::id()));
        std::fs::create_dir_all(&folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
        let name = Path::new(path).file_name().ok_or("it names no file")?;
        let file = folder.join(name);
        assert!(file.starts_with(&folder));
        assert!(folder.is_dir());
        Ok(Scratch { folder, file })
    }

    /// Whether linting this text ends in a panic or a signal, not in an exit of guardian's own.
    fn crashes(&self, text: &str) -> bool {
        assert!(self.file.starts_with(&self.folder));
        if std::fs::write(&self.file, text).is_err() {
            return false;
        }
        let Ok(guardian) = std::env::current_exe() else {
            return false;
        };
        let mut lint = Command::new(guardian);
        lint.arg("lint").arg(&self.file).current_dir(&self.folder);
        let ended = lint.stdout(Stdio::null()).stderr(Stdio::null()).status();
        // Rust's own code for a panic that unwinds is 101, and one that aborts has none.
        ended.is_ok_and(|status| status.code().is_none_or(|code| code == 101))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.folder.starts_with(std::env::temp_dir()));
        assert!(self.file.starts_with(&self.folder));
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            eprintln!("guardian: {}: {error}", self.folder.display());
        }
    }
}

/// A test of whether a text still shows what is wanted, asked at most `left` times.
struct Tries<F> {
    keeps: F,
    left: u32,
}

impl<F: FnMut(&str) -> bool> Tries<F> {
    fn keeps(&mut self, text: &str) -> bool {
        assert!(self.left <= TRIES_MAX);
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        assert!(self.left < TRIES_MAX);
        (self.keeps)(text)
    }
}

/// The smallest text found that `keeps` still holds for, as it does for the one given.
fn shrink(text: &str, keeps: impl FnMut(&str) -> bool) -> String {
    let mut tries = Tries {
        keeps,
        left: TRIES_MAX,
    };
    let mut best = text.to_owned();
    for _ in 0..ROUNDS_MAX {
        let length = best.len();
        best = without_blocks(best, &mut tries);
        let lines = best.split_inclusive('\n').map(str::to_owned).collect();
        best = without_pieces(lines, &mut tries);
        best = without_pieces(words(&best), &mut tries);
        assert!(best.len() <= length, "only cuts are made");
        if best.len() == length {
            break;
        }
    }
    assert!(best.len() <= text.len());
    best
}

/// Empties each pair of braces that can be, the longest first.
fn without_blocks<F: FnMut(&str) -> bool>(mut text: String, tries: &mut Tries<F>) -> String {
    let count = text.matches('{').count();
    let mut last = (text.len(), 0);
    for _ in 0..TRIES_MAX {
        // Those longer than the last one tried have had their turn.
        let blocks = blocks(&text).into_iter();
        let mut left: Vec<(usize, usize)> = blocks
            .map(|(open, close)| (close - open, open))
            .filter(|&(length, open)| length > 1 && (length, open) < last)
            .collect();
        left.sort_unstable();
        let Some(next) = left.pop() else {
            break;
        };
        last = next;
        let (open, close) = (next.1, next.0 + next.1);
        let emptied = format!("{}{}", &text[..=open], &text[close..]);
        assert!(emptied.len() < text.len(), "there was something in it");
        if tries.keeps(&emptied) {
            text = emptied;
        }
    }
    assert!(text.matches('{').count() <= count, "only cuts are made");
    text
}

/// The places of each `{` and the `}` that closes it, as if none were in a string: a wrong pair
/// is a cut that fails.
fn blocks(text: &str) -> Vec<(usize, usize)> {
    let mut open = Vec::new();
    let mut found = Vec::new();
    for (at, byte) in text.bytes().enumerate() {
        if byte == b'{' {
            open.push(at);
        } else if byte == b'}'
            && let Some(start) = open.pop()
        {
            found.push((start, at));
        }
    }
    assert!(found.iter().all(|(start, end)| start < end));
    assert!(found.len() <= text.len() / 2);
    found
}

/// Takes out runs of pieces: half of them at a time, then a quarter, down to each by itself.
fn without_pieces<F: FnMut(&str) -> bool>(mut pieces: Vec<String>, tries: &mut Tries<F>) -> String {
    let count = pieces.len();
    assert!(pieces.iter().all(|piece| !piece.is_empty()));
    let mut size = count.div_ceil(2);
    for _ in 0..usize::BITS {
        let mut at = 0;
        for _ in 0..count {
            if at >= pieces.len() || size == 0 {
                break;
            }
            let end = (at + size).min(pieces.len());
            let cut = pieces[..at].concat() + &pieces[end..].concat();
            if tries.keeps(&cut) {
                pieces.drain(at..end);
            } else {
                at = end;
            }
        }
        size /= 2;
    }
    assert_eq!(size, 0, "each was tried by itself");
    assert!(pieces.len() <= count);
    pieces.concat()
}

/// The text's words, its runs of space, and each other character.
fn words(text: &str) -> Vec<String> {
    let kind = |character: char| {
        if character.is_alphanumeric() || character == '_' {
            1
        } else {
            2 * u8::from(character.is_whitespace())
        }
    };
    let mut found: Vec<String> = Vec::new();
    let mut kind_before = 0;
    for character in text.chars() {
        let kind_here = kind(character);
        match found.last_mut() {
            Some(word) if kind_here != 0 && kind_here == kind_before => word.push(character),
            Some(_) | None => found.push(character.to_string()),
        }
        kind_before = kind_here;
    }
    assert!(found.iter().all(|word| !word.is_empty()));
    assert_eq!(found.iter().map(String::len).sum::<usize>(), text.len());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_wanted_is_read() {
        assert_eq!(wanted_from("unparsed"), Some(Wanted::Unparsed));
        assert_eq!(wanted_from("R2"), Some(Wanted::Finding("R2".to_owned())));
        assert_eq!(wanted_from("R99"), None);
    }

    #[test]
    fn a_text_is_cut_to_what_must_stay() {
        let text = "fn a() { one(); }\nfn b() { if x { two(); } }\nfn c() {}\n";
        assert_eq!(shrink(text, |cut| cut.contains("two")), "two");
        let is_whole = |cut: &str| cut.contains("fn b") && cut.ends_with("}\n");
        assert_eq!(shrink(text, is_whole), "fn b}\n");
        assert_eq!(shrink("abc", |cut| cut == "abc"), "abc");
        assert_eq!(shrink("", |_| true), "");
    }

    /// A finding's file comes down to the statement that has it.
    #[test]
    fn a_finding_is_kept() {
        let registry = registry::load().expect("the shipped registry is valid");
        let text = "const a = 1;\n\nfn f(b: u8) void {\n    if (b > 1) {\n        \
                    while (true) {}\n    }\n}\n\nfn g() void {\n    f(a);\n}\n";
        let smallest = shrink(text, |cut| {
            let findings = languages::lint(&registry, Language::Zig, "a.zig", cut);
            findings.iter().any(|found| found.id == "R2")
        });
        assert!(smallest.contains("while(true"), "{smallest}");
        assert!(smallest.len() < 40, "{smallest}");
    }

    #[test]
    fn words_and_blocks_are_found() {
        assert_eq!(words("a_1  +=b"), ["a_1", "  ", "+", "=", "b"]);
        assert_eq!(blocks("{a{b}}}{"), [(2, 4), (0, 5)]);
    }
}
