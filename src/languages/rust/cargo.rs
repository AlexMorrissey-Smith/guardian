//! A Cargo build as `guardian check` sees it: the workspace from `cargo metadata`, and where its
//! commands run so that nothing of the project's changes.
//!
//! With a `Cargo.lock`, the tests run in the project with `--locked`, in its own `target`, as
//! the project's own command would; Clippy builds in `.guardian/rust/target`. With no
//! `Cargo.lock`, cargo would write one, so every command runs in a copy of the workspace in
//! `.guardian/rust/copy/`, which keeps the lock file it gets between runs.
//!
//! R3 exception: a short-lived tool, which allocates what each command needs.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where guardian's own builds go, inside the project.
pub const TARGET: &str = ".guardian/rust/target";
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
    /// It has a library, so it can have doctests.
    pub has_library: bool,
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
    /// For Clippy, and anything else guardian builds for its own ends.
    pub lint_target: PathBuf,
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
    let place = if workspace.has_lock {
        Place {
            directory: workspace.root.clone(),
            test_target: None,
            lint_target,
        }
    } else {
        let directory = copy(project_root, &workspace.root)?;
        Place {
            directory,
            test_target: Some(lint_target.clone()),
            lint_target,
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
        .map(package)
        .collect::<Result<Vec<Package>, String>>()?;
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
    })
}

fn package(value: &serde_json::Value) -> Result<Package, String> {
    let name = value["name"].as_str().ok_or("a package with no name")?;
    let manifest = value["manifest_path"]
        .as_str()
        .ok_or("a package with no manifest")?;
    let has_library = value["targets"].as_array().is_some_and(|targets| {
        targets.iter().any(|target| {
            target["kind"].as_array().is_some_and(|kinds| {
                kinds.iter().any(|kind| {
                    matches!(kind.as_str(), Some("lib" | "rlib" | "dylib" | "proc-macro"))
                })
            })
        })
    });
    Ok(Package {
        name: name.to_owned(),
        has_own_lints: read_manifest(Path::new(manifest))?.contains_key("lints"),
        has_library,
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
