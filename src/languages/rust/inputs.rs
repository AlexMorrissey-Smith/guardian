//! What each package's tests are made from, as one hash per package: its own files, those of the
//! members it needs, however far down, and the files that every package shares. While that hash is
//! the same, its tests give the same answer, so `check` needn't run them again, and mutation
//! testing can keep what it found.
//!
//! - A file belongs to the innermost member whose folder holds it. One in no member's folder is
//!   shared, as are `Cargo.lock`, the manifests, which decide each other's features, and the
//!   toolchain, cargo and nextest settings at the root.
//! - The files are those git lists, and single files it ignores, such as `.env` or generated
//!   source. What is in a folder that git ignores isn't seen. Neither is a file of another package
//!   that a test reads without depending on it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::cargo::Workspace;
use crate::git::{self, Fingerprint};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// More files than this in one workspace, and nothing is kept.
const FILES_MAX: usize = 2_000_000;
/// At the workspace's root, what decides how every package is built or tested.
const SHARED: [&str; 5] = [
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "guardian.toml",
];
const SHARED_FOLDERS: [&str; 2] = [".cargo/", ".config/"];
/// guardian's own lists, which no test reads: it asks for them to be changed.
const LISTS: [&str; 2] = ["guardian-baseline.txt", "accepted-mutants.txt"];

/// A workspace's hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inputs {
    /// By package.
    pub packages: BTreeMap<String, String>,
    /// Of everything.
    pub whole: String,
}

/// Reads and hashes the workspace's files, and those of the folders outside it that its members
/// name by path. What those name in turn isn't followed.
pub fn read(workspace: &Workspace) -> Result<Inputs, String> {
    assert!(workspace.root.is_absolute());
    let paths = files(&workspace.root)?;
    assert!(paths.is_sorted(), "the order is part of the hash");
    let hashes = git::hash_files(&workspace.root, &paths);
    let found = paths.into_iter().zip(hashes);
    // One that is deleted is still listed until that is committed.
    let found = found.filter_map(|(path, hash)| Some((path, hash?)));
    let mut outside = Fingerprint::new();
    for path in &workspace.outside {
        assert!(!path.starts_with(&workspace.root), "it is hashed once");
        outside.folder(path);
    }
    of(workspace, &found.collect(), &outside.hex())
}

/// The files under `root`, from there. Without git, all but build outputs.
fn files(root: &Path) -> Result<Vec<String>, String> {
    let listing = ["ls-files", "-z", "--others", "--exclude-standard"];
    let mut files = BTreeSet::new();
    if let Ok(listed) = git::run(root, &[&listing[..], &["--cached"]].concat()) {
        // A folder that is ignored whole is one line, which ends in a slash.
        let ignored = git::run(
            root,
            &[&listing[..], &["--ignored", "--directory"]].concat(),
        )?;
        let ignored = ignored.split('\0').filter(|path| !path.ends_with('/'));
        let all = listed.split('\0').chain(ignored);
        files.extend(all.filter(|path| !path.is_empty()).map(str::to_owned));
    } else {
        git::collect_files(root, root, &mut files);
        if files.len() >= git::FILES_MAX {
            return Err(format!(
                "too many files in {} to keep up with",
                root.display()
            ));
        }
    }
    files.retain(|path| {
        let mut parts = path.split('/');
        !parts.any(|part| crate::languages::GENERATED_DIRECTORIES.contains(&part))
            && !crate::languages::is_in_cargo_output(root, path)
            && !LISTS.contains(&path.as_str())
    });
    if files.len() > FILES_MAX {
        return Err(format!("more than {FILES_MAX} files in {}", root.display()));
    }
    assert!(files.iter().all(|path| !path.starts_with('/')));
    Ok(files.into_iter().collect())
}

/// The hashes, from that of each file.
fn of(
    workspace: &Workspace,
    files: &BTreeMap<String, String>,
    outside: &str,
) -> Result<Inputs, String> {
    let mut folders: BTreeMap<&Path, &str> = BTreeMap::new();
    let mut manifests = BTreeSet::new();
    for package in &workspace.packages {
        if package.manifest.is_absolute() {
            return Err(format!(
                "{} is outside the workspace's folder",
                package.name
            ));
        }
        let folder = package.manifest.parent().unwrap_or(Path::new(""));
        folders.insert(folder, &package.name);
        manifests.insert(package.manifest.as_path());
    }
    assert_eq!(manifests.len(), workspace.packages.len());
    let mut shared = Fingerprint::new();
    shared.update(outside.as_bytes());
    let mut whole = shared.clone();
    let mut own: BTreeMap<&str, Fingerprint> = BTreeMap::new();
    for (path, hash) in files {
        let place = Path::new(path);
        let is_shared = SHARED.contains(&path.as_str())
            || SHARED_FOLDERS.iter().any(|folder| path.starts_with(folder))
            || manifests.contains(place);
        let mut above = place.ancestors().skip(1);
        let owner = above.find_map(|folder| folders.get(folder));
        let hashes = match owner.filter(|_| !is_shared) {
            Some(package) => own.entry(package).or_default(),
            None => &mut shared,
        };
        for counted in [hashes, &mut whole] {
            counted.update(path.as_bytes());
            counted.update(hash.as_bytes());
        }
    }
    let own: BTreeMap<&str, String> = own.iter().map(|(name, hash)| (*name, hash.hex())).collect();
    let shared = shared.hex();
    let packages = workspace.packages.iter().map(|package| {
        let mut all = Fingerprint::new();
        all.update(shared.as_bytes());
        for name in needed(workspace, &package.name) {
            all.update(name.as_bytes());
            all.update(own.get(name).map_or("", String::as_str).as_bytes());
        }
        (package.name.clone(), all.hex())
    });
    let packages: BTreeMap<String, String> = packages.collect();
    assert!(packages.len() <= workspace.packages.len());
    assert!(own.len() <= packages.len(), "only members have files");
    Ok(Inputs {
        packages,
        whole: whole.hex(),
    })
}

/// The package and every member it needs, however far down.
fn needed<'a>(workspace: &'a Workspace, package: &'a str) -> BTreeSet<&'a str> {
    let mut found = BTreeSet::from([package]);
    let mut pending = vec![package];
    // Each member is pushed once, when it is first found.
    for _ in 0..workspace.packages.len() {
        let Some(name) = pending.pop() else {
            break;
        };
        let mut members = workspace.packages.iter();
        let Some(member) = members.find(|member| member.name == name) else {
            continue;
        };
        let new = member.needs.iter().filter(|need| found.insert(need));
        pending.extend(new.map(String::as_str));
    }
    assert!(pending.is_empty(), "there are no more members than that");
    assert!(found.contains(package));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::rust::cargo::Package;
    use crate::testing::TempDir;

    /// `app` needs `core`, which needs `base`; `tool` needs nothing.
    fn workspace(dir: &TempDir) -> Workspace {
        let member = |name: &str, needs: &[&str]| Package {
            name: name.to_owned(),
            has_own_lints: false,
            has_own_harness: false,
            manifest: format!("{name}/Cargo.toml").into(),
            targets: Vec::new(),
            needs: needs.iter().map(|&need| need.to_owned()).collect(),
        };
        Workspace {
            root: dir.path().to_path_buf(),
            packages: vec![
                member("app", &["core"]),
                member("base", &["app"]),
                member("core", &["base"]),
                member("tool", &[]),
            ],
            is_workspace: true,
            has_release_safe: false,
            has_lock: true,
            target_directory: dir.path().join("target"),
            outside: Vec::new(),
        }
    }

    /// The packages whose hash differs once `path` holds `text`.
    fn changed_by(dir: &TempDir, workspace: &Workspace, path: &str, text: &str) -> Vec<String> {
        let before = read(workspace).expect("the files are listed");
        dir.write(path, text);
        let after = read(workspace).expect("the files are listed");
        let changed = before.packages.iter();
        let changed = changed.filter(|(name, hash)| after.packages[*name] != **hash);
        let changed: Vec<String> = changed.map(|(name, _)| name.clone()).collect();
        assert_eq!(before.whole != after.whole, before != after);
        changed
    }

    /// An edit counts for its package and those that need it, and a shared file for all. The
    /// circle that a test's dependency can make ends.
    #[test]
    fn an_edit_counts_where_it_can_matter() {
        let dir = TempDir::new("inputs");
        dir.git(&["init", "-q"]);
        dir.write(".gitignore", "/target\n/data/\n.env\n");
        dir.write("Cargo.toml", "[workspace]\n");
        let mut workspace = workspace(&dir);
        workspace.packages[1].needs.clear();
        let changed = |path: &str| changed_by(&dir, &workspace, path, "x");
        let everything = ["app", "base", "core", "tool"];
        assert_eq!(changed("tool/src/lib.rs"), ["tool"]);
        assert_eq!(changed("app/src/lib.rs"), ["app"]);
        assert_eq!(changed("base/src/lib.rs"), ["app", "base", "core"]);
        assert_eq!(changed("base/Cargo.toml"), everything);
        for shared in ["Cargo.lock", ".cargo/config.toml", "notes.md", ".env"] {
            assert_eq!(changed(shared), everything, "{shared}");
        }
        for unseen in ["target/a", "data/a", ".guardian/a", "accepted-mutants.txt"] {
            assert_eq!(changed(unseen), Vec::<String>::new(), "{unseen}");
        }
        workspace.packages[1].needs.push("app".to_owned());
        let circle = needed(&workspace, "app");
        assert_eq!(circle, BTreeSet::from(["app", "base", "core"]));
    }

    /// A package at the root has what no member inside it has, and the lock file is still shared.
    #[test]
    fn a_root_package_shares_only_settings() {
        let dir = TempDir::new("inputs-root");
        dir.write("app/src/lib.rs", "");
        let mut workspace = workspace(&dir);
        workspace.packages.truncate(1);
        workspace.packages[0].needs.clear();
        let mut root = workspace.packages[0].clone();
        root.name = "root".to_owned();
        root.manifest = "Cargo.toml".into();
        workspace.packages.push(root);
        let changed = |path: &str| changed_by(&dir, &workspace, path, "x");
        assert_eq!(changed("app/src/a.rs"), ["app"], "without git too");
        assert_eq!(changed("src/lib.rs"), ["root"]);
        assert_eq!(changed("Cargo.lock"), ["app", "root"]);
        workspace.packages[0].manifest = "/elsewhere/Cargo.toml".into();
        assert!(read(&workspace).is_err());
    }
}
