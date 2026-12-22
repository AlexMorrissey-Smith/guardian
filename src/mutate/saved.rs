//! Results kept between runs, in `.guardian/mutants.txt`, each written as soon as it is known:
//! a run that was stopped is picked up where it was, and an edit only costs the mutants it
//! could have changed.
//!
//! A result holds while what it depends on is the same. A mutant that a test binary caught
//! depends on the files that binary is made from; one that survived, or didn't compile,
//! depends on those of every binary that holds it. As with Zig's own cache of test runs, a
//! file that a test opens while it runs isn't seen. Another compiler, another guardian or another
//! test command drops them all.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::{Mutant, Outcome, Verdict};
use crate::git::Fingerprint;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

const FILE: &str = ".guardian/mutants.txt";
/// How the first line starts; the identity follows.
const HEADER: &str = "guardian mutants ";
/// More results than this, and the file starts again: most are of code long gone.
const RESULTS_MAX: usize = 500_000;

/// What decides whether a kept result still holds.
#[derive(Debug)]
pub enum Depends {
    /// By test binary: one that caught a mutant, or every one that holds its file.
    On {
        by_binary: BTreeMap<String, String>,
        by_file: BTreeMap<String, String>,
        /// The test command also runs something that isn't a test binary.
        runs_others: bool,
    },
    /// By the mutant's file: the hash of all that its tests are made from. A result in a file
    /// that isn't here is never kept.
    Files(BTreeMap<String, String>),
    /// The tests can only be run whole, so any file counts: a hash of them all.
    Everything(String),
}

impl Depends {
    /// The hash that a verdict on a mutant in `path` goes by. None when it can't hold: the
    /// binary that caught it is gone.
    fn hash(&self, path: &str, verdict: &Verdict) -> Option<String> {
        match self {
            Depends::Files(by_file) => by_file.get(path).cloned(),
            Depends::Everything(hash) => Some(hash.clone()),
            Depends::On {
                by_binary,
                by_file,
                runs_others,
            } => match (&verdict.by, verdict.outcome) {
                (Some(name), Outcome::Caught | Outcome::TimedOut) => by_binary.get(name).cloned(),
                // The whole command decided, or every binary did.
                _ if *runs_others => None,
                _ => by_file.get(path).cloned(),
            },
        }
    }
}

#[derive(Debug)]
pub struct Saved {
    known: BTreeMap<String, (String, Verdict)>,
    /// None when it can't be written: then nothing is kept, and the run goes on.
    file: Option<Mutex<std::fs::File>>,
    depends: Depends,
}

impl Saved {
    /// Reads what earlier runs left, if it was made by the same `identity`.
    pub fn open(build_root: &Path, identity: &str, depends: Depends) -> Saved {
        let path = build_root.join(FILE);
        let header = format!("{HEADER}{identity}\n");
        let text = crate::read::kept(&path);
        let known = match text.strip_prefix(&header) {
            Some(lines) => parse(lines),
            None => BTreeMap::new(),
        };
        // Written again whole: the last line of a killed run can be cut short.
        let mut whole = header;
        for (key, (hash, verdict)) in &known {
            whole.push_str(&line(key, hash, verdict));
        }
        let file = replace(&path, &whole)
            .and_then(|()| std::fs::OpenOptions::new().append(true).open(&path));
        let file = match file {
            Ok(file) => Some(Mutex::new(file)),
            Err(error) => {
                eprintln!("guardian: {}: {error}; results aren't kept", path.display());
                None
            }
        };
        Saved {
            known,
            file,
            depends,
        }
    }

    /// The verdict an earlier run gave this mutant, if nothing it depends on changed.
    pub fn get(&self, path: &str, mutant: &Mutant) -> Option<Verdict> {
        let (hash, verdict) = self.known.get(&key(path, mutant))?;
        (self.depends.hash(path, verdict).as_ref() == Some(hash)).then(|| verdict.clone())
    }

    /// Keeps a verdict, at once.
    pub fn put(&self, path: &str, mutant: &Mutant, verdict: &Verdict) {
        let (Some(file), Some(hash)) = (&self.file, self.depends.hash(path, verdict)) else {
            return;
        };
        let line = line(&key(path, mutant), &hash, verdict);
        let mut file = file
            .lock()
            .expect("no writer panics while it holds the file");
        if let Err(error) = file.write_all(line.as_bytes()) {
            eprintln!("guardian: {FILE}: {error}");
        }
    }
}

/// Adds the results that other machines' runs left in these files, each a `FILE` of theirs, to
/// this project's, and returns how many they hold. They must be of the same guardian, compiler
/// and test command. One whose sources differ is never used, as with this project's own.
pub fn merge(build_root: &Path, others: &[std::path::PathBuf]) -> Result<usize, String> {
    assert!(!others.is_empty(), "there is something to add");
    let path = build_root.join(FILE);
    let mut texts = Vec::new();
    for other in others {
        let text = std::fs::read_to_string(other);
        texts.push(text.map_err(|error| format!("{}: {error}", other.display()))?);
    }
    let own = crate::read::kept(&path);
    let header = |text: &str| text.lines().next().unwrap_or_default().to_owned();
    let wanted = header(if own.is_empty() { &texts[0] } else { &own });
    if !wanted.starts_with(HEADER) {
        return Err(format!(
            "{} holds no results of guardian's",
            others[0].display()
        ));
    }
    let mut whole = if own.is_empty() {
        format!("{wanted}\n")
    } else {
        own
    };
    let mut count = 0;
    for (other, text) in others.iter().zip(&texts) {
        if header(text) != wanted {
            return Err(format!(
                "{} is of another guardian, compiler or test command, so nothing was merged",
                other.display()
            ));
        }
        let lines = text.split_once('\n').map_or("", |(_, lines)| lines);
        for (key, (hash, verdict)) in parse(lines) {
            // A last line that was cut short would run into the next.
            if !whole.ends_with('\n') {
                whole.push('\n');
            }
            whole.push_str(&line(&key, &hash, &verdict));
            count += 1;
        }
    }
    replace(&path, &whole).map_err(|error| format!("{}: {error}", path.display()))?;
    assert!(whole.lines().count() > count, "the header is one more");
    Ok(count)
}

/// Writes the file in one step, so a reader sees the old text or the new.
pub fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let new = path.with_extension("new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path)
}

/// Names a mutant by its place. What is there is part of what the result depends on.
fn key(path: &str, mutant: &Mutant) -> String {
    let mut fingerprint = Fingerprint::new();
    fingerprint.update(path.as_bytes());
    fingerprint.update(format!("{}-{}", mutant.start, mutant.end).as_bytes());
    fingerprint.update(mutant.original.as_bytes());
    fingerprint.update(mutant.replacement.as_bytes());
    fingerprint.hex()
}

fn line(key: &str, hash: &str, verdict: &Verdict) -> String {
    let outcome = match verdict.outcome {
        Outcome::Caught => "caught",
        Outcome::Survived => "survived",
        Outcome::NoCompile => "no-compile",
        Outcome::TimedOut => "timed-out",
        Outcome::NoCoverage => "no-coverage",
    };
    let by = verdict.by.as_deref().unwrap_or("");
    let seed = verdict
        .seed
        .map_or_else(String::new, |seed| format!("{seed:#x}"));
    let chance = if verdict.by_chance { "by-chance" } else { "" };
    format!("{key}\t{hash}\t{outcome}\t{by}\t{seed}\t{chance}\n")
}

fn parse(lines: &str) -> BTreeMap<String, (String, Verdict)> {
    let mut known = BTreeMap::new();
    for line in lines.split_inclusive('\n').take(RESULTS_MAX) {
        let Some(line) = line.strip_suffix('\n') else {
            break; // Cut short.
        };
        let parts: Vec<&str> = line.split('\t').collect();
        let [key, hash, outcome, by, seed, chance] = parts[..] else {
            continue;
        };
        let outcome = match outcome {
            "caught" => Outcome::Caught,
            "survived" => Outcome::Survived,
            "no-compile" => Outcome::NoCompile,
            "timed-out" => Outcome::TimedOut,
            "no-coverage" => Outcome::NoCoverage,
            _ => continue,
        };
        let by = (!by.is_empty()).then(|| by.to_owned());
        let seed = seed
            .strip_prefix("0x")
            .and_then(|hex| u32::from_str_radix(hex, 16).ok());
        let verdict = Verdict {
            outcome,
            by,
            seed,
            by_chance: chance == "by-chance",
        };
        known.insert(key.to_owned(), (hash.to_owned(), verdict));
    }
    known
}

/// What every kept result shares: this build of guardian, the compiler's version, and the test
/// command. Guardian is known by its own program, so any change to it counts.
pub fn identity(compiler: &str, command: &[String]) -> Result<String, String> {
    let mut fingerprint = Fingerprint::new();
    fingerprint.update(env!("CARGO_PKG_VERSION").as_bytes());
    let program = std::env::current_exe().and_then(std::fs::read);
    let program = program.map_err(|error| format!("guardian's own program: {error}"))?;
    fingerprint.update(&program);
    fingerprint.update(compiler.as_bytes());
    for word in command {
        fingerprint.update(word.as_bytes());
    }
    Ok(fingerprint.hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mutant(start: usize) -> Mutant {
        Mutant {
            line: 1,
            column: 1,
            start,
            end: start + 1,
            original: "<".to_owned(),
            replacement: "<=".to_owned(),
            kind: crate::mutate::Kind::Comparison,
            function: None,
            owner: "file".to_owned(),
        }
    }

    fn verdict(outcome: Outcome) -> Verdict {
        Verdict::of(outcome)
    }

    fn open(dir: &Path, identity: &str, sources: &str) -> Saved {
        Saved::open(dir, identity, Depends::Everything(sources.to_owned()))
    }

    /// Results of two machines are there once merged, and none of another guardian's.
    #[test]
    fn results_of_other_machines_are_merged() {
        let dirs = ["one", "two", "all"].map(|name| {
            let dir = crate::testing::TempDir::new(&format!("merge-{name}"));
            dir.write(".guardian/none", "");
            dir
        });
        let [one, two, all] = &dirs;
        for (dir, start) in [(one, 1), (two, 2)] {
            let saved = open(dir.path(), "a", "1");
            saved.put("a.zig", &mutant(start), &verdict(Outcome::Caught));
        }
        let others = [one, two].map(|dir| dir.path().join(FILE));
        assert_eq!(merge(all.path(), &others), Ok(2));
        let merged = open(all.path(), "a", "1");
        for start in [1, 2] {
            let found = merged.get("a.zig", &mutant(start));
            assert_eq!(found, Some(verdict(Outcome::Caught)));
        }
        drop(merged);
        let fresh = crate::testing::TempDir::new("merge-fresh");
        fresh.write(".guardian/none", "");
        assert_eq!(merge(fresh.path(), &others[..1]), Ok(1));
        drop(open(two.path(), "b", "1"));
        assert!(merge(all.path(), &others[1..]).is_err());
        all.write("notes", "text\n");
        assert!(merge(one.path(), &[all.path().join("notes")]).is_err());
        assert_eq!(open(all.path(), "a", "2").get("a.zig", &mutant(1)), None);
    }

    /// A result is there for the next run, until the sources, guardian or Zig change. A line
    /// that a kill cut short is dropped, and the ones before it hold.
    #[test]
    fn results_hold_until_what_they_depend_on_changes() {
        let dir = crate::testing::TempDir::new("saved");
        let saved = open(dir.path(), "a", "1");
        assert_eq!(saved.get("a.zig", &mutant(1)), None);
        saved.put("a.zig", &mutant(1), &verdict(Outcome::Caught));
        saved.put("a.zig", &mutant(2), &verdict(Outcome::Survived));
        drop(saved);
        let path = dir.path().join(FILE);
        let text = std::fs::read_to_string(&path).expect("it was written");
        std::fs::write(&path, &text[..text.len() - 3]).expect("writable");
        let next = open(dir.path(), "a", "1");
        assert_eq!(
            next.get("a.zig", &mutant(1)),
            Some(verdict(Outcome::Caught))
        );
        assert_eq!(next.get("a.zig", &mutant(2)), None, "cut short");
        assert_eq!(next.get("b.zig", &mutant(1)), None);
        drop(next);
        // The seed and whether the second seed caught it come back too.
        let lucky = Verdict {
            outcome: Outcome::Caught,
            by: Some("test".to_owned()),
            seed: Some(0xbeef),
            by_chance: true,
        };
        let seeded = open(dir.path(), "a", "1");
        seeded.put("a.zig", &mutant(3), &lucky);
        seeded.put("a.zig", &mutant(4), &verdict(Outcome::NoCoverage));
        drop(seeded);
        let reread = open(dir.path(), "a", "1");
        assert_eq!(reread.get("a.zig", &mutant(3)), Some(lucky));
        assert_eq!(
            reread.get("a.zig", &mutant(4)),
            Some(verdict(Outcome::NoCoverage))
        );
        drop(reread);
        let edited = open(dir.path(), "a", "2");
        assert_eq!(edited.get("a.zig", &mutant(1)), None);
        drop(edited);
        open(dir.path(), "b", "1");
        let again = open(dir.path(), "a", "1");
        assert_eq!(again.get("a.zig", &mutant(1)), None);
    }
}
