//! `guardian-baseline.txt`: the rule violations each file already had when a project
//! adopted guardian. A file fails only when a rule's count rises above its line here.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::finding::Finding;
use crate::registry::{Kind, Registry, id_kind};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE_NAME: &str = "guardian-baseline.txt";

/// The violations allowed, by (rule ID, path).
pub type Baseline = BTreeMap<(String, String), usize>;

/// One file's findings after the baseline: what to show, and notes about counts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub shown: Vec<Finding>,
    /// "R4: 3 found, the baseline allows 2", for each rule over its count.
    pub notes: Vec<String>,
    /// A rule's count fell below its baseline: the baseline can be lowered.
    pub improved: bool,
}

pub fn read(root: &Path) -> Result<Baseline, String> {
    let text = match std::fs::read_to_string(root.join(FILE_NAME)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Baseline::new()),
        Err(error) => return Err(format!("{FILE_NAME}: {error}")),
    };
    parse(&text)
}

/// Lines are `<count> <rule> <path>`; the path comes last so it may contain spaces.
pub fn parse(text: &str) -> Result<Baseline, String> {
    let mut baseline = Baseline::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || {
            format!(
                "{FILE_NAME}:{}: expected `<count> <rule> <path>`",
                index + 1
            )
        };
        let mut fields = line.splitn(3, ' ');
        let count = fields
            .next()
            .and_then(|count| count.parse::<usize>().ok())
            .ok_or_else(bad)?;
        let id = fields
            .next()
            .filter(|id| id_kind(id) == Some(Kind::Rule))
            .ok_or_else(bad)?;
        let path = fields
            .next()
            .filter(|path| !path.is_empty())
            .ok_or_else(bad)?;
        baseline.insert((id.to_owned(), path.to_owned()), count);
    }
    Ok(baseline)
}

/// The baseline text for these files' rule violations. Suggestions are never baselined.
pub fn render(registry: &Registry, files: &[(String, Vec<Finding>)]) -> (String, usize) {
    let mut text = String::from(
        "# Rule violations each file may keep. Lower counts as you fix them; never raise one.\n\
         # Regenerate with: guardian baseline\n\
         # <count> <rule> <path>\n",
    );
    let mut total = 0;
    for (path, findings) in files {
        for (id, count) in counts(findings) {
            let is_rule = registry
                .find(id)
                .is_some_and(|entry| entry.kind == Kind::Rule);
            if is_rule {
                crate::report::append(&mut text, format_args!("{count} {id} {path}\n"));
                total += count;
            }
        }
    }
    (text, total)
}

/// Hides each rule's findings in a file while its count stays within the baseline.
pub fn apply(baseline: &Baseline, path: &str, findings: Vec<Finding>) -> Applied {
    let counts = counts(&findings);
    let mut applied = Applied::default();
    for (&id, &count) in &counts {
        let allowed = baseline
            .get(&(id.to_owned(), path.to_owned()))
            .copied()
            .unwrap_or(0);
        applied.improved |= count < allowed;
        if count > allowed && allowed > 0 {
            applied.notes.push(format!(
                "{id}: {count} found, the baseline allows {allowed}"
            ));
        }
    }
    let over = |finding: &Finding| {
        let allowed = baseline
            .get(&(finding.id.to_owned(), path.to_owned()))
            .copied();
        counts[finding.id] > allowed.unwrap_or(0)
    };
    applied.shown = findings
        .into_iter()
        .filter(|finding| over(finding))
        .collect();
    // A rule that dropped to zero findings has no count left to compare.
    let gone = baseline
        .keys()
        .any(|(id, file)| file == path && !counts.contains_key(id.as_str()));
    applied.improved |= gone;
    applied
}

fn counts(findings: &[Finding]) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for finding in findings {
        *counts.entry(finding.id).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    fn finding(id: &'static str, line: usize) -> Finding {
        Finding::at(id, line, 1, String::new())
    }

    /// A rendered baseline parses back to the same counts, and leaves suggestions out.
    /// Every baseline of up to two rules and every set of up to four findings: a rule's
    /// findings all show when there are more than it allows, and none show otherwise.
    #[test]
    fn apply_matches_counting_for_every_small_case() {
        use crate::testing::{ensure, exhaustive};
        const IDS: [&str; 2] = ["R4", "R7"];
        let (_, is_all) = exhaustive("apply", 8, 1_000_000, |generator| {
            let mut baseline = Baseline::new();
            for id in IDS {
                let allowed = generator.below(4)?;
                if allowed > 0 {
                    baseline.insert((id.to_owned(), "a.zig".to_owned()), allowed);
                }
            }
            let mut findings = Vec::new();
            for line in 1..=generator.below(5)? {
                findings.push(finding(IDS[generator.below(2)?], line));
            }
            let applied = apply(&baseline, "a.zig", findings.clone());
            for id in IDS {
                let count = findings.iter().filter(|finding| finding.id == id).count();
                let allowed = baseline
                    .get(&(id.to_owned(), "a.zig".to_owned()))
                    .copied()
                    .unwrap_or(0);
                let shown = applied
                    .shown
                    .iter()
                    .filter(|finding| finding.id == id)
                    .count();
                let expected = if count > allowed { count } else { 0 };
                ensure(shown == expected, || {
                    format!("{id}: {count} found, {allowed} allowed, {shown} shown")
                })?;
            }
            let improved = IDS.iter().any(|&id| {
                let count = findings.iter().filter(|finding| finding.id == id).count();
                baseline
                    .get(&(id.to_owned(), "a.zig".to_owned()))
                    .is_some_and(|&allowed| count < allowed)
            });
            ensure(applied.improved == improved, || {
                format!("improved is {} for {baseline:?}", applied.improved)
            })
        });
        assert!(is_all, "the bound covers every case");
    }

    #[test]
    fn baselines_round_trip() {
        let registry = registry::load().expect("the shipped registry is valid");
        let files = vec![(
            "src/a b.zig".to_owned(),
            vec![finding("R4", 1), finding("R4", 9), finding("S1", 2)],
        )];
        let (text, total) = render(&registry, &files);
        assert_eq!(total, 2);
        let baseline = parse(&text).expect("a rendered baseline parses");
        assert_eq!(baseline.len(), 1);
        assert_eq!(baseline[&("R4".to_owned(), "src/a b.zig".to_owned())], 2);
    }

    #[test]
    fn malformed_lines_are_rejected() {
        assert!(parse("two R4 a.zig\n").is_err());
        assert!(parse("2 S1 a.zig\n").is_err());
        assert!(parse("2 R4\n").is_err());
    }

    /// A rule's findings stay hidden at or under the baseline, all show above it, and a
    /// fall below it is reported.
    #[test]
    fn apply_hides_counts_within_the_baseline() {
        let baseline = parse("2 R4 a.zig\n").expect("valid");
        let within = apply(&baseline, "a.zig", vec![finding("R4", 1), finding("R4", 2)]);
        assert_eq!(within.shown, Vec::new());
        assert!(!within.improved);
        let over = apply(
            &baseline,
            "a.zig",
            vec![finding("R4", 1), finding("R4", 2), finding("R4", 3)],
        );
        assert_eq!(over.shown.len(), 3);
        assert_eq!(over.notes, ["R4: 3 found, the baseline allows 2"]);
        let fell = apply(&baseline, "a.zig", vec![finding("R4", 1)]);
        assert!(fell.improved);
        assert!(apply(&baseline, "a.zig", Vec::new()).improved);
        assert_eq!(
            apply(&baseline, "b.zig", vec![finding("R4", 1)])
                .shown
                .len(),
            1
        );
    }
}
