//! Metamorphic tests of the Zig lint, after marble: there is no exact oracle for what the lint
//! should find in arbitrary Zig, but some changes to a file must change its findings in a known
//! way, or not at all. Each relation runs over the fixtures; the `#[ignore]`d ones also run
//! over Zig's std (`cargo test -- --ignored`).
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::combine;
use super::syntax;
use crate::finding::Finding;
use crate::languages::lint;
use crate::registry::{self, Language, Registry};
use crate::testing::{Outcome, check, ensure};
use std::path::{Path, PathBuf};

/// IDs about names: a rename may change these.
const NAME_IDS: [&str; 3] = ["R17", "S9", "S10"];
/// Mutants of one file that are parsed by themselves, at most.
const MUTANTS_TRIED_MAX: usize = 100;
/// Words the checks read in names, so a name holding one isn't renamed.
const MEANINGFUL: [&str; 24] = [
    "alloc", "arena", "assert", "init", "test", "expect", "check", "fuzz", "verify", "self", "err",
    "print", "log", "create", "destroy", "setup", "main", "next", "std", "panic", "warn", "report",
    "format", "free",
];

fn fixtures() -> Vec<(PathBuf, String)> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/zig");
    zig_files(&directory)
}

fn zig_files(directory: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "zig")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                files.push((path, text));
            }
        }
    }
    files.sort();
    files
}

/// Zig's own std, from `zig env`, if Zig is installed.
fn std_files() -> Vec<(PathBuf, String)> {
    let Ok(output) = std::process::Command::new("zig").arg("env").output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let Some(directory) = text.lines().find_map(|line| {
        let line = line.trim().trim_start_matches('.');
        let rest = line
            .strip_prefix("std_dir")
            .or_else(|| line.strip_prefix("\"std_dir\""))?;
        let quoted = rest.split('"').nth(1)?;
        Some(PathBuf::from(quoted))
    }) else {
        return Vec::new();
    };
    zig_files(&directory)
}

/// A finding's place and ID, without its message, which can name things.
type Place = (&'static str, usize, usize, usize, bool);

fn places(findings: &[Finding]) -> Vec<Place> {
    let mut places: Vec<Place> = findings
        .iter()
        .map(|finding| {
            (
                finding.id,
                finding.line,
                finding.line_last,
                finding.column,
                finding.whole_file,
            )
        })
        .collect();
    places.sort_unstable();
    places
}

/// Line shift: a blank line put above a declaration that already has a blank line above it
/// moves every finding below it down one, and changes nothing else.
fn line_shift(registry: &Registry, text: &str, chosen: usize) -> Outcome {
    let lines: Vec<&str> = text.split('\n').collect();
    let starts: Vec<usize> = (1..lines.len())
        .filter(|&index| {
            lines[index - 1].is_empty()
                && ["fn ", "pub fn ", "test ", "const ", "pub const "]
                    .iter()
                    .any(|prefix| lines[index].starts_with(prefix))
        })
        .collect();
    let Some(&at) = starts.get(chosen % starts.len().max(1)) else {
        return Ok(());
    };
    let line = at + 1; // 1-based
    let mut shifted_text = lines[..at].join("\n");
    shifted_text.push_str("\n\n");
    shifted_text.push_str(&lines[at..].join("\n"));
    let moved = |number: usize| if number >= line { number + 1 } else { number };
    let mut expected = lint(registry, Language::Zig, "a.zig", text);
    for finding in &mut expected {
        finding.line = moved(finding.line);
        finding.line_last = moved(finding.line_last);
    }
    let found = lint(registry, Language::Zig, "a.zig", &shifted_text);
    ensure(places(&found) == places(&expected), || {
        format!("a blank line above line {line} changed more than line numbers")
    })
}

/// Rename: renaming a declared name everywhere, to another of the same length, changes no
/// finding but those about names.
fn rename(registry: &Registry, text: &str, chosen: usize) -> Outcome {
    let Some(tree) = syntax::parse(text) else {
        return Ok(());
    };
    let parsed = syntax::Syntax::new(&tree, text);
    let candidates: Vec<&str> = parsed
        .declarations
        .iter()
        .map(|&(name, _)| name)
        .filter(|name| {
            name.len() >= 3
                && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                && !MEANINGFUL.iter().any(|word| name.contains(word))
        })
        .collect();
    let Some(&name) = candidates.get(chosen % candidates.len().max(1)) else {
        return Ok(());
    };
    let fresh: String = "qz".chars().cycle().take(name.len()).collect();
    if text.contains(&fresh) {
        return Ok(());
    }
    let mut renamed = String::with_capacity(text.len());
    let mut at = 0;
    for token in parsed
        .tokens
        .iter()
        .filter(|token| token.kind == "identifier" && token.text == name)
    {
        renamed.push_str(&text[at..token.start]);
        renamed.push_str(&fresh);
        at = token.start + name.len();
    }
    renamed.push_str(&text[at..]);
    let keep = |findings: Vec<Finding>| -> Vec<Place> {
        let kept: Vec<Finding> = findings
            .into_iter()
            .filter(|finding| !NAME_IDS.contains(&finding.id))
            .collect();
        places(&kept)
    };
    let before = keep(lint(registry, Language::Zig, "a.zig", text));
    let after = keep(lint(registry, Language::Zig, "a.zig", &renamed));
    ensure(before == after, || {
        format!("renaming `{name}` to `{fresh}` changed findings")
    })
}

/// How many places the parser couldn't read.
fn error_nodes(text: &str) -> usize {
    let Some(tree) = syntax::parse(text) else {
        return usize::MAX;
    };
    let mut count = 0;
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            count += 1;
        }
        if node.has_error() {
            let mut cursor = node.walk();
            stack.extend(node.children(&mut cursor));
        }
    }
    count
}

/// Whether Zig's own parser accepts the text. None when Zig isn't installed.
fn zig_accepts(text: &str) -> Option<bool> {
    use std::io::Write;
    let mut child = std::process::Command::new("zig")
        .args(["ast-check", "--color", "off"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(text.as_bytes()).ok()?;
    Some(child.wait().ok()?.success())
}

/// Mutants: a mutant that Zig's parser accepts parses with tree-sitter with no new error
/// nodes, and so does the combined build's file. Zig is asked only about mutants that gained
/// error nodes, so the relation costs a parse per mutant.
fn mutants_parse(text: &str) -> Outcome {
    let errors = error_nodes(text);
    let all = super::mutants(text);
    // Spread over the file: each costs a parse of all of it.
    let step = all.len().div_ceil(MUTANTS_TRIED_MAX).max(1);
    for mutant in all.iter().step_by(step) {
        let mut changed = text.to_owned();
        changed.replace_range(mutant.start..mutant.end, &mutant.replacement);
        if error_nodes(&changed) > errors && zig_accepts(&changed) == Some(true) {
            return Err(crate::testing::Stop::Failed(format!(
                "line {}: `{}` -> `{}` is valid Zig that tree-sitter can't parse",
                mutant.line, mutant.original, mutant.replacement
            )));
        }
    }
    let copyables = combine::copyable(text);
    let chosen: Vec<combine::Choice> = all
        .iter()
        .enumerate()
        .filter_map(|(number, mutant)| {
            Some(combine::Choice {
                number: u32::try_from(number + 1).ok()?,
                function: combine::function_of(&copyables, mutant.start, mutant.end)?,
                start: mutant.start,
                end: mutant.end,
                replacement: mutant.replacement.clone(),
            })
        })
        .collect();
    // What was unreadable is so in every copy.
    if chosen.is_empty() || errors > 0 {
        return Ok(());
    }
    let expanded = combine::expand(text, &copyables, &chosen);
    ensure(error_nodes(&expanded.text) == 0, || {
        "the combined build's file has error nodes the original doesn't".to_owned()
    })
}

fn every_file(files: &[(PathBuf, String)], relation: impl Fn(&str) -> Outcome + Sync) {
    let numbers: Vec<String> = (0..files.len()).map(|number| number.to_string()).collect();
    let tried = crate::lint::map_files(&numbers, |number| {
        let number: usize = number.parse().expect("it was written as a number");
        let (path, text) = &files[number];
        match relation(text) {
            Ok(()) | Err(crate::testing::Stop::OutOfEntropy) => None,
            Err(crate::testing::Stop::Failed(message)) => {
                Some(format!("{}: {message}", path.display()))
            }
        }
    });
    let failures: Vec<String> = tried.into_iter().flatten().collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_blank_line_only_moves_findings() {
    let registry = registry::load().expect("the shipped registry is valid");
    let files = fixtures();
    check("line shift", |generator| {
        let (_, text) = generator.pick(&files)?;
        line_shift(&registry, text, generator.below(1 << 16)?)
    });
}

#[test]
fn a_rename_changes_only_name_findings() {
    let registry = registry::load().expect("the shipped registry is valid");
    let files = fixtures();
    check("rename", |generator| {
        let (_, text) = generator.pick(&files)?;
        rename(&registry, text, generator.below(1 << 16)?)
    });
}

#[test]
fn mutants_parse_as_well_as_their_file() {
    every_file(&fixtures(), mutants_parse);
}

#[test]
#[ignore = "runs over all of Zig's std: 20 seconds"]
fn std_relations() {
    let registry = registry::load().expect("the shipped registry is valid");
    let files = std_files();
    assert!(!files.is_empty(), "Zig's std is found through `zig env`");
    every_file(&files, |text| {
        line_shift(&registry, text, 0)?;
        rename(&registry, text, 0)?;
        mutants_parse(text)
    });
}
