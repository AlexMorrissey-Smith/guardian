//! One machine's share of a whole mutation run, as `--shard 2/8`: every machine works out the same
//! shares from the same sources, and takes its own. `mutate --merge` then puts the results
//! together, and the same command without `--shard` reports them all.
//!
//! What is built together goes together, so that no two machines build the same thing: a Rust
//! package, or a Zig file. A package with more mutants than a machine's fair share is divided by
//! file, since otherwise it would hold the others up.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::Target;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// More machines than this is a mistake.
const COUNT_MAX: usize = 10_000;

/// Share `number` of `count`, from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shard {
    number: usize,
    count: usize,
}

/// Reads `2/8`.
pub fn parse(text: &str) -> Option<Shard> {
    let (number, count) = text.split_once('/')?;
    let shard = Shard {
        number: number.parse().ok()?,
        count: count.parse().ok()?,
    };
    let is_real = shard.count <= COUNT_MAX && (1..=shard.count).contains(&shard.number);
    assert!(!is_real || shard.number <= COUNT_MAX);
    assert!(!is_real || shard.number > 0, "the first is 1");
    is_real.then_some(shard)
}

/// The targets in this share. `units` names what each is built with.
pub fn take(targets: Vec<Target>, units: &[String], shard: Shard) -> Vec<Target> {
    assert_eq!(targets.len(), units.len());
    let weights: Vec<usize> = targets.iter().map(|target| target.mutants.len()).collect();
    let paths: Vec<&str> = targets.iter().map(|target| target.path.as_str()).collect();
    let shares = shares(&paths, units, &weights, shard.count);
    assert_eq!(shares.len(), targets.len());
    let chosen = targets.into_iter().zip(shares);
    let chosen = chosen.filter(|(_, share)| share + 1 == shard.number);
    chosen.map(|(target, _)| target).collect()
}

/// The share that each file is in, from 0: the largest units first, each to the share with the
/// least so far.
fn shares(paths: &[&str], units: &[String], weights: &[usize], count: usize) -> Vec<usize> {
    assert!(count > 0, "someone does the work");
    let fair = weights.iter().sum::<usize>().div_ceil(count);
    let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
    for (unit, weight) in units.iter().zip(weights) {
        *totals.entry(unit).or_default() += weight;
    }
    let mut groups: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (file, unit) in units.iter().enumerate() {
        let inside = if totals[unit.as_str()] > fair {
            paths[file]
        } else {
            ""
        };
        groups.entry((unit, inside)).or_default().push(file);
    }
    let weigh = |files: &[usize]| files.iter().map(|&file| weights[file]).sum::<usize>();
    let mut groups: Vec<Vec<usize>> = groups.into_values().collect();
    groups.sort_by_key(|files| Reverse(weigh(files))); // Stable, so equal ones stay in order.
    let mut loads = vec![0; count];
    let mut shares = vec![0; paths.len()];
    for files in groups {
        let lightest = (0..count).min_by_key(|&share| loads[share]).unwrap_or(0);
        loads[lightest] += weigh(&files);
        for file in files {
            shares[file] = lightest;
        }
    }
    assert_eq!(loads.iter().sum::<usize>(), weights.iter().sum::<usize>());
    shares
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shards_are_read() {
        assert_eq!(
            parse("2/8"),
            Some(Shard {
                number: 2,
                count: 8
            })
        );
        assert_eq!(
            parse("1/1"),
            Some(Shard {
                number: 1,
                count: 1
            })
        );
        for wrong in ["0/8", "9/8", "1/0", "2", "a/b", "1/10001"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }

    /// Small packages stay whole, one with more than its share is divided, and every file is in
    /// one share.
    #[test]
    fn packages_stay_together_unless_too_large() {
        let paths = ["a/1", "a/2", "b/1", "b/2", "b/3", "c/1"];
        let units = ["a", "a", "b", "b", "b", "c"].map(str::to_owned);
        let shares = shares(&paths, &units, &[2, 2, 10, 10, 10, 1], 3);
        assert_eq!(shares[0], shares[1], "a is small");
        let mut large = shares[2..5].to_vec();
        large.sort_unstable();
        assert_eq!(large, [0, 1, 2], "b is most of the work");
        assert!(shares.iter().all(|&share| share < 3));
        let even = super::shares(&paths[..4], &units[..4], &[2; 4], 2);
        assert_eq!(even, [0, 0, 1, 1], "a fair share exactly isn't too large");
    }

    #[test]
    fn the_shares_make_up_the_whole() {
        let target = |path: &str| Target {
            path: path.to_owned(),
            text: String::new(),
            mutants: crate::languages::mutants(
                crate::registry::Language::Rust,
                path,
                "fn f(a: u8) -> u8 { a + 2 }\n",
            ),
        };
        let all = ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"];
        let mut found = Vec::new();
        for number in 1..=3 {
            let targets: Vec<Target> = all.iter().map(|path| target(path)).collect();
            let units = all.map(str::to_owned);
            let taken = take(targets, &units, Shard { number, count: 3 });
            assert!((1..=2).contains(&taken.len()), "{}", taken.len());
            found.extend(taken.into_iter().map(|one| one.path));
        }
        found.sort();
        assert_eq!(found, all);
    }
}
