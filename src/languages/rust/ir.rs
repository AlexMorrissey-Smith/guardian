//! LLVM IR for Rust's call graph: one module per package in the build, from its library build
//! (or its binary's). A library build generates code for every public function; a test build
//! would compile to an executable, which generates code only for what its tests reach.
//! `cargo rustc` adds `--emit=llvm-ir` for the package's own crate only; dependencies build
//! as usual, from the cache.
//!
//! The builds run in a target directory of guardian's own, next to the IR, so they never
//! change the project's build: a package rebuilt with `--emit`, or cleaned to make Cargo
//! write its IR again, would otherwise send the project's next `cargo test` back to
//! compiling it and everything that depends on it. The first run starts that directory as a
//! copy-on-write clone of the project's, so it starts warm.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The last lines of Cargo's output shown when a build fails.
const ERROR_LINES_SHOWN_MAX: usize = 20;
/// guardian's own target directory, inside the IR directory.
const TARGET: &str = "target";

/// A package in the build, and the target whose IR guardian takes: the library if it has
/// one (its unit tests come with it), else its first binary.
#[derive(Debug, PartialEq, Eq)]
struct Package {
    name: String,
    target: Target,
}

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Library,
    Binary(String),
}

pub fn emit_ir(root: &Path, directory: &Path) -> Result<Vec<PathBuf>, String> {
    let json = metadata(root)?;
    let packages = packages(&json)?;
    let target = directory.join(TARGET);
    if !target.is_dir() {
        crate::mutate::clone_cache(&target_directory_of(&json, root), &target);
    }
    let mut paths = Vec::with_capacity(packages.len());
    for package in &packages {
        let output = directory.join(format!("{}.ll", package.name));
        build(root, &target, package, &output)?;
        // Cargo skips a crate it thinks is up to date, and then writes no IR. Clean just
        // this package, in guardian's target directory, and build it again.
        if !output.is_file() {
            let cleaned = Command::new("cargo")
                .args(["clean", "--quiet", "-p", &package.name])
                .env("CARGO_TARGET_DIR", &target)
                .current_dir(root)
                .output()
                .map_err(|error| format!("cargo clean: {error}"))?;
            if !cleaned.status.success() {
                return Err(failure(
                    &format!("cargo clean -p {}", package.name),
                    &cleaned.stderr,
                ));
            }
            build(root, &target, package, &output)?;
        }
        if !output.is_file() {
            return Err(format!(
                "cargo rustc -p {} wrote no IR to {}",
                package.name,
                output.display()
            ));
        }
        paths.push(output);
    }
    Ok(paths)
}

/// Where the project's own builds go: Cargo's answer, which follows `CARGO_TARGET_DIR` and
/// `build.target-dir`, else `target` in `root`.
pub fn target_directory(root: &Path) -> PathBuf {
    metadata(root).map_or_else(
        |_| root.join("target"),
        |json| target_directory_of(&json, root),
    )
}

/// The workspace's own packages, by name: `cargo metadata --no-deps` lists only those, not
/// a vendored crate the workspace leaves out. None when Cargo can't say.
pub fn workspace_members(root: &Path) -> Option<Vec<String>> {
    let json = metadata(root).ok()?;
    let value: serde_json::Value = serde_json::from_str(&json).ok()?;
    let members: Vec<String> = value["packages"]
        .as_array()?
        .iter()
        .filter_map(|package| package["name"].as_str().map(str::to_owned))
        .collect();
    Some(members)
}

/// `cargo metadata --no-deps` for the build at `root`.
fn metadata(root: &Path) -> Result<String, String> {
    let metadata = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("cargo metadata: {error}"))?;
    if !metadata.status.success() {
        return Err(failure("cargo metadata", &metadata.stderr));
    }
    Ok(String::from_utf8_lossy(&metadata.stdout).into_owned())
}

/// The target directory `cargo metadata` names, else `target` in `root`.
fn target_directory_of(json: &str, root: &Path) -> PathBuf {
    let value: Option<serde_json::Value> = serde_json::from_str(json).ok();
    value
        .as_ref()
        .and_then(|value| value["target_directory"].as_str())
        .map_or_else(|| root.join("target"), PathBuf::from)
}

/// One package's library (or binary) build in `target`, with its IR written to `output`.
fn build(root: &Path, target: &Path, package: &Package, output: &Path) -> Result<(), String> {
    let mut command = Command::new("cargo");
    command
        .args(["rustc", "--quiet", "-p", &package.name])
        .env("CARGO_TARGET_DIR", target)
        .current_dir(root);
    match &package.target {
        Target::Library => command.arg("--lib"),
        Target::Binary(name) => command.args(["--bin", name]),
    };
    command
        .arg("--")
        .arg(format!("--emit=llvm-ir={}", output.display()));
    let result = command
        .output()
        .map_err(|error| format!("cargo rustc: {error}"))?;
    if result.status.success() {
        Ok(())
    } else {
        Err(failure(
            &format!("cargo rustc -p {}", package.name),
            &result.stderr,
        ))
    }
}

/// The build's packages, from `cargo metadata --no-deps`. A package with neither a library
/// nor a binary (only examples or benches) has no code the call graph covers.
fn packages(json: &str) -> Result<Vec<Package>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|error| format!("cargo metadata: {error}"))?;
    let listed = value["packages"]
        .as_array()
        .ok_or("cargo metadata listed no packages")?;
    let mut packages = Vec::with_capacity(listed.len());
    for package in listed {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        let targets = package["targets"].as_array().map_or(&[][..], Vec::as_slice);
        let has_kind = |target: &serde_json::Value, kind: &str| {
            target["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|found| found == kind))
        };
        let target = if targets.iter().any(|target| has_kind(target, "lib")) {
            Some(Target::Library)
        } else {
            targets
                .iter()
                .find(|target| has_kind(target, "bin"))
                .and_then(|target| target["name"].as_str())
                .map(|binary| Target::Binary(binary.to_owned()))
        };
        if let Some(target) = target {
            packages.push(Package {
                name: name.to_owned(),
                target,
            });
        }
    }
    Ok(packages)
}

fn failure(what: &str, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().collect();
    let shown = lines[lines.len().saturating_sub(ERROR_LINES_SHOWN_MAX)..].join("\n");
    format!("{what} failed:\n{shown}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library's IR wins over its binaries'; a binary-only package gives its first binary;
    /// a package with neither is left out.
    #[test]
    fn packages_pick_their_target() {
        let json = serde_json::json!({ "packages": [
            { "name": "lib_and_bin", "targets": [
                { "name": "tool", "kind": ["bin"] }, { "name": "lib_and_bin", "kind": ["lib"] } ] },
            { "name": "only_bin", "targets": [ { "name": "cli", "kind": ["bin"] } ] },
            { "name": "only_examples", "targets": [ { "name": "demo", "kind": ["example"] } ] },
        ] });
        let found = packages(&json.to_string()).expect("the JSON parses");
        assert_eq!(
            found,
            [
                Package {
                    name: "lib_and_bin".to_owned(),
                    target: Target::Library
                },
                Package {
                    name: "only_bin".to_owned(),
                    target: Target::Binary("cli".to_owned())
                },
            ]
        );
        assert!(packages("not json").is_err());
    }

    /// The project's target directory is Cargo's answer; without one it is `target` in the
    /// build root.
    #[test]
    fn target_directory_follows_cargo() {
        let root = Path::new("/work");
        let json = serde_json::json!({ "packages": [], "target_directory": "/elsewhere/out" });
        assert_eq!(
            target_directory_of(&json.to_string(), root),
            PathBuf::from("/elsewhere/out")
        );
        assert_eq!(target_directory_of("{}", root), root.join("target"));
        assert_eq!(target_directory_of("not json", root), root.join("target"));
    }
}
