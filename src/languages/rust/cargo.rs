//! A Cargo build as `guardian check` sees it: the workspace from `cargo metadata`, and where its
//! commands run so that nothing of the project's changes.
//!
//! With a `Cargo.lock`, the tests run in the project with `--locked`, in its own `target`, as
//! the project's own command would. So does Clippy at the project's own levels; with
//! guardian's flags, it builds in `.guardian/rust/target`. With no
//! `Cargo.lock`, cargo would write one, so every command runs in a copy of the workspace in
//! `.guardian/rust/copy/`, which keeps the lock file it gets between runs.
//!
//! R3 exception: a short-lived tool, which allocates what each command needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where guardian's own builds go, inside the project, unless [`BUILDS_VARIABLE`] is set.
const BUILDS: &str = ".guardian/rust";
/// Names a folder for them on another disk. They are gigabytes, so on a slow one, such as a USB
/// drive, a build is mostly a wait for it.
const BUILDS_VARIABLE: &str = "GUARDIAN_BUILD_DIR";
/// Clippy's, with guardian's flags.
const TARGET: &str = "target";
/// The call graph's.
const IR_TARGET: &str = "ir-target";
/// Those for stack bounds: with LTO, every dependency is built differently.
const STACK_TARGET: &str = "stack-target";
/// Mutation testing's build of the unchanged tests, which each of its copies starts from.
pub const MUTATION_CACHE: &str = ".guardian/rust/mutate-target";
/// Where mutation testing goes, when the builds go elsewhere.
const MUTATION_HOME: &str = "mutation";
/// Where a workspace with no `Cargo.lock` is copied to.
const COPIES: &str = ".guardian/rust/copy";
/// More files than this in one workspace is more than guardian copies.
const COPY_FILES_MAX: usize = 100_000;
/// The profile that ships, if the project defines it: optimized, with overflow checks and
/// debug assertions on.
pub const RELEASE_SAFE: &str = "release-safe";

/// One package of a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// It has a `[lints]` table, or `lints.workspace = true`: its own Clippy levels.
    pub has_own_lints: bool,
    /// A target has `harness = false`: a test program of the package's own.
    pub has_own_harness: bool,
    /// Its `Cargo.toml`, from the workspace's root.
    pub manifest: PathBuf,
    /// What it compiles to that holds its code: its library, binaries and test targets.
    pub targets: Vec<Target>,
    /// The other members that it depends on by path, for its tests and build script too.
    pub needs: Vec<String>,
}

/// One of a package's targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: TargetKind,
    pub name: String,
    /// Its crate's root file, `src_path` in `cargo metadata`.
    pub root: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Library,
    Binary,
    Test,
}

impl TargetKind {
    /// What `cargo rustc` selects it with, before its name; a library takes no name.
    pub fn flag(self) -> &'static str {
        match self {
            TargetKind::Library => "--lib",
            TargetKind::Binary => "--bin",
            TargetKind::Test => "--test",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The folder with the workspace's `Cargo.toml`, or the package's when it is alone.
    pub root: PathBuf,
    pub packages: Vec<Package>,
    /// The root `Cargo.toml` has a `[workspace]` table.
    pub is_workspace: bool,
    pub has_release_safe: bool,
    pub has_lock: bool,
    /// Where cargo builds it: `CARGO_TARGET_DIR`, `build.target-dir` or `target`.
    pub target_directory: PathBuf,
    /// The packages outside `root` that its members name by path.
    pub outside: Vec<PathBuf>,
}

impl Workspace {
    /// `--workspace` for a workspace, so a command covers every member.
    pub fn scope(&self) -> &'static [&'static str] {
        if self.is_workspace {
            &["--workspace"]
        } else {
            &[]
        }
    }

    /// The member whose folder holds the file at `path`: the one with the nearest `Cargo.toml`
    /// above it. None for a file of another build, or of none.
    pub fn owner(&self, path: &Path) -> Option<&Package> {
        assert!(path.is_absolute());
        let above = path.ancestors().skip(1);
        let manifest = above
            .map(|folder| folder.join("Cargo.toml"))
            .find(|manifest| manifest.is_file())?;
        let mut packages = self.packages.iter();
        packages.find(|package| self.root.join(&package.manifest) == manifest)
    }

    /// `--locked` with a lock file, so cargo never changes it.
    pub fn locking(&self) -> &'static [&'static str] {
        if self.has_lock { &["--locked"] } else { &[] }
    }
}

/// Where a build's commands run, and where they build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub directory: PathBuf,
    /// For the tests: None is the project's own target.
    pub test_target: Option<PathBuf>,
    /// For Clippy with guardian's flags, which would rebuild the project's own Clippy output.
    pub lint_target: PathBuf,
    /// For the call graph, whose arguments for rustc would rebuild the project's own crates.
    pub ir_target: PathBuf,
    /// For stack bounds.
    pub stack_target: PathBuf,
}

/// A workspace, and where its commands run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub workspace: Workspace,
    pub place: Place,
}

impl Build {
    /// A cargo command in its place, building in `target`.
    pub fn command(&self, target: Option<&Path>, arguments: &[&str]) -> Command {
        let mut command = Command::new("cargo");
        command.args(arguments).current_dir(&self.place.directory);
        if let Some(target) = target {
            command.env("CARGO_TARGET_DIR", target);
        }
        command
    }
}

/// What makes one cargo command build in `target`, wherever the project builds. Arguments, not
/// variables: the tests that cargo runs would get those too, and some run cargo themselves.
pub fn building_in(target: &Path) -> [String; 4] {
    assert!(target.is_absolute(), "cargo runs in other folders");
    let target = target.to_string_lossy().into_owned();
    let quoted = toml::Value::String(target.clone());
    [
        "--target-dir".to_owned(),
        target,
        "--config".to_owned(),
        format!("build.build-dir={quoted}"),
    ]
}

/// The folder of guardian's own that the builds called `name` go in.
pub fn own_target(project_root: &Path, name: &str) -> Result<PathBuf, String> {
    own_target_in(builds_elsewhere(), project_root, name)
}

/// Every build that guardian makes for itself, there or not. Each can go: the next command that
/// needs it makes it again.
pub fn own_builds(project_root: &Path, build_root: &Path) -> Result<Vec<PathBuf>, String> {
    assert!(build_root.starts_with(project_root));
    let names = [
        TARGET,
        IR_TARGET,
        STACK_TARGET,
        super::fuzz::TARGET,
        super::fuzz::GUIDED_TARGET,
    ];
    let builds = names.iter().map(|name| own_target(project_root, name));
    let mut builds = builds.collect::<Result<Vec<PathBuf>, String>>()?;
    builds.push(mutation_home(build_root)?.join(MUTATION_CACHE));
    assert_eq!(builds.len(), names.len() + 1);
    Ok(builds)
}

fn builds_elsewhere() -> Option<PathBuf> {
    let elsewhere = std::env::var_os(BUILDS_VARIABLE).filter(|path| !path.is_empty());
    elsewhere.map(PathBuf::from)
}

/// The folder whose `.guardian` holds mutation testing's cache and copies: the build root, or
/// a folder of its own among the builds that go elsewhere.
pub fn mutation_home(build_root: &Path) -> Result<PathBuf, String> {
    mutation_home_in(builds_elsewhere(), build_root)
}

fn mutation_home_in(elsewhere: Option<PathBuf>, build_root: &Path) -> Result<PathBuf, String> {
    assert!(build_root.is_absolute(), "cargo runs in other folders");
    let home = match elsewhere {
        None => build_root.to_path_buf(),
        Some(_) => own_target_in(elsewhere, build_root, MUTATION_HOME)?,
    };
    assert!(home.is_absolute());
    Ok(home)
}

/// Elsewhere, each project has a folder: its name, for people, and a hash of where it is.
fn own_target_in(
    elsewhere: Option<PathBuf>,
    project_root: &Path,
    name: &str,
) -> Result<PathBuf, String> {
    assert!(project_root.is_absolute(), "cargo runs in other folders");
    assert!(!name.contains('/'), "a name, not a path");
    let Some(elsewhere) = elsewhere else {
        return Ok(project_root.join(BUILDS).join(name));
    };
    if !elsewhere.is_absolute() {
        return Err(format!("{BUILDS_VARIABLE} must be a whole path, from /"));
    }
    let mut place = crate::git::Fingerprint::new();
    place.update(project_root.to_string_lossy().as_bytes());
    let project = project_root.file_name().unwrap_or_default();
    let folder = format!("{}-{}", project.to_string_lossy(), place.hex());
    Ok(elsewhere.join(folder).join(name))
}

/// The workspace around `build_root`, copied if it must be.
pub fn prepare(project_root: &Path, build_root: &Path) -> Result<Build, String> {
    let workspace = workspace(build_root)?;
    let lint_target = own_target(project_root, TARGET)?;
    let ir_target = own_target(project_root, IR_TARGET)?;
    let stack_target = own_target(project_root, STACK_TARGET)?;
    let place = if workspace.has_lock {
        Place {
            directory: workspace.root.clone(),
            test_target: None,
            lint_target,
            ir_target,
            stack_target,
        }
    } else {
        let directory = copy(project_root, &workspace.root)?;
        Place {
            directory,
            test_target: Some(lint_target.clone()),
            lint_target,
            ir_target,
            stack_target,
        }
    };
    Ok(Build { workspace, place })
}

/// The workspace from `cargo metadata --no-deps`, which reads the manifests and writes nothing.
pub fn workspace(build_root: &Path) -> Result<Workspace, String> {
    let mut command = Command::new("cargo");
    command
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(build_root);
    let output =
        crate::process::output(&mut command).map_err(|error| format!("cargo metadata: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("cargo metadata failed: {}", stderr.trim()));
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cargo metadata: {error}"))?;
    let root = PathBuf::from(
        metadata["workspace_root"]
            .as_str()
            .ok_or("cargo metadata gave no workspace root")?,
    );
    let listed = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata gave no packages")?;
    let folders = member_folders(listed);
    let packages = listed
        .iter()
        .map(|package_value| package(package_value, &root, &folders))
        .collect::<Result<Vec<Package>, String>>()?;
    let outside = outside(&metadata, &root);
    let target_directory = metadata["target_directory"]
        .as_str()
        .map_or_else(|| root.join("target"), PathBuf::from);
    let manifest = read_manifest(&root.join("Cargo.toml"))?;
    let has_release_safe = manifest
        .get("profile")
        .and_then(|profiles| profiles.get(RELEASE_SAFE))
        .is_some();
    Ok(Workspace {
        is_workspace: manifest.contains_key("workspace"),
        has_lock: root.join("Cargo.lock").is_file(),
        has_release_safe,
        root,
        packages,
        target_directory,
        outside,
    })
}

/// The folders outside `root` of the dependencies that the members name by path.
fn outside(metadata: &serde_json::Value, root: &Path) -> Vec<PathBuf> {
    let list = |value: &serde_json::Value| value.as_array().cloned().unwrap_or_default();
    let packages = list(&metadata["packages"]);
    let dependencies = packages.iter().flat_map(|one| list(&one["dependencies"]));
    let paths = dependencies.filter_map(|one| one["path"].as_str().map(PathBuf::from));
    let found: BTreeSet<PathBuf> = paths.filter(|path| !path.starts_with(root)).collect();
    found.into_iter().collect()
}

/// The name of the package in each member's folder.
fn member_folders(listed: &[serde_json::Value]) -> BTreeMap<PathBuf, String> {
    let folders = listed.iter().filter_map(|value| {
        let manifest = Path::new(value["manifest_path"].as_str()?);
        let name = value["name"].as_str()?;
        Some((manifest.parent()?.to_path_buf(), name.to_owned()))
    });
    let folders: BTreeMap<PathBuf, String> = folders.collect();
    assert!(folders.len() <= listed.len());
    assert!(folders.values().all(|name| !name.is_empty()));
    folders
}

/// The members that a package depends on, by the folders its dependencies name.
fn needs(value: &serde_json::Value, folders: &BTreeMap<PathBuf, String>) -> Vec<String> {
    let listed = value["dependencies"].as_array();
    let paths = listed.into_iter().flatten().filter_map(|dependency| {
        let path = dependency["path"].as_str()?;
        folders.get(Path::new(path)).cloned()
    });
    let found: BTreeSet<String> = paths.collect();
    assert!(found.len() <= folders.len());
    assert!(found.len() <= listed.map_or(0, Vec::len));
    found.into_iter().collect()
}

/// Whether any target of a manifest that tests run says `harness = false`.
fn has_own_harness(manifest: &toml::Table) -> bool {
    let is_own =
        |target: &toml::Value| target.get("harness").and_then(toml::Value::as_bool) == Some(false);
    let library = manifest.get("lib").into_iter();
    let listed = ["bin", "test"].into_iter();
    let listed = listed.filter_map(|kind| manifest.get(kind)?.as_array());
    library.chain(listed.flatten()).any(is_own)
}

fn package(
    value: &serde_json::Value,
    root: &Path,
    folders: &BTreeMap<PathBuf, String>,
) -> Result<Package, String> {
    let name = value["name"].as_str().ok_or("a package with no name")?;
    let manifest = value["manifest_path"]
        .as_str()
        .ok_or("a package with no manifest")?;
    let path = Path::new(manifest);
    let listed = value["targets"].as_array().map_or(&[][..], Vec::as_slice);
    let read = read_manifest(path)?;
    Ok(Package {
        name: name.to_owned(),
        has_own_lints: read.contains_key("lints"),
        has_own_harness: has_own_harness(&read),
        needs: needs(value, folders),
        manifest: path.strip_prefix(root).unwrap_or(path).to_path_buf(),
        targets: listed.iter().filter_map(target).collect(),
    })
}

/// A target that holds the package's code, or None for examples, benchmarks and build scripts.
/// Every kind of library is the one library: `cargo rustc --lib` builds it.
pub fn target(value: &serde_json::Value) -> Option<Target> {
    let kinds = value["kind"].as_array()?;
    let kind = kinds.iter().find_map(|kind| match kind.as_str()? {
        "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" => {
            Some(TargetKind::Library)
        }
        "bin" => Some(TargetKind::Binary),
        "test" => Some(TargetKind::Test),
        _ => None,
    })?;
    Some(Target {
        kind,
        name: value["name"].as_str()?.to_owned(),
        root: PathBuf::from(value["src_path"].as_str().unwrap_or_default()),
    })
}

/// The compiler that this folder gets, which a `rust-toolchain.toml` can choose.
pub fn compiler_version(build_root: &Path) -> String {
    assert!(build_root.is_dir());
    let mut command = Command::new("rustc");
    command.arg("-vV").current_dir(build_root);
    match crate::process::output(&mut command) {
        Ok(output) => String::from_utf8_lossy(&output.stdout).into_owned(),
        Err(error) => {
            eprintln!("guardian: rustc -vV: {error}");
            String::new()
        }
    }
}

pub fn read_manifest(path: &Path) -> Result<toml::Table, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    text.parse()
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Copies the workspace's files, as git lists them, into guardian's folder, and returns where.
/// A file that is already there as it should be isn't touched: another step can be building
/// from the copy. What the workspace no longer has goes, except the `Cargo.lock` cargo wrote.
fn copy(project_root: &Path, workspace_root: &Path) -> Result<PathBuf, String> {
    let relative = workspace_root
        .strip_prefix(project_root)
        .map_err(|error| format!("{}: {error}", workspace_root.display()))?;
    let name: Vec<&str> = relative.iter().filter_map(|part| part.to_str()).collect();
    let name = if name.is_empty() {
        "root".to_owned()
    } else {
        name.join("_")
    };
    let destination = project_root.join(COPIES).join(name);
    let listed = crate::git::run(
        workspace_root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let files: BTreeSet<&str> = listed
        .split('\0')
        .filter(|path| !path.is_empty() && !path.starts_with(".guardian/"))
        .filter(|path| !crate::languages::is_in_cargo_output(workspace_root, path))
        // One that is deleted from the working tree can still be in the index.
        .filter(|path| workspace_root.join(path).is_file())
        .collect();
    if files.len() > COPY_FILES_MAX {
        return Err(format!(
            "more than {COPY_FILES_MAX} files in {}",
            workspace_root.display()
        ));
    }
    remove_others(&destination, &files)?;
    for file in files {
        let (from, to) = (workspace_root.join(file), destination.join(file));
        let wanted =
            std::fs::read(&from).map_err(|error| format!("{}: {error}", from.display()))?;
        if std::fs::read(&to).is_ok_and(|there| there == wanted) {
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        std::fs::copy(&from, &to).map_err(|error| format!("{}: {error}", to.display()))?;
    }
    Ok(destination)
}

/// Removes the files of a copy that aren't in `files`, but for its `Cargo.lock`.
fn remove_others(destination: &Path, files: &BTreeSet<&str>) -> Result<(), String> {
    let mut folders = vec![destination.to_path_buf()];
    for _ in 0..COPY_FILES_MAX {
        let Some(folder) = folders.pop() else {
            return Ok(());
        };
        // Nothing to read is no copy yet.
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            assert!(path.starts_with(destination), "only the copy is changed");
            let inside = path.strip_prefix(destination).unwrap_or(&path);
            let name = inside.to_string_lossy();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if name != "Cargo.lock" && !files.contains(&*name) {
                std::fs::remove_file(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
            }
        }
    }
    Err(format!(
        "more than {COPY_FILES_MAX} folders in {}",
        destination.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dependency by path on another member counts, and one from elsewhere doesn't.
    #[test]
    fn members_that_a_package_needs_are_found() {
        let listed = serde_json::json!([
            {"name": "a", "manifest_path": "/w/a/Cargo.toml", "dependencies": [
                {"name": "b", "path": "/w/b"}, {"name": "b", "path": "/w/b", "kind": "dev"},
                {"name": "far", "path": "/far"}, {"name": "serde"}]},
            {"name": "b", "manifest_path": "/w/b/Cargo.toml", "dependencies": []},
        ]);
        let listed = listed.as_array().expect("it is a list");
        let folders = member_folders(listed);
        assert_eq!(needs(&listed[0], &folders), ["b"]);
        assert_eq!(needs(&listed[1], &folders), Vec::<String>::new());
    }

    #[test]
    fn a_harness_of_its_own_is_found() {
        let is_own = |text: &str| has_own_harness(&text.parse().expect("it is TOML"));
        assert!(is_own(
            "[[test]]\nname = \"a\"\n[[test]]\nname = \"b\"\nharness = false\n"
        ));
        assert!(is_own("[lib]\nharness = false\n"));
        assert!(!is_own(
            "[[test]]\nharness = true\n[[bench]]\nharness = false\n"
        ));
        assert!(!is_own("[package]\nname = \"a\"\n"));
    }

    #[test]
    fn builds_can_go_to_another_disk() {
        let root = Path::new("/a/demo");
        let place = |elsewhere: Option<&str>, project| {
            own_target_in(elsewhere.map(PathBuf::from), project, IR_TARGET)
        };
        let inside = place(None, root).expect("it needs nothing");
        assert_eq!(inside, Path::new("/a/demo/.guardian/rust/ir-target"));
        let outside = place(Some("/fast"), root).expect("it is a whole path");
        assert!(outside.starts_with("/fast"), "{}", outside.display());
        assert!(outside.ends_with(IR_TARGET), "{}", outside.display());
        // Two projects of one name have two folders.
        assert_ne!(place(Some("/fast"), Path::new("/b/demo")), Ok(outside));
        assert!(place(Some("fast"), root).is_err());
    }

    /// What a copy no longer has goes, but not the `Cargo.lock` that cargo wrote there.
    #[test]
    fn a_copy_keeps_only_its_files_and_lock() {
        let dir = crate::testing::TempDir::new("copy-others");
        for file in ["src/a.rs", "src/old.rs", "Cargo.lock"] {
            dir.write(file, "");
        }
        remove_others(dir.path(), &BTreeSet::from(["src/a.rs"])).expect("it can be changed");
        assert!(dir.path().join("src/a.rs").is_file());
        assert!(dir.path().join("Cargo.lock").is_file());
        assert!(!dir.path().join("src/old.rs").exists());
    }

    /// A copy has the files git lists, and one that is already there isn't written again.
    #[test]
    fn a_copy_rewrites_only_what_differs() {
        let dir = crate::testing::TempDir::new("copy-differs");
        dir.git(&["init", "-q"]);
        dir.write("a.rs", "1");
        dir.write("b.rs", "1");
        dir.write(".guardian/c.rs", "1");
        let to = copy(dir.path(), dir.path()).expect("it can be copied");
        assert!(!to.join(".guardian/c.rs").exists());
        let written = |name: &str| {
            let found = std::fs::metadata(to.join(name)).and_then(|found| found.modified());
            found.expect("it is there")
        };
        let before = (written("a.rs"), written("b.rs"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        dir.write("b.rs", "2");
        assert_eq!(copy(dir.path(), dir.path()), Ok(to.clone()));
        assert_eq!(written("a.rs"), before.0);
        assert_ne!(written("b.rs"), before.1);
    }
}
