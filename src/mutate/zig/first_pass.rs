//! Drops the mutants that can't compile before anything is built. Taking out a statement can
//! leave a name unused, which Zig rejects in its first pass, before types: in the combined
//! build such a copy costs a round of building again, and alone it costs a compile. The first
//! pass (`zig ast-check`) takes about 27 ms a file and needs no build.
//!
//! Only kinds that can leave a name unused are checked: a one-token swap can't. A file that
//! fails the first pass unchanged keeps all its mutants, since a failure then says nothing about
//! them. What each mutated text gave is kept in `.guardian/first-pass.txt`, by the compiler's
//! version and the text, so a run with nothing new runs nothing.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::{Mutant, Target};
use crate::git::Fingerprint;
use crate::languages::zig;
use crate::mutate::Kind;
use std::collections::BTreeMap;
use std::path::Path;

const FILE: &str = ".guardian/first-pass.txt";
/// Past this many kept answers, only this run's are kept.
const KEPT_MAX: usize = 200_000;

/// Takes out of `targets` the mutants that fail the first pass, and gives how many went from
/// each.
pub fn drop_failing(build_root: &Path, targets: &mut [Target]) -> Vec<usize> {
    let version = zig::compiler_version();
    let key_of = |text: &str| {
        let mut fingerprint = Fingerprint::new();
        fingerprint.update(version.as_bytes());
        fingerprint.update(text.as_bytes());
        fingerprint.hex()
    };
    let path = build_root.join(FILE);
    let mut known = load(&path);
    // Each text to check: the files unchanged, then each mutant that could fail.
    let mut texts: Vec<(String, String)> = Vec::new();
    let wanted = |text: String, asked: &mut Vec<(String, String)>| {
        let key = key_of(&text);
        if !known.contains_key(&key) && !asked.iter().any(|(seen, _)| *seen == key) {
            asked.push((key.clone(), text));
        }
        key
    };
    let mut plan: Vec<(String, Vec<Option<String>>)> = Vec::new();
    for target in targets.iter() {
        let unchanged = wanted(target.text.clone(), &mut texts);
        let mutants = target
            .mutants
            .iter()
            .map(|mutant| {
                can_orphan(mutant).then(|| {
                    let mutated = format!(
                        "{}{}{}",
                        &target.text[..mutant.start],
                        mutant.replacement,
                        &target.text[mutant.end..]
                    );
                    wanted(mutated, &mut texts)
                })
            })
            .collect();
        plan.push((unchanged, mutants));
    }
    let checked = zig::first_pass(
        &texts
            .iter()
            .map(|(_, text)| text.clone())
            .collect::<Vec<_>>(),
    );
    for ((key, _), passed) in texts.iter().zip(checked) {
        if let Some(passed) = passed {
            known.insert(key.clone(), passed);
        }
    }
    let mut dropped = Vec::new();
    for (target, (unchanged, keys)) in targets.iter_mut().zip(&plan) {
        if known.get(unchanged) != Some(&true) {
            dropped.push(0);
            continue;
        }
        let before = target.mutants.len();
        let mut index = 0;
        target.mutants.retain(|_| {
            let fails = keys[index]
                .as_ref()
                .is_some_and(|key| known.get(key) == Some(&false));
            index += 1;
            !fails
        });
        dropped.push(before - target.mutants.len());
    }
    if !texts.is_empty() {
        let used: Vec<&String> = plan
            .iter()
            .flat_map(|(unchanged, keys)| std::iter::once(unchanged).chain(keys.iter().flatten()))
            .collect();
        if known.len() > KEPT_MAX {
            let kept: BTreeMap<String, bool> = used
                .into_iter()
                .filter_map(|key| known.get(key).map(|&passed| (key.clone(), passed)))
                .collect();
            known = kept;
        }
        save(&path, &known);
    }
    dropped
}

/// Whether the change can leave a name unused, which Zig rejects before it compiles.
fn can_orphan(mutant: &Mutant) -> bool {
    matches!(
        mutant.kind,
        Kind::Condition
            | Kind::Statement
            | Kind::DefaultReturn
            | Kind::Unreachable
            | Kind::Errdefer
            | Kind::Prong
    )
}

fn load(path: &Path) -> BTreeMap<String, bool> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    text.lines()
        .filter_map(|line| {
            let (key, answer) = line.split_once('\t')?;
            Some((key.to_owned(), answer == "passes"))
        })
        .collect()
}

fn save(path: &Path, known: &BTreeMap<String, bool>) {
    let mut text = String::new();
    for (key, &passed) in known {
        text.push_str(key);
        text.push_str(if passed { "\tpasses\n" } else { "\tfails\n" });
    }
    if let Err(error) = super::replace(path, &text) {
        eprintln!("guardian: {FILE}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Taking out `x += 1;` leaves `x` never changed, which Zig rejects; swapping `+=` for
    /// `-=` doesn't. A file that fails unchanged keeps every mutant.
    #[test]
    fn mutants_that_fail_the_first_pass_are_dropped() {
        if zig::compiler_version().is_empty() {
            return; // No Zig here.
        }
        let dir = crate::testing::TempDir::new("first-pass");
        let good = "fn f(a: u32) u32 {\n    var x = a;\n    x += 1;\n    return x;\n}\n";
        let bad = format!("{good}fn g() void {{\n    var y = 1;\n}}\n");
        let make = |text: &str| Target {
            path: "a.zig".to_owned(),
            text: text.to_owned(),
            mutants: zig::mutants(text),
        };
        let mut targets = [make(good), make(&bad)];
        let before: Vec<usize> = targets.iter().map(|target| target.mutants.len()).collect();
        let dropped = drop_failing(dir.path(), &mut targets);
        assert_eq!(dropped, [1, 0]);
        assert_eq!(targets[0].mutants.len(), before[0] - 1);
        assert!(
            !targets[0]
                .mutants
                .iter()
                .any(|mutant| mutant.kind == Kind::Statement && mutant.original == "x += 1;")
        );
        assert!(
            targets[0]
                .mutants
                .iter()
                .any(|mutant| mutant.replacement == "-=")
        );
        // Asked again, the answers are kept.
        let kept = std::fs::read_to_string(dir.path().join(FILE)).expect("answers are kept");
        assert!(kept.contains("fails"));
        let mut again = [make(good)];
        assert_eq!(drop_failing(dir.path(), &mut again), [1]);
    }
}
