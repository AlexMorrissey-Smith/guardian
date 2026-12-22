//! `check`'s mutation step: the functions that changed, and what survived earlier checks.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::config;
use crate::languages::{self, Step};
use crate::mutate;
use crate::mutate::unresolved::{Build, Score, Unresolved};
use crate::project::Project;
use crate::registry::Registry;
use crate::report::{self, Show, append};
use std::path::Path;

/// How the step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mutated {
    Passed,
    /// The tests caught too few of the changes made to what changed.
    TooFewCaught,
    /// Nothing could be tried: the tests fail as they are, say.
    Failed,
}

/// Mutation-tests the functions changed since `base`, and the survivors of earlier checks. A
/// survivor alone doesn't fail the check, since it may be equivalent, but it stays in the report
/// until it is dealt with. Tests that catch less than `[mutate] score_min` of the change do, as
/// do tests that fail before any.
pub fn run(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    base: &str,
    steps: &mut String,
) -> Result<Mutated, String> {
    assert!(build_root.is_absolute(), "tests run in other folders");
    let language = match languages::language_for(project, build_root, Step::Mutation) {
        Ok(language) => language,
        Err(reason) => return Ok(skipped(&reason, steps)),
    };
    let changed = crate::git::changed(&project.root, base, &[".".to_owned()])?;
    let paths = mutate::changed_paths(project, &changed)?;
    let mut targets = mutate::targets(project, build_root, language, &paths, Some(&changed))?;
    let build = Build {
        project,
        root: build_root,
        language,
    };
    let unresolved = Unresolved::load(&project.root);
    unresolved.add_to(build, &mut targets)?;
    assert!(targets.iter().all(|target| !target.path.starts_with('/')));
    if targets.iter().all(|target| target.mutants.is_empty()) {
        unresolved.update(build, &[], &[])?;
        steps.push_str("mutate: nothing changed to mutate\n");
        return Ok(Mutated::Passed);
    }
    if let Some(reason) = super::why_no_tests(language, build_root, &targets)? {
        return Ok(skipped(reason, steps));
    }
    let workers = mutate::default_workers();
    let tested = mutate::run(language, build_root, &targets, workers, false, None);
    let judged = tested.and_then(|tallies| {
        let (summary, files) = mutate::summarize(project, build_root, &targets, &tallies)?;
        let score = unresolved.score(build, &targets, &tallies)?;
        unresolved.update(build, &targets, &tallies)?;
        Ok((summary, files, score))
    });
    let (summary, files, score) = match judged {
        Ok(judged) => judged,
        Err(reason) => return not_run(&reason, project, steps),
    };
    let rendered = report::render(registry, &files, Show::Suggestions, None);
    let (mutated, line) = verdict(score, config::mutation_score_min(build_root)?);
    let survivors = rendered.suggestions;
    let detail = format!(
        "{line}; {survivors} survivor(s), with {} mutant(s) tried again from earlier checks\n\
         {summary}{}",
        score.again, rendered.text
    );
    steps.push_str(&detail);
    eprint!("{detail}");
    Ok(mutated)
}

/// What a run that couldn't be made counts for: nothing, in a project that says it has no tests.
fn not_run(reason: &str, project: &Project, steps: &mut String) -> Result<Mutated, String> {
    assert_ne!(reason, "", "it says why");
    if reason == mutate::NO_TESTS && crate::config::expects_no_tests(&project.root)? {
        let is_meant = "guardian.toml says that there may be no tests";
        return Ok(skipped(is_meant, steps));
    }
    append(steps, format_args!("mutate: fail: {reason}\n"));
    eprintln!("guardian: mutate: {reason}");
    assert!(steps.ends_with('\n'));
    Ok(Mutated::Failed)
}

fn skipped(reason: &str, steps: &mut String) -> Mutated {
    assert!(!reason.contains('\n'), "it is one line of the report");
    append(steps, format_args!("mutate: skipped: {reason}\n"));
    eprintln!("guardian: mutate skipped: {reason}");
    assert!(steps.ends_with('\n'));
    Mutated::Passed
}

/// Whether the tests caught enough of the change, and how the report says so.
fn verdict(score: Score, score_min: u32) -> (Mutated, String) {
    let Score { caught, valid, .. } = score;
    assert!(caught <= valid);
    let of_change = format!("{caught} of the change's {valid} mutant(s) caught");
    let (mutated, line) = if score.is_below(score_min) {
        let line = format!(
            "mutate: fail: {of_change}, and {score_min}% must be: test what survived, or accept it \
             in accepted-mutants.txt with the reason"
        );
        (Mutated::TooFewCaught, line)
    } else {
        (Mutated::Passed, format!("mutate: pass: {of_change}"))
    };
    assert!(line.starts_with("mutate: "));
    (mutated, line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_few_caught_fails() {
        let of = |caught, score_min| {
            let score = Score {
                caught,
                valid: 7,
                again: 0,
            };
            verdict(score, score_min)
        };
        assert_eq!(of(0, 50).0, Mutated::TooFewCaught);
        assert!(of(0, 50).1.starts_with("mutate: fail: 0 of the change's 7"));
        assert_eq!(of(4, 50).0, Mutated::Passed);
        assert_eq!(of(0, 0).0, Mutated::Passed);
    }
}
