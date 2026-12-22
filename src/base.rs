//! What `guardian check` compares with when no `--base` is given.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::git;
use std::path::Path;

/// The branches taken for the main one where the remote doesn't say, in this order.
const MAIN_BRANCHES: [&str; 3] = ["refs/remotes/origin/HEAD", "main", "master"];

/// A commit to compare with, and why that one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    pub commit: String,
    pub why: &'static str,
}

/// The commit of the last check that passed, else what the check that failed since compared with,
/// so that committing what failed doesn't hide it.
///
/// With neither: on a branch, where it left the main one; on the main one, the commit that opted
/// in to guardian, since what was there before is the baseline's to record; else `HEAD`. Never a
/// whole history, which would mutate all of an old project the first time.
pub fn choose(root: &Path, last_pass: Option<String>, failed: Option<String>) -> Base {
    assert!(
        root.is_absolute(),
        "git runs in the project, wherever guardian does"
    );
    if let Some(commit) = last_pass.filter(|commit| is_commit(root, commit)) {
        let why = "the last check that passed";
        return Base { commit, why };
    }
    let is_usable = |name: &String| name == git::EMPTY_TREE || is_commit(root, name);
    if let Some(commit) = failed.filter(is_usable) {
        let why = "what the last check, which failed, compared with";
        return Base { commit, why };
    }
    let Some(head) = git::head(root) else {
        let commit = git::EMPTY_TREE.to_owned();
        let why = "nothing is committed yet, so everything is new";
        return Base { commit, why };
    };
    assert!(!head.is_empty(), "a commit has a name");
    if let Some(commit) = left_main(root, &head) {
        let why = "where this branch left the main one";
        return Base { commit, why };
    }
    if let Some(commit) = opted_in(root) {
        let why = "the commit that opted in to guardian";
        return Base { commit, why };
    }
    let why = "the last commit, as no check has passed here";
    Base { commit: head, why }
}

fn is_commit(root: &Path, name: &str) -> bool {
    git::run(root, &["cat-file", "-e", &format!("{name}^{{commit}}")]).is_ok()
}

/// Where `head` left the main branch. None on the main branch, or when none is found.
fn left_main(root: &Path, head: &str) -> Option<String> {
    assert!(is_commit(root, head), "it was read from git");
    let main = MAIN_BRANCHES.iter().find(|name| is_commit(root, name))?;
    let shared = git::run(root, &["merge-base", main, "HEAD"]).ok()?;
    let shared = shared.trim();
    assert!(
        !shared.contains('\n'),
        "git gives one merge base unless asked for all"
    );
    (!shared.is_empty() && shared != head).then(|| shared.to_owned())
}

/// The earlier of the commits that added guardian's two marks: a `guardian.toml`, and its title
/// in AGENTS.md. None while neither is committed.
fn opted_in(root: &Path) -> Option<String> {
    assert!(git::head(root).is_some(), "there is a history to read");
    let first = |arguments: &[&str]| {
        let listed = git::run(root, arguments).ok()?;
        listed.lines().last().map(str::to_owned)
    };
    let format = "--format=%H";
    let settings = first(&["log", format, "--diff-filter=A", "--", crate::config::FILE]);
    let agents = first(&["log", format, "-S(guardian)", "--", "AGENTS.md"]);
    let found = [&settings, &agents];
    assert!(found.into_iter().flatten().all(|commit| !commit.is_empty()));
    match (settings, agents) {
        (Some(settings), Some(agents)) => {
            let is_earlier = ["merge-base", "--is-ancestor", &agents, &settings];
            let agents_first = git::run(root, &is_earlier).is_ok();
            Some(if agents_first { agents } else { settings })
        }
        (settings, agents) => settings.or(agents),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn commit(dir: &TempDir, path: &str, text: &str) -> String {
        dir.write(path, text);
        dir.git(&["add", "-A"]);
        dir.git(&["commit", "-qm", path]);
        git::head(dir.path()).expect("it was committed")
    }

    /// Each step of an old project's life with guardian, and the base a first check then has.
    #[test]
    fn a_first_check_leaves_old_history_out() {
        let dir = TempDir::new("base");
        let chosen = || choose(dir.path(), None, None).commit;
        dir.git(&["init", "-q", "-b", "main"]);
        assert_eq!(chosen(), git::EMPTY_TREE);
        let first = commit(&dir, "a.zig", "const a = 1;\n");
        let old = commit(&dir, "b.zig", "const b = 1;\n");
        assert_eq!(chosen(), old, "nothing opted in");
        dir.write("guardian.toml", "");
        assert_eq!(chosen(), old, "the opt-in isn't committed");
        let opted = commit(&dir, "guardian.toml", "");
        commit(&dir, "guardian.toml", "languages = [\"zig\"]\n");
        let latest = commit(&dir, "c.zig", "const c = 1;\n");
        assert_eq!(chosen(), opted, "what came after it is checked");
        dir.git(&["switch", "-qc", "work"]);
        commit(&dir, "d.zig", "const d = 1;\n");
        assert_eq!(chosen(), latest, "a branch is checked from where it left");
        let after = |pass: &str, failed: &str| {
            choose(dir.path(), Some(pass.to_owned()), Some(failed.to_owned())).commit
        };
        assert_eq!(
            after(&old, &first),
            old,
            "a pass counts for more than a failure"
        );
        assert_eq!(after("0123456789", &first), first, "a commit can be gone");
        assert_eq!(after("0123456789", git::EMPTY_TREE), git::EMPTY_TREE);
        assert_eq!(after("0123456789", "0123456789"), latest);
    }

    #[test]
    fn the_earlier_mark_is_the_opt_in() {
        let dir = TempDir::new("base-marks");
        dir.git(&["init", "-q", "-b", "main"]);
        commit(&dir, "AGENTS.md", "# House rules\n");
        let agents = commit(&dir, "AGENTS.md", "# AGENTS.md: Zig rules (guardian)\n");
        commit(&dir, "guardian.toml", "");
        assert_eq!(opted_in(dir.path()), Some(agents));
        assert_eq!(
            left_main(dir.path(), &git::head(dir.path()).expect("a commit")),
            None
        );
    }
}
