//! LLVM IR for Rust's call graph: one module per package in the build, from its library build
//! (or its binary's). A library build generates code for every public function; a test build
//! would compile to an executable, which generates code only for what its tests reach.
//! `cargo rustc` adds `--emit=llvm-ir` for the package's own crate only; dependencies build
//! as usual, from the cache.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The last lines of Cargo's output shown when a build fails.
const ERROR_LINES_SHOWN_MAX: usize = 20;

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
    let metadata = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("cargo metadata: {error}"))?;
    if !metadata.status.success() {
        return Err(failure("cargo metadata", &metadata.stderr));
    }
    let packages = packages(&String::from_utf8_lossy(&metadata.stdout))?;
    let mut paths = Vec::with_capacity(packages.len());
    for package in &packages {
        let output = directory.join(format!("{}.ll", package.name));
        build(root, package, &output)?;
        // Cargo skips a crate it thinks is up to date, and then writes no IR. Clean just
        // this package, and build it again.
        if !output.is_file() {
            let cleaned = Command::new("cargo")
                .args(["clean", "--quiet", "-p", &package.name])
                .current_dir(root)
                .output()
                .map_err(|error| format!("cargo clean: {error}"))?;
            if !cleaned.status.success() {
                return Err(failure(
                    &format!("cargo clean -p {}", package.name),
                    &cleaned.stderr,
                ));
            }
            build(root, package, &output)?;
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

/// One package's test build, with its IR written to `output`.
fn build(root: &Path, package: &Package, output: &Path) -> Result<(), String> {
    let mut command = Command::new("cargo");
    command
        .args(["rustc", "--quiet", "-p", &package.name])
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
}
