//! What `guardian report` suggests that no finding says: fuzz tests for parsers that have none,
//! tests of allocation, and code that is written twice. They are guesses from the text, so they
//! are listed by themselves, and nothing counts them.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::languages;
use crate::project::Project;
use crate::registry::Language;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

/// What the name of a function that reads outside input starts with.
const PARSER_NAMES: [&str; 5] = ["parse", "decode", "deserialize", "deserialise", "unmarshal"];
/// The types that input comes in.
const INPUT_TYPES: [&str; 3] = ["&str", "&[u8]", "[]const u8"];
/// What a file with a fuzz test has.
const FUZZ_MARKS: [&str; 3] = ["testing.fuzz(", "fn fuzz_", "fuzz_target!"];
/// Lines in a row that must be the same to call code repeated.
const REPEATED_LINES_MIN: usize = 10;
/// Places each suggestion lists.
const PLACES_MAX: usize = 10;
/// Characters a signature is looked for in.
const SIGNATURE_MAX: usize = 400;

/// Something worth adding, and where.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Worth {
    pub what: String,
    pub places: Vec<String>,
}

/// A file, and its lines of code outside its tests: each with its number, trimmed.
struct Source {
    path: String,
    language: Language,
    text: String,
    lines: Vec<(usize, String)>,
}

/// The suggestions for a project.
pub fn adding(project: &Project) -> Result<Vec<Worth>, String> {
    let whole = project.relative(&project.root);
    let whole = whole.unwrap_or_else(|| ".".to_owned());
    let mut sources = Vec::new();
    for path in project.sources(&[whole])? {
        let text = std::fs::read_to_string(project.root.join(&path))
            .map_err(|error| format!("{path}: {error}"))?;
        if let Some(language) = languages::detect(&path) {
            sources.push(source(path, language, text));
        }
    }
    let found = [
        unfuzzed(&sources),
        uncounted(&sources, Language::Zig),
        uncounted(&sources, Language::Rust),
        repeated(&sources),
    ];
    let found: Vec<Worth> = found.into_iter().flatten().collect();
    assert!(found.iter().all(|worth| !worth.places.is_empty()));
    assert!(
        found
            .iter()
            .all(|worth| worth.places.len() <= PLACES_MAX + 1)
    );
    Ok(found)
}

fn source(path: String, language: Language, text: String) -> Source {
    let is_test_file = path.starts_with("tests/") || path.contains("/tests/");
    let mut lines = Vec::new();
    let mut in_test = is_test_file;
    for (index, line) in text.lines().enumerate() {
        let is_test_start = match language {
            Language::Zig => line.starts_with("test ") || line.starts_with("fn test"),
            Language::Rust => line.starts_with("#[cfg(test)]"),
        };
        in_test |= is_test_start;
        let code = line.trim();
        if !in_test && !code.is_empty() && !code.starts_with("//") {
            lines.push((index + 1, code.to_owned()));
        }
        if line == "}" {
            in_test = is_test_file;
        }
    }
    assert!(lines.len() <= text.lines().count());
    assert!(lines.is_empty() || !is_test_file);
    Source {
        path,
        language,
        text,
        lines,
    }
}

/// The places as the report lists them: the first ones, then how many more there are.
fn worth(what: &str, mut places: Vec<String>) -> Option<Worth> {
    assert!(!what.ends_with('.'), "the places follow it");
    let more = places.len().saturating_sub(PLACES_MAX);
    places.truncate(PLACES_MAX);
    if places.is_empty() {
        return None;
    }
    if more > 0 {
        places.push(format!("and {more} more"));
    }
    assert!(places.len() <= PLACES_MAX + 1);
    Some(Worth {
        what: what.to_owned(),
        places,
    })
}

/// Each function outside the tests: its line, its name, and its signature.
fn functions(source: &Source) -> Vec<(usize, &str, String)> {
    assert!(source.lines.is_sorted(), "they are in the file's order");
    let mut found = Vec::new();
    for (index, (number, line)) in source.lines.iter().enumerate() {
        let Some((before, rest)) = line.split_once("fn ") else {
            continue;
        };
        let is_declared = before.is_empty() || before.ends_with(' ');
        let end = rest.find(|next: char| !next.is_alphanumeric() && next != '_');
        let name = &rest[..end.unwrap_or(rest.len())];
        if !is_declared || name.is_empty() || before.contains('"') {
            continue;
        }
        let after = source.lines[index..].iter().map(|(_, code)| code.as_str());
        let mut signature = String::new();
        for part in after {
            signature.push_str(part);
            if part.contains('{') || part.contains(';') || signature.len() > SIGNATURE_MAX {
                break;
            }
        }
        found.push((*number, name, signature));
    }
    assert!(found.iter().all(|(_, name, _)| !name.is_empty()));
    assert!(found.len() <= source.lines.len());
    found
}

/// Functions that read text or bytes, that no file with a fuzz test names.
fn unfuzzed(sources: &[Source]) -> Option<Worth> {
    let is_fuzzing = |source: &Source| FUZZ_MARKS.iter().any(|mark| source.text.contains(mark));
    let mut fuzzed: BTreeSet<&str> = BTreeSet::new();
    for source in sources.iter().filter(|source| is_fuzzing(source)) {
        let is_part = |next: char| next.is_alphanumeric() || next == '_';
        fuzzed.extend(source.text.split(|next| !is_part(next)));
    }
    let mut places = Vec::new();
    for source in sources {
        for (line, name, signature) in functions(source) {
            // A test reaches a private one through its caller, whose name it has instead.
            let is_public = signature.starts_with("pub ");
            let is_parser = PARSER_NAMES.iter().any(|start| {
                let rest = name.strip_prefix(start);
                rest.is_some_and(|rest| !rest.starts_with(|next: char| next.is_ascii_lowercase()))
            });
            let takes_input = INPUT_TYPES.iter().any(|input| signature.contains(input));
            if is_public && is_parser && takes_input && !fuzzed.contains(name) {
                places.push(format!("`{name}` ({}:{line})", source.path));
            }
        }
    }
    assert!(places.iter().all(|place| place.starts_with('`')));
    let what = "A fuzz test for each function that reads outside input (R10). No file with a fuzz \
                test names these";
    assert!(!what.contains('\n'));
    worth(what, places)
}

/// Setup that allocates, in a language where no test makes an allocation fail (Zig) or counts
/// them after setup (Rust).
fn uncounted(sources: &[Source], language: Language) -> Option<Worth> {
    let (allocates, test, what) = match language {
        Language::Zig => (
            "Allocator",
            "checkAllAllocationFailures",
            "A test that fails each allocation of setup in turn, with \
             `std.testing.checkAllAllocationFailures` (R10). No test does, for these",
        ),
        Language::Rust => (
            "_capacity",
            "global_allocator",
            "A test with a counting allocator, to show that nothing allocates after setup (R3): \
             `guardian init rust` writes one, `tests/no_alloc.rs`. There is none, and these \
             reserve",
        ),
    };
    let own = || sources.iter().filter(|source| source.language == language);
    if own().any(|source| source.text.contains(test)) {
        return None;
    }
    let mut places = Vec::new();
    for source in own().filter(|source| !source.text.contains("//! R3 exception:")) {
        for (line, name, signature) in functions(source) {
            let is_setup = name.starts_with("init") || name.starts_with("new");
            let body = source.lines.iter().skip_while(|(number, _)| *number < line);
            // Rust names no allocator in a signature, so the lines under it are read.
            let reserves = match language {
                Language::Zig => signature.contains(allocates),
                Language::Rust => body.take(10).any(|(_, code)| code.contains(allocates)),
            };
            if is_setup && reserves {
                places.push(format!("`{name}` ({}:{line})", source.path));
            }
        }
    }
    assert!(places.iter().all(|place| place.ends_with(')')));
    assert!(!what.ends_with('.'), "the places follow it");
    worth(what, places)
}

/// Runs of the same lines in two places, the longest first.
fn repeated(sources: &[Source]) -> Option<Worth> {
    let texts: Vec<Vec<&str>> = sources
        .iter()
        .map(|source| source.lines.iter().map(|(_, code)| code.as_str()).collect())
        .collect();
    let mut first: HashMap<&[&str], (usize, usize)> = HashMap::new();
    let mut found: Vec<(usize, String)> = Vec::new();
    for (file, lines) in texts.iter().enumerate() {
        // Where the last run that was found ends: its other lines aren't new ones.
        let mut run_end = 0;
        for (at, window) in lines.windows(REPEATED_LINES_MIN).enumerate() {
            let earlier = *first.entry(window).or_insert((file, at));
            let is_apart = earlier.0 != file || earlier.1 + REPEATED_LINES_MIN <= at;
            if at < run_end || !is_apart || !says_enough(window) {
                continue;
            }
            let theirs = &texts[earlier.0][earlier.1..];
            let same = theirs.iter().zip(&lines[at..]).take_while(|(a, b)| a == b);
            let count = same.count();
            assert!(count >= REPEATED_LINES_MIN);
            run_end = at + count;
            let place = |(of, start): (usize, usize)| {
                let source: &Source = &sources[of];
                format!("{}:{}", source.path, source.lines[start].0)
            };
            let (here, there) = (place((file, at)), place(earlier));
            found.push((count, format!("{count} lines at {here}, as at {there}")));
        }
    }
    found.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    assert!(found.is_sorted_by(|a, b| a.0 >= b.0));
    let places = found.into_iter().map(|(_, place)| place).collect();
    worth("One function for code that is written twice", places)
}

/// Whether the lines are more than closing brackets and a table's rows: half of them call or
/// assign something.
fn says_enough(lines: &[&str]) -> bool {
    assert_eq!(lines.len(), REPEATED_LINES_MIN, "it is one window");
    let mut count = 0;
    for line in lines {
        count += usize::from(line.contains('(') || line.contains(" = "));
    }
    assert!(count <= lines.len());
    count * 2 >= lines.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust(path: &str, text: &str) -> Source {
        source(path.to_owned(), Language::Rust, text.to_owned())
    }

    fn zig(text: &str) -> Source {
        source("src/a.zig".to_owned(), Language::Zig, text.to_owned())
    }

    #[test]
    fn parsers_without_a_fuzz_test_are_named() {
        let parser = "pub fn parse_line(\n    text: &str,\n) -> u8 {\n    0\n}\n\
                      pub fn parsed(text: &str) {}\npub fn parse_all(count: u8) {}\n\
                      fn parse_part(text: &str) {}\n\
                      #[cfg(test)]\nmod tests {\n    fn parse_it(text: &str) {}\n}\n";
        let alone = [rust("src/a.rs", parser)];
        let found = unfuzzed(&alone).expect("it has no fuzz test");
        assert_eq!(found.places, ["`parse_line` (src/a.rs:1)"]);
        let fuzz = "#[test]\nfn fuzz_line() { parse_line(input()); }\n";
        let fuzzed = [rust("src/a.rs", parser), rust("tests/b.rs", fuzz)];
        assert_eq!(unfuzzed(&fuzzed), None);
    }

    #[test]
    fn setup_without_an_allocation_test_is_named() {
        let init = "pub fn init(gpa: Allocator) !A {\n    return try b(gpa);\n}\n";
        let found = uncounted(&[zig(init)], Language::Zig).expect("nothing tests it");
        assert_eq!(found.places, ["`init` (src/a.zig:1)"]);
        let tested = format!("{init}test \"a\" {{\n    try checkAllAllocationFailures();\n}}\n");
        assert_eq!(uncounted(&[zig(&tested)], Language::Zig), None);
        let new = "fn new() -> A {\n    Vec::with_capacity(9)\n}\n";
        assert!(uncounted(&[rust("src/a.rs", new)], Language::Rust).is_some());
        let waived = format!("//! R3 exception: a short-lived tool, freed at exit.\n{new}");
        assert_eq!(
            uncounted(&[rust("src/a.rs", &waived)], Language::Rust),
            None
        );
    }

    /// A run is reported once, with its whole length, and never as a repeat of itself.
    #[test]
    fn code_written_twice_is_found() {
        let lines = |from: usize, to: usize| {
            let mut text = String::new();
            for n in from..to {
                crate::report::append(&mut text, format_args!("let a{n} = f({n});\n"));
            }
            text
        };
        let text = format!("one();\n{}", lines(0, 12));
        let other = format!("{}two();\n", lines(0, 12));
        let sources = [rust("src/a.rs", &text), rust("src/b.rs", &other)];
        let found = repeated(&sources).expect("they share twelve lines");
        assert_eq!(found.places, ["12 lines at src/b.rs:1, as at src/a.rs:2"]);
        assert_eq!(repeated(&[rust("src/a.rs", &lines(0, 40))]), None);
        let same = "f(1);\n".repeat(15);
        assert_eq!(repeated(&[rust("src/a.rs", &same)]), None, "one run");
        let short = [
            rust("src/a.rs", &lines(0, 9)),
            rust("src/b.rs", &lines(0, 9)),
        ];
        assert_eq!(repeated(&short), None);
    }
}
