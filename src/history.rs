//! What each `guardian report` found, kept so the next report can say what changed: one
//! small JSON snapshot per run under `.guardian/history/`, causes and counts only, so a
//! finding that moves a line is not new.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::registry::{Effort, Tier};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where the snapshots are, from the project's root.
pub const DIR: &str = ".guardian/history";
/// The snapshots kept; older ones are deleted as new ones are written.
const KEPT_MAX: usize = 200;
/// The snapshot format; a snapshot in another format is skipped.
const FORMAT: u32 = 1;
/// The totals the trend shows, newest last.
pub const TREND_MAX: usize = 8;

/// One cause and how many findings it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub source: String,
    pub pattern: String,
    pub tier: Tier,
    pub effort: Effort,
    pub count: usize,
}

impl Entry {
    fn key(&self) -> (&str, &str, &str) {
        (&self.id, &self.source, &self.pattern)
    }
}

/// What one report found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub format: u32,
    /// Seconds since the Unix epoch.
    pub time: u64,
    /// The commit checked out, if the project is in git.
    pub commit: Option<String>,
    pub entries: Vec<Entry>,
}

impl Snapshot {
    pub fn new(time: u64, commit: Option<String>, mut entries: Vec<Entry>) -> Snapshot {
        entries.sort_by(|a, b| a.key().cmp(&b.key()));
        Snapshot {
            format: FORMAT,
            time,
            commit,
            entries,
        }
    }

    pub fn total(&self) -> usize {
        self.entries.iter().map(|entry| entry.count).sum()
    }

    pub fn tier_total(&self, tier: Tier) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.tier == tier)
            .map(|entry| entry.count)
            .sum()
    }
}

/// A cause whose count changed: from `before` to `after`, either 0 when new or fixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub entry: Entry,
    pub before: usize,
    pub after: usize,
}

/// What changed since an earlier report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Since {
    /// When the earlier report ran, and at which commit.
    pub time: u64,
    pub commit: Option<String>,
    pub tiers: Vec<(Tier, usize, usize)>,
    /// Causes that are new, fixed, worse or better; the largest moves first.
    pub changes: Vec<Change>,
    /// Totals of the last reports, oldest first, this one last.
    pub trend: Vec<usize>,
}

impl Since {
    pub fn new_causes(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|change| change.before == 0)
    }

    pub fn fixed_causes(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|change| change.after == 0)
    }

    pub fn moved_causes(&self) -> impl Iterator<Item = &Change> {
        self.changes
            .iter()
            .filter(|change| change.before > 0 && change.after > 0)
    }
}

/// A cause's entry in the earlier snapshot and in the later one.
type Pair<'a> = (Option<&'a Entry>, Option<&'a Entry>);

/// What changed between `before` and `after`.
pub fn compare(before: &Snapshot, after: &Snapshot, trend: Vec<usize>) -> Since {
    let mut counts: BTreeMap<(&str, &str, &str), Pair<'_>> = BTreeMap::new();
    for entry in &before.entries {
        counts.entry(entry.key()).or_default().0 = Some(entry);
    }
    for entry in &after.entries {
        counts.entry(entry.key()).or_default().1 = Some(entry);
    }
    let mut changes: Vec<Change> = counts
        .into_values()
        .filter_map(|pair| {
            let (old, new) = pair;
            let (then, now) = (
                old.map_or(0, |entry| entry.count),
                new.map_or(0, |entry| entry.count),
            );
            let entry = new.or(old)?.clone();
            (then != now).then_some(Change {
                entry,
                before: then,
                after: now,
            })
        })
        .collect();
    pair_reworded(&mut changes);
    changes.sort_by_key(|change| {
        (
            change.entry.tier,
            std::cmp::Reverse(change.before.abs_diff(change.after)),
        )
    });
    let tiers = [Tier::Breaks, Tier::Structure, Tier::Style]
        .into_iter()
        .map(|tier| (tier, before.tier_total(tier), after.tier_total(tier)))
        .collect();
    Since {
        time: before.time,
        commit: before.commit.clone(),
        tiers,
        changes,
        trend,
    }
}

/// One cause can be worded two ways: when a new variant joins it, the report blanks the
/// word they differ in. A fixed cause and a new one that differ only where one says `…`
/// are one cause, whose count moved.
fn pair_reworded(changes: &mut Vec<Change>) {
    let mut index = 0;
    while index < changes.len() {
        let partner = (changes[index].after == 0)
            .then(|| {
                changes.iter().position(|other| {
                    other.before == 0
                        && other.entry.id == changes[index].entry.id
                        && other.entry.source == changes[index].entry.source
                        && same_cause(&other.entry.pattern, &changes[index].entry.pattern)
                })
            })
            .flatten();
        let Some(partner) = partner else {
            index += 1;
            continue;
        };
        changes[partner].before = changes[index].before;
        changes.remove(index);
    }
    changes.retain(|change| change.before != change.after);
}

/// The two patterns have the same words, except where either has `…`.
fn same_cause(a: &str, b: &str) -> bool {
    let (left, right): (Vec<&str>, Vec<&str>) = (a.split(' ').collect(), b.split(' ').collect());
    left.len() == right.len()
        && left
            .iter()
            .zip(&right)
            .all(|(x, y)| x == y || *x == "…" || *y == "…")
}

/// The snapshots under `root`, oldest first, with their paths. Unreadable ones, and ones
/// in another format, are skipped: history informs, it never stops a report.
fn read_all(root: &Path) -> Vec<(PathBuf, Snapshot)> {
    let Ok(listing) = std::fs::read_dir(root.join(DIR)) else {
        return Vec::new();
    };
    let mut snapshots: Vec<(PathBuf, Snapshot)> = listing
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            let snapshot: Snapshot = serde_json::from_str(&text).ok()?;
            (snapshot.format == FORMAT).then_some((path, snapshot))
        })
        .collect();
    snapshots.sort_by(|a, b| (a.1.time, &a.0).cmp(&(b.1.time, &b.0)));
    snapshots
}

/// Records `current` and says what changed since the last report that found something
/// different. A report that finds the same as the last one writes nothing, so running it
/// twice still shows the last change.
pub fn record(root: &Path, current: &Snapshot) -> Result<Option<Since>, String> {
    let mut snapshots = read_all(root);
    let unchanged = snapshots
        .last()
        .is_some_and(|(_, last)| last.entries == current.entries);
    if unchanged {
        // Compare with the change before this repeat.
        snapshots.pop();
    } else {
        write(root, current)?;
        prune(&snapshots);
    }
    let mut trend: Vec<usize> = snapshots
        .iter()
        .rev()
        .take(TREND_MAX - 1)
        .map(|(_, snapshot)| snapshot.total())
        .collect();
    trend.reverse();
    trend.push(current.total());
    Ok(snapshots
        .last()
        .map(|(_, before)| compare(before, current, trend)))
}

fn write(root: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let dir = root.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    // Two reports in one second get distinct names; KEPT_MAX bounds the search.
    let path = (0..=KEPT_MAX)
        .map(|attempt| match attempt {
            0 => dir.join(format!("{}.json", snapshot.time)),
            _ => dir.join(format!("{}-{attempt}.json", snapshot.time)),
        })
        .find(|path| !path.exists())
        .ok_or_else(|| format!("{}: no free name for a snapshot", dir.display()))?;
    let text = serde_json::to_string(snapshot).map_err(|error| error.to_string())?;
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Deletes the oldest snapshots past `KEPT_MAX`, counting the one just written.
fn prune(earlier: &[(PathBuf, Snapshot)]) {
    let excess = (earlier.len() + 1).saturating_sub(KEPT_MAX);
    for (path, _) in earlier.iter().take(excess) {
        // A snapshot that can't be deleted is only kept longer.
        let _kept = std::fs::remove_file(path);
    }
}

/// Seconds since the Unix epoch, or 0 on a clock set before it.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// `3 hours ago`, from two times in seconds.
pub fn ago(then: u64, now: u64) -> String {
    const UNITS: [(u64, &str); 4] = [
        (86_400, "day"),
        (3_600, "hour"),
        (60, "minute"),
        (1, "second"),
    ];
    let elapsed = now.saturating_sub(then);
    let (size, unit) = UNITS
        .into_iter()
        .find(|&(size, _)| elapsed >= size)
        .unwrap_or((1, "second"));
    let count = elapsed / size;
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, pattern: &str, tier: Tier, count: usize) -> Entry {
        Entry {
            id: id.to_owned(),
            source: "lint".to_owned(),
            pattern: pattern.to_owned(),
            tier,
            effort: Effort::Design,
            count,
        }
    }

    #[test]
    fn compare_names_new_fixed_and_moved_causes() {
        let before = Snapshot::new(
            100,
            Some("aaa".to_owned()),
            vec![
                entry("R4", "too long", Tier::Structure, 5),
                entry("R7", "unhandled", Tier::Breaks, 2),
                entry("R11", "wide", Tier::Style, 9),
            ],
        );
        let after = Snapshot::new(
            200,
            None,
            vec![
                entry("R4", "too long", Tier::Structure, 3),
                entry("R6", "global", Tier::Structure, 1),
                entry("R11", "wide", Tier::Style, 9),
            ],
        );
        let since = compare(&before, &after, vec![16, 13]);
        assert!(same_cause("a … `…`", "a static `…`"));
        assert!(!same_cause("a static `…`", "a global `…`"));
        let ids = |changes: Vec<&Change>| -> Vec<String> {
            changes
                .iter()
                .map(|change| change.entry.id.clone())
                .collect()
        };
        assert_eq!(ids(since.new_causes().collect()), ["R6"]);
        assert_eq!(ids(since.fixed_causes().collect()), ["R7"]);
        assert_eq!(ids(since.moved_causes().collect()), ["R4"]);
        assert_eq!(
            since.tiers,
            [
                (Tier::Breaks, 2, 0),
                (Tier::Structure, 5, 4),
                (Tier::Style, 9, 9)
            ]
        );
        assert_eq!(since.changes.len(), 3, "an unchanged cause isn't a change");
    }

    #[test]
    fn record_skips_a_repeat_and_compares_with_the_last_change() {
        let dir = crate::testing::TempDir::new("history-record");
        let first = Snapshot::new(100, None, vec![entry("R4", "long", Tier::Structure, 5)]);
        let second = Snapshot::new(200, None, vec![entry("R4", "long", Tier::Structure, 3)]);
        assert_eq!(record(dir.path(), &first).expect("recorded"), None);
        let since = record(dir.path(), &second)
            .expect("recorded")
            .expect("one before");
        assert_eq!((since.time, since.trend.clone()), (100, vec![5, 3]));
        let mut again = second.clone();
        again.time = 300;
        let repeat = record(dir.path(), &again)
            .expect("recorded")
            .expect("one before");
        assert_eq!(
            repeat.time, 100,
            "a repeat compares with the change before it"
        );
        assert_eq!(read_all(dir.path()).len(), 2, "a repeat writes nothing");
    }

    #[test]
    fn a_reworded_cause_is_one_cause() {
        let before = Snapshot::new(
            1,
            None,
            vec![entry("R6", "a static `…`", Tier::Structure, 2)],
        );
        let after = Snapshot::new(2, None, vec![entry("R6", "a … `…`", Tier::Structure, 3)]);
        let since = compare(&before, &after, Vec::new());
        assert_eq!(since.changes.len(), 1, "{since:?}");
        assert_eq!((since.changes[0].before, since.changes[0].after), (2, 3));
    }

    #[test]
    fn ago_names_the_largest_unit() {
        assert_eq!(ago(0, 7_300), "2 hours ago");
        assert_eq!(ago(0, 86_400), "1 day ago");
        assert_eq!(ago(10, 10), "0 seconds ago");
    }
}
