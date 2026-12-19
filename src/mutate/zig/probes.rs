//! Which test binaries a mutant that runs by itself has to be tried in. Most binaries of a
//! layered project are built from a changed file without using what changed in it, and each
//! costs a compile. So before those mutants run, one build per binary, or a few, finds what it
//! uses (`languages::zig::probe`), for all of them at once.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::{Alone, LANGUAGE, Outcome, Target, in_copy};
use crate::languages::zig::probe::{self, Point};
use crate::languages::zig::units::{Unit, Units};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// More rounds than this of taking out what is used, and the rest counts as used too.
const ROUNDS_MAX: usize = 20;

/// Where a job has to be tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Needed {
    /// In every binary that holds its file.
    All,
    /// In the binaries of these names. Nothing uses its code when there are none.
    Only(BTreeSet<String>),
    /// Nowhere: the combined build ran it in every binary that calls it, nothing noticed, and no
    /// binary runs its function while compiling, where the combined build keeps the original.
    Proven,
}

/// Where each job has to be tried.
pub fn needed(
    alone: &Alone<'_>,
    units: &Units,
    copies: &[PathBuf],
    targets: &[Target],
    jobs: &[(usize, usize)],
) -> Vec<Needed> {
    let holding = |file: usize| units.holding(&targets[file].path).count();
    let spared: usize = jobs
        .iter()
        .map(|&(file, _)| holding(file).saturating_sub(1))
        .sum();
    let provable = if alone.chosen.skips_proven {
        jobs.iter()
            .filter(|job| alone.unnoticed.contains_key(job))
            .count()
    } else {
        0
    };
    if spared + provable <= units.units.len() {
        return vec![Needed::All; jobs.len()]; // The builds would cost more than they save.
    }
    let points = points(alone, targets, jobs);
    // Each point once, by file.
    let mut numbers: BTreeMap<(usize, Point), usize> = BTreeMap::new();
    for (&(file, _), point) in jobs.iter().zip(&points) {
        if let Some(point) = point {
            let number = numbers.len();
            numbers.entry((file, *point)).or_insert(number);
        }
    }
    let used: Vec<BTreeSet<usize>> =
        super::combined::in_turn(copies, units.units.len(), |copy, at| {
            used_by(alone, &units.units[at], copy, targets, &numbers)
        });
    jobs.iter()
        .zip(points)
        .map(|(&(file, mutant), point)| {
            let Some(point) = point else {
                return Needed::All;
            };
            let number = numbers[&(file, point)];
            let mut names: BTreeSet<String> = units
                .units
                .iter()
                .zip(&used)
                .filter(|(_, used)| used.contains(&number))
                .map(|(unit, _)| unit.name.clone())
                .collect();
            if let Some(callers) = alone.unnoticed.get(&(file, mutant)) {
                if alone.chosen.skips_proven && names.is_empty() {
                    return Needed::Proven;
                }
                names.extend(callers.iter().cloned());
            }
            Needed::Only(names)
        })
        .collect()
}

/// Where each job's probe goes. One that the combined build ran is known to every binary that
/// calls it at run time, which leaves those that run it while compiling.
fn points(alone: &Alone<'_>, targets: &[Target], jobs: &[(usize, usize)]) -> Vec<Option<Point>> {
    let mut points = vec![None; jobs.len()];
    for (file, target) in targets.iter().enumerate() {
        let places: Vec<usize> = (0..jobs.len()).filter(|&at| jobs[at].0 == file).collect();
        let changes: Vec<(usize, usize, bool)> = places
            .iter()
            .map(|&at| {
                let mutant = &target.mutants[jobs[at].1];
                let ran = alone.unnoticed.contains_key(&jobs[at]);
                (mutant.start, mutant.end, ran)
            })
            .collect();
        if changes.is_empty() {
            continue;
        }
        for (at, point) in places
            .into_iter()
            .zip(probe::points(&target.text, &changes))
        {
            points[at] = point;
        }
    }
    points
}

/// The probes whose code this unit uses: builds it again and again without those that failed,
/// until it compiles. What can't be told counts as used.
fn used_by(
    alone: &Alone<'_>,
    unit: &Unit,
    copy: &Path,
    targets: &[Target],
    numbers: &BTreeMap<(usize, Point), usize>,
) -> BTreeSet<usize> {
    let held: BTreeMap<(usize, Point), usize> = numbers
        .iter()
        .filter(|((file, _), _)| unit.holds(&targets[*file].path))
        .map(|(&place, &number)| (place, number))
        .collect();
    let mut used = BTreeSet::new();
    let mut is_clean = held.is_empty();
    for _ in 0..ROUNDS_MAX {
        if is_clean {
            break;
        }
        let mut probes: BTreeMap<usize, Vec<(Point, usize)>> = BTreeMap::new();
        for (&(file, point), number) in &held {
            let probes = probes.entry(file).or_default();
            if !used.contains(number) {
                probes.push((point, *number));
            }
        }
        let is_written = probes.iter().all(|(&file, probes)| {
            let text = probe::write(&targets[file].text, probes);
            std::fs::write(copy.join(&targets[file].path), text).is_ok()
        });
        if !is_written {
            break;
        }
        let errors = copy.with_extension("stderr");
        let compile = in_copy(alone.build_root, copy, &unit.compile_only());
        let (outcome, output) = super::run_command(
            LANGUAGE,
            copy,
            &mut compile.command(copy),
            alone.chosen.timeout,
            &errors,
        );
        is_clean = outcome == Outcome::Survived;
        let before = used.len();
        used.extend(probe::set_off(&output));
        if !is_clean && used.len() == before {
            break; // It fails for another reason.
        }
    }
    for file in held.keys().map(|&(file, _)| file).collect::<BTreeSet<_>>() {
        let target = &targets[file];
        if let Err(error) = std::fs::write(copy.join(&target.path), &target.text) {
            eprintln!("guardian: couldn't restore {}: {error}", target.path);
        }
    }
    if is_clean {
        used
    } else {
        held.into_values().collect()
    }
}
