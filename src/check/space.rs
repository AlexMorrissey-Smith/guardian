//! A limit on what guardian's own Rust builds take on disk, for a project that sets one:
//! `gigabytes_max = 20` under `[builds]` in `guardian.toml`. Past it, whole builds go, largest
//! first, and the next check that needs one makes it again. There is none by default, since a
//! limit below what the project needs costs a full build every time.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::languages::rust::cargo;
use std::path::{Path, PathBuf};

/// More folders than this in one build, and what was counted by then is its size.
const FOLDERS_MAX: usize = 10_000_000;

/// Removes builds until the rest are within the project's limit.
pub fn keep_to_limit(project_root: &Path, build_root: &Path) -> Result<(), String> {
    assert!(build_root.starts_with(project_root));
    let Some(bytes_max) = crate::config::build_bytes_max(build_root)? else {
        return Ok(());
    };
    assert!(bytes_max > 0, "the settings refuse no room at all");
    let builds = cargo::own_builds(project_root, build_root)?;
    let builds = builds.into_iter().map(|path| (size(&path), path));
    for path in excess(builds.collect(), bytes_max) {
        eprintln!(
            "guardian: removing {}: guardian's builds are over `gigabytes_max`",
            path.display()
        );
        crate::mutate::remove_directory(&path);
    }
    Ok(())
}

/// The largest builds, as many as must go for the rest to fit.
fn excess(mut builds: Vec<(u64, PathBuf)>, bytes_max: u64) -> Vec<PathBuf> {
    builds.sort();
    let mut total: u64 = builds.iter().map(|(bytes, _)| bytes).sum();
    let mut removed = Vec::new();
    for (bytes, path) in builds.iter().rev() {
        if total <= bytes_max {
            break;
        }
        total -= bytes;
        removed.push(path.clone());
    }
    assert!(total <= bytes_max, "with none left, nothing is used");
    assert!(removed.len() <= builds.len());
    removed
}

/// What the files under `folder` add up to.
fn size(folder: &Path) -> u64 {
    assert!(folder.is_absolute());
    let mut pending = vec![folder.to_path_buf()];
    let mut total = 0;
    for _ in 0..FOLDERS_MAX {
        let Some(next) = pending.pop() else {
            break;
        };
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            // A file removed while it is counted takes no space.
            let Ok(found) = entry.metadata() else {
                continue;
            };
            if found.is_dir() {
                pending.push(entry.path());
            } else {
                total += found.len();
            }
        }
    }
    assert!(pending.len() < FOLDERS_MAX);
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_builds_go_first() {
        let builds = || vec![(3, "/a".into()), (9, "/b".into()), (5, "/c".into())];
        assert_eq!(excess(builds(), 17), Vec::<PathBuf>::new());
        assert_eq!(excess(builds(), 16), [PathBuf::from("/b")]);
        assert_eq!(
            excess(builds(), 7),
            [PathBuf::from("/b"), PathBuf::from("/c")]
        );
        assert_eq!(excess(builds(), 0).len(), 3);
    }

    /// Only guardian's builds go, and only past the limit.
    #[test]
    fn builds_past_the_limit_are_removed() {
        let dir = crate::testing::TempDir::new("space");
        let root = dir.path();
        dir.write(".guardian/rust/ir-target/a", "12345");
        dir.write(".guardian/rust/ir-target/b/c", "123");
        assert_eq!(size(&root.join(".guardian/rust/ir-target")), 8);
        assert_eq!(keep_to_limit(root, root), Ok(()));
        dir.write("guardian.toml", "[builds]\ngigabytes_max = 1\n");
        assert_eq!(keep_to_limit(root, root), Ok(()));
        assert!(root.join(".guardian/rust/ir-target/a").is_file());
    }
}
