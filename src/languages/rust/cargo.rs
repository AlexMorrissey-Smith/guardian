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

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where guardian's own builds go, inside the project.
pub const TARGET: &str = ".guardian/rust/target";
/// Where the call graph's builds go.
const IR_TARGET: &str = ".guardian/rust/ir-target";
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
    /// Its `Cargo.toml`, from the workspace's root.
    pub manifest: PathBuf,
    /// What it compiles to that holds its code: its library, binaries and test targets.
    pub targets: Vec<Target>,
}

/// One of a package's targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: TargetKind,
    pub name: String,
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

/// The workspace around `build_root`, copied if it must be.
pub fn prepare(project_root: &Path, build_root: &Path) -> Result<Build, String> {
    let workspace = workspace(build_root)?;
    let lint_target = project_root.join(TARGET);
    let ir_target = project_root.join(IR_TARGET);
    let place = if workspace.has_lock {
        Place {
            directory: workspace.root.clone(),
            test_target: None,
            lint_target,
            ir_target,
        }
    } else {
        let directory = copy(project_root, &workspace.root)?;
        Place {
            directory,
            test_target: Some(lint_target.clone()),
            lint_target,
            ir_target,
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
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata gave no packages")?
        .iter()
        .map(|package_value| package(package_value, &root))
        .collect::<Result<Vec<Package>, String>>()?;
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
    })
}

fn package(value: &serde_json::Value, root: &Path) -> Result<Package, String> {
    let name = value["name"].as_str().ok_or("a package with no name")?;
    let manifest = value["manifest_path"]
        .as_str()
        .ok_or("a package with no manifest")?;
    let path = Path::new(manifest);
    let listed = value["targets"].as_array().map_or(&[][..], Vec::as_slice);
    Ok(Package {
        name: name.to_owned(),
        has_own_lints: read_manifest(path)?.contains_key("lints"),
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
    })
}

fn read_manifest(path: &Path) -> Result<toml::Table, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    text.parse()
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Copies the workspace's files, as git lists them, into guardian's folder, and returns where.
/// What an earlier copy left goes first, except the `Cargo.lock` cargo wrote there.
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
    clear(&destination)?;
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
    let files: Vec<&str> = listed
        .split('\0')
        .filter(|path| !path.is_empty() && !path.starts_with(".guardian/"))
        .filter(|path| !crate::languages::is_in_cargo_output(workspace_root, path))
        .collect();
    if files.len() > COPY_FILES_MAX {
        return Err(format!(
            "more than {COPY_FILES_MAX} files in {}",
            workspace_root.display()
        ));
    }
    for file in files {
        let from = workspace_root.join(file);
        if !from.is_file() {
            continue; // Deleted from the working tree, but still in the index.
        }
        let to = destination.join(file);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        std::fs::copy(&from, &to).map_err(|error| format!("{}: {error}", to.display()))?;
    }
    Ok(destination)
}

/// Empties a copy, keeping its `Cargo.lock`.
fn clear(destination: &Path) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(destination) else {
        return Ok(()); // No copy yet.
    };
    for entry in entries.flatten() {
        if entry.file_name() == "Cargo.lock" {
            continue;
        }
        let path = entry.path();
        let removed = if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        removed.map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}
