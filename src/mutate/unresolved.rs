//! Mutants that survived a check and that nobody has dealt with. A check that passes moves the
//! base on, so without this list the next report would leave them out. Each is tried again by
//! every later check, until a test catches it, `accepted-mutants.txt` has it, or its code is
//! gone. What nothing changed about costs nothing: its result was kept.
//!
//! Each line has the file's path, a tab, and the mutant as `accepted-mutants.txt` would name it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::{Mutant, Tally, Target, accepted};
use crate::project::Project;
use crate::registry::Language;
use crate::report::append;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FILE: &str = ".guardian/survivors.txt";
/// What the list will be if the check passes.
const FILE_NEXT: &str = ".guardian/survivors.next.txt";
/// Fewer mutants than this say too little about the tests for a lowest score to judge.
const JUDGED_MIN: u32 = 4;

/// A build whose files are mutated.
#[derive(Debug, Clone, Copy)]
pub struct Build<'a> {
    pub project: &'a Project,
    pub root: &'a Path,
    pub language: Language,
}

impl Build<'_> {
    /// The target's path from the project's root.
    fn path(&self, target: &Target) -> String {
        let path = self.project.relative(&self.root.join(&target.path));
        assert!(self.root.starts_with(&self.project.root));
        path.unwrap_or_else(|| target.path.clone())
    }
}

/// The survivors on the list: each file's, by its path from the project's root.
#[derive(Debug, Default)]
pub struct Unresolved {
    keys: BTreeMap<String, BTreeSet<String>>,
}

/// How the tests did on the mutants of a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Score {
    pub caught: u32,
    /// Those that compiled, without the accepted ones.
    pub valid: u32,
    /// Those on the list, tried again: they count for nothing above.
    pub again: u32,
}

impl Score {
    /// Whether there are enough mutants to judge by, and too few were caught.
    pub fn is_below(self, percent: u32) -> bool {
        assert!(self.caught <= self.valid, "only these can be caught");
        assert!(percent <= 100, "the settings refuse more");
        let has_enough = self.valid >= JUDGED_MIN;
        has_enough && u64::from(self.caught) * 100 < u64::from(self.valid) * u64::from(percent)
    }
}

impl Unresolved {
    pub fn load(project_root: &Path) -> Unresolved {
        let text = std::fs::read_to_string(project_root.join(FILE)).unwrap_or_default();
        let mut keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, key) in text.lines().filter_map(|line| line.split_once('\t')) {
            keys.entry(path.to_owned())
                .or_default()
                .insert(key.to_owned());
        }
        assert!(keys.values().all(|of_file| !of_file.is_empty()));
        assert!(keys.len() <= text.lines().count());
        Unresolved { keys }
    }

    /// Adds the listed mutants that this build still has to those that a change made.
    pub fn add_to(&self, build: Build<'_>, targets: &mut Vec<Target>) -> Result<(), String> {
        let mut paths = Vec::new();
        for path in self.keys.keys() {
            if !build.project.is_ignored(path)? {
                paths.push(path.clone());
            }
        }
        let count_before = targets.len();
        for mut found in super::targets(build.project, build.root, build.language, &paths, None)? {
            let path = build.path(&found);
            let listed = &self.keys[&path];
            let text = &found.text;
            found
                .mutants
                .retain(|mutant| listed.contains(&accepted::key(&path, text, mutant)));
            let changed = targets.iter_mut().find(|target| target.path == found.path);
            let Some(changed) = changed else {
                targets.push(found);
                continue;
            };
            found
                .mutants
                .retain(|mutant| !changed.mutants.contains(mutant));
            changed.mutants.extend(found.mutants);
            changed
                .mutants
                .sort_by_key(|mutant| (mutant.start, mutant.end));
        }
        assert!(targets.len() >= count_before, "none is taken away");
        Ok(())
    }

    /// How the tests did on the mutants that aren't on the list: those of the change.
    pub fn score(
        &self,
        build: Build<'_>,
        targets: &[Target],
        tallies: &[Tally],
    ) -> Result<Score, String> {
        assert_eq!(targets.len(), tallies.len());
        let list = accepted::Accepted::load(&build.project.root)?;
        let mut score = Score {
            caught: 0,
            valid: 0,
            again: 0,
        };
        for (target, tally) in targets.iter().zip(tallies) {
            let path = build.path(target);
            let listed = self.keys.get(&path);
            let mut count = |mutant: &Mutant, is_caught: bool| {
                let key = accepted::key(&path, &target.text, mutant);
                if listed.is_some_and(|listed| listed.contains(&key)) {
                    score.again += 1;
                } else if !list.holds(&key) {
                    score.caught += u32::from(is_caught);
                    score.valid += 1;
                }
            };
            for mutant in tally.survivors.iter().chain(&tally.no_coverage) {
                count(mutant, false);
            }
            for mutant in &tally.caught_mutants {
                count(mutant, true);
            }
        }
        assert!(score.caught <= score.valid);
        Ok(score)
    }

    /// Writes what the list will be: what survived this run, and what this build couldn't try.
    /// `settle` puts it in place.
    pub fn update(
        &self,
        build: Build<'_>,
        targets: &[Target],
        tallies: &[Tally],
    ) -> Result<(), String> {
        assert_eq!(targets.len(), tallies.len());
        let root = &build.project.root;
        let list = accepted::Accepted::load(root)?;
        let mut keys = self.keys.clone();
        // A file that is gone takes its mutants with it.
        keys.retain(|path, _| root.join(path).is_file());
        for (target, tally) in targets.iter().zip(tallies) {
            let path = build.path(target);
            let missed = tally.survivors.iter().chain(&tally.no_coverage);
            let missed = missed.map(|mutant| accepted::key(&path, &target.text, mutant));
            let missed: BTreeSet<String> = missed.filter(|key| !list.holds(key)).collect();
            keys.insert(path, missed);
        }
        let mut text = String::new();
        assert!(
            keys.len() >= targets.len().min(1),
            "each target has its entry"
        );
        for (path, of_file) in &keys {
            for key in of_file {
                assert!(!key.contains('\n'), "a mutant is named by one line");
                append(&mut text, format_args!("{path}\t{key}\n"));
            }
        }
        let written = super::replace(&root.join(FILE_NEXT), &text);
        written.map_err(|error| format!("{FILE_NEXT}: {error}"))
    }
}

/// Puts the list that `update` wrote in place when the check passed, and else removes it. A
/// check that fails keeps its base, so the next one makes the same mutants again: were they on
/// the list by then, they would no longer count against the change.
pub fn settle(project_root: &Path, has_passed: bool) -> Result<(), String> {
    assert!(project_root.is_absolute(), "it is the project's root");
    let next = project_root.join(FILE_NEXT);
    if !next.is_file() {
        return Ok(());
    }
    let settled = if has_passed {
        std::fs::rename(&next, project_root.join(FILE))
    } else {
        std::fs::remove_file(&next)
    };
    settled.map_err(|error| format!("{FILE_NEXT}: {error}"))?;
    assert!(!next.exists(), "it was moved or removed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    const TEXT: &str = "fn f(a: u8) -> u8 {\n    a + 2\n}\nfn g(a: u8) -> u8 {\n    a - 3\n}\n";

    fn tally(target: &Target, is_caught: bool) -> Tally {
        let mutants = target.mutants.clone();
        let (caught_mutants, survivors) = if is_caught {
            (mutants, Vec::new())
        } else {
            (Vec::new(), mutants)
        };
        Tally {
            path: target.path.clone(),
            caught: caught_mutants.len(),
            survivors,
            caught_mutants,
            ..Tally::default()
        }
    }

    /// Tries the listed mutants again.
    fn again(list: &Unresolved, build: Build<'_>) -> Vec<Target> {
        let mut targets = Vec::new();
        assert_eq!(list.add_to(build, &mut targets), Ok(()));
        targets
    }

    /// A survivor comes back until it is caught or accepted, or its code goes, and doesn't
    /// count for or against a later change.
    #[test]
    fn survivors_are_tried_again() {
        let dir = TempDir::new("unresolved");
        dir.write("guardian.toml", "languages = [\"rust\"]\n");
        dir.write("src/a.rs", TEXT);
        let root = dir.path().canonicalize().expect("it was just made");
        let project = Project::containing(&root);
        let build = Build {
            project: &project,
            root: &root,
            language: Language::Rust,
        };
        let paths = ["src/a.rs".to_owned()];
        let all = super::super::targets(&project, &root, Language::Rust, &paths, None)
            .expect("the settings are fine");
        assert_eq!(all[0].mutants.len(), 2);
        let missed = [tally(&all[0], false)];
        let none = Unresolved::default();
        let score = |valid, again| {
            Ok(Score {
                caught: 0,
                valid,
                again,
            })
        };
        assert_eq!(none.score(build, &all, &missed), score(2, 0));
        assert_eq!(none.update(build, &all, &missed), Ok(()));
        assert_eq!(settle(&root, true), Ok(()));

        let list = Unresolved::load(&root);
        let targets = again(&list, build);
        assert_eq!(targets[0].mutants, all[0].mutants);
        assert_eq!(
            list.score(build, &targets, &missed),
            score(0, 2),
            "none is new"
        );

        dir.write("src/a.rs", &TEXT.replace("a - 3", "a"));
        let left = again(&list, build);
        assert_eq!(left[0].mutants.len(), 1, "the other's line is gone");
        let key = accepted::key("src/a.rs", &left[0].text, &left[0].mutants[0]);
        dir.write(accepted::FILE, &format!("# No test can see it.\n{key}\n"));
        let update = |is_caught| {
            list.update(build, &left, &[tally(&left[0], is_caught)])?;
            settle(&root, true)
        };
        assert_eq!(update(false), Ok(()));
        assert!(
            again(&Unresolved::load(&root), build).is_empty(),
            "accepted"
        );
        dir.write(accepted::FILE, "");
        assert_eq!(update(false), Ok(()));
        assert_eq!(again(&Unresolved::load(&root), build).len(), 1);
        assert_eq!(update(true), Ok(()));
        assert!(again(&Unresolved::load(&root), build).is_empty(), "caught");
    }

    /// What a failed check found isn't there for the next one, even if that has nothing to try.
    #[test]
    fn a_failed_check_leaves_the_list_as_it_was() {
        let dir = TempDir::new("unresolved-failed");
        let root = dir.path().canonicalize().expect("it was just made");
        dir.write(FILE, "src/a.rs\told\n");
        let settled = |has_passed| {
            assert_eq!(settle(&root, has_passed), Ok(()));
            std::fs::read_to_string(root.join(FILE)).expect("the list stays")
        };
        dir.write(FILE_NEXT, "src/a.rs\tnew\n");
        assert_eq!(settled(false), "src/a.rs\told\n");
        assert_eq!(settled(true), "src/a.rs\told\n", "nothing is waiting");
        dir.write(FILE_NEXT, "src/a.rs\tnew\n");
        assert_eq!(settled(true), "src/a.rs\tnew\n");
    }

    #[test]
    fn a_few_mutants_are_not_judged() {
        let is_below = |caught, valid| {
            let again = 9;
            Score {
                caught,
                valid,
                again,
            }
            .is_below(50)
        };
        assert!(!is_below(0, 3));
        assert!(is_below(0, 4));
        assert!(is_below(1, 4));
        assert!(!is_below(2, 4));
    }
}
