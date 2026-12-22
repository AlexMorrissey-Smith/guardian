//! The programs a Rust workspace's code is compiled into, for the call graph: each member's
//! library, binaries and test targets, built with their tests, to LLVM IR in debug mode with no
//! LTO. Calls into another crate are only declared in a program, so a cycle that crosses crates
//! isn't seen; one within a crate is, across all of its files.
//!
//! The builds go in `.guardian/rust/ir-target`, never the project's `target`: rustc gets extra
//! arguments for these crates, so cargo would build them again at the project's next
//! `cargo test`. That folder starts as a copy-on-write clone of the project's debug build, so
//! the dependencies come built. The arguments never change, so cargo skips a crate that hasn't
//! changed, and rustc compiles only the changed part of one that has.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::cargo::{self, Build, TargetKind};
use super::digest;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The last lines of cargo's output shown when a program can't be built.
const ERROR_LINES_SHOWN_MAX: usize = 20;
/// Where cargo puts debug builds, inside a target folder.
const DEBUG: &str = "debug";
/// For rustc, on the final crate only. Every function is generated, reached or not, and kept
/// as written; the debug information gives lines and arrays, whatever the project's profile
/// says. One file for each of many units is what lets rustc compile only what changed.
const RUSTC_ARGUMENTS: [&str; 10] = [
    "-C",
    "link-dead-code",
    "-C",
    "opt-level=0",
    "-C",
    "debuginfo=2",
    "-C",
    "codegen-units=256",
    "--emit",
    "llvm-ir",
];

/// The profile of a build for stack bounds, set for that build alone. Lines are all the debug
/// information they need, and the rest would be most of the IR.
const WHOLE_PROFILE: [(&str, &str); 7] = [
    ("CARGO_PROFILE_DEV_LTO", "fat"),
    ("CARGO_PROFILE_TEST_LTO", "fat"),
    ("CARGO_PROFILE_DEV_DEBUG", "line-tables-only"),
    ("CARGO_PROFILE_TEST_DEBUG", "line-tables-only"),
    ("CARGO_PROFILE_DEV_STRIP", "none"),
    ("CARGO_PROFILE_TEST_STRIP", "none"),
    ("CARGO_INCREMENTAL", "0"),
];
/// For rustc then. The mangling gives a closure's name in the names of what is made for it,
/// which is how the start of a thread is told.
const WHOLE_ARGUMENTS: [&str; 2] = ["-C", "symbol-mangling-version=v0"];

/// One target of one package, with the build it is part of.
#[derive(Debug, Clone)]
pub struct Program {
    pub name: String,
    package: String,
    target: cargo::Target,
    build: Build,
}

impl Program {
    /// Builds it, and gives what the call graph reads of its IR.
    pub fn ir(&self) -> Result<String, String> {
        let executable = self.compile()?;
        if let Some(digest) = digest::current(&executable)? {
            return Ok(digest);
        }
        // Without its output, cargo builds it again.
        std::fs::remove_file(&executable)
            .map_err(|error| format!("{}: {error}", executable.display()))?;
        let again = self.compile()?;
        assert_eq!(again, executable, "the same arguments build the same file");
        digest::current(&executable)?
            .ok_or_else(|| format!("rustc wrote no IR beside {}", executable.display()))
    }

    /// Compiles it with its tests, and returns the executable.
    fn compile(&self) -> Result<PathBuf, String> {
        let target = &self.build.place.ir_target;
        self.cargo_rustc("test", target, &[], &RUSTC_ARGUMENTS)
    }

    /// Builds the whole program as one module, and gives its IR and its assembly: with fat LTO,
    /// every function it reaches in any crate is there, the standard library's included. Both
    /// files stay beside the build, since cargo skips a program that hasn't changed.
    pub fn whole(&self) -> Result<(String, String), String> {
        let target = &self.build.place.stack_target;
        assert!(target.is_absolute(), "rustc runs in another folder");
        std::fs::create_dir_all(target)
            .map_err(|error| format!("{}: {error}", target.display()))?;
        let (profile, kind) = match self.target.kind {
            TargetKind::Binary => ("dev", "bin"),
            TargetKind::Library => ("test", "lib"),
            TargetKind::Test => ("test", "test"),
        };
        let stem = format!("{}.{kind}.{}", self.package, self.target.name);
        let ir = target.join(format!("{stem}.ll"));
        let assembly = target.join(format!("{stem}.s"));
        let emit = format!("--emit=llvm-ir={},asm={}", ir.display(), assembly.display());
        let mut arguments = vec![emit.as_str()];
        arguments.extend(WHOLE_ARGUMENTS);
        let compile = || self.cargo_rustc(profile, target, &WHOLE_PROFILE, &arguments);
        let executable = compile()?;
        if !(ir.is_file() && assembly.is_file()) {
            // Without its output, cargo builds it again.
            std::fs::remove_file(&executable)
                .map_err(|error| format!("{}: {error}", executable.display()))?;
            compile()?;
        }
        let read = |path: &Path| {
            std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
        };
        Ok((read(&ir)?, read(&assembly)?))
    }

    /// Runs `cargo rustc` for it, and returns the executable.
    fn cargo_rustc(
        &self,
        profile: &str,
        target: &Path,
        variables: &[(&str, &str)],
        rustc_arguments: &[&str],
    ) -> Result<PathBuf, String> {
        let mut arguments = vec!["rustc", "--quiet", "-p", &self.package];
        arguments.push(self.target.kind.flag());
        if self.target.kind != TargetKind::Library {
            assert!(!self.target.name.is_empty(), "it is selected by its name");
            arguments.push(&self.target.name);
        }
        arguments.extend(self.build.workspace.locking());
        arguments.extend(["--profile", profile]);
        arguments.extend(["--message-format", "json-render-diagnostics", "--"]);
        arguments.extend(rustc_arguments);
        // In a copy, the source paths name the copy's folder: name the project's instead.
        let place = &self.build.place;
        let root = &self.build.workspace.root;
        let remap = format!(
            "--remap-path-prefix={}={}",
            place.directory.display(),
            root.display()
        );
        if place.directory != *root {
            arguments.push(&remap);
        }
        let mut command = self.build.command(Some(target), &arguments);
        // Where the project's configuration builds elsewhere, this must not.
        command.env("CARGO_BUILD_BUILD_DIR", target);
        command.envs(variables.iter().copied());
        let output =
            crate::process::output(&mut command).map_err(|error| format!("cargo: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let lines: Vec<&str> = stderr.lines().collect();
            let shown = &lines[lines.len().saturating_sub(ERROR_LINES_SHOWN_MAX)..];
            return Err(format!("it didn't compile\n{}", shown.join("\n")));
        }
        let messages = String::from_utf8_lossy(&output.stdout);
        let built = |message| executable(message, &self.target);
        let executable = messages.lines().find_map(built);
        let executable = executable.ok_or("cargo named no executable for it")?;
        assert!(
            executable.starts_with(target),
            "{} isn't in guardian's folder",
            executable.display()
        );
        Ok(executable)
    }
}

/// The executable one of cargo's messages says it built, if it is `target`. A test target's
/// build also names the package's binaries, which the tests can run.
fn executable(message: &str, target: &cargo::Target) -> Option<PathBuf> {
    let value: serde_json::Value = serde_json::from_str(message).ok()?;
    let executable = value["executable"].as_str()?;
    // By kind and name: in a copy, its root file is the copy's.
    let built = cargo::target(&value["target"])?;
    (built.kind == target.kind && built.name == target.name).then(|| PathBuf::from(executable))
}

/// Every target of every member that holds its code.
pub fn programs(project_root: &Path, build_root: &Path) -> Result<Vec<Program>, String> {
    let build = cargo::prepare(project_root, build_root)?;
    let place = &build.place;
    let packages = build.workspace.packages.iter();
    let members: Vec<&str> = packages.map(|package| package.name.as_str()).collect();
    let own_target = &build.workspace.target_directory;
    seed(
        place.test_target.as_ref().unwrap_or(own_target),
        &place.ir_target,
        &members,
    )?;
    let mut programs = Vec::new();
    for package in &build.workspace.packages {
        assert!(!package.name.is_empty(), "cargo selects a package by name");
        for target in &package.targets {
            let kind = match target.kind {
                TargetKind::Library => "lib".to_owned(),
                TargetKind::Binary => format!("bin {}", target.name),
                TargetKind::Test => format!("test {}", target.name),
            };
            programs.push(Program {
                name: format!("{} ({kind})", package.name),
                package: package.name.clone(),
                target: target.clone(),
                build: build.clone(),
            });
        }
    }
    let names: BTreeSet<&str> = programs.iter().map(|program| &*program.name).collect();
    assert_eq!(names.len(), programs.len(), "cargo keeps names apart");
    if programs.is_empty() {
        return Err("the workspace has no library, binary or test to compile".to_owned());
    }
    Ok(programs)
}

/// Those of `programs` that a stack bound is of: what is shipped as a program. A workspace of
/// libraries has none, and the tests of each show how deep its own functions go.
pub fn started(programs: Vec<Program>) -> Vec<Program> {
    let has_binary = programs
        .iter()
        .any(|program| program.target.kind == TargetKind::Binary);
    let wanted = if has_binary {
        TargetKind::Binary
    } else {
        TargetKind::Library
    };
    let mut programs = programs;
    programs.retain(|program| program.target.kind == wanted);
    assert!(programs.iter().all(|program| !program.name.is_empty()));
    programs
}

/// The first time, starts a target folder of guardian's with clones of the dependencies in the
/// project's debug build. It holds cargo's lock on that build meanwhile, so no half-written
/// file is cloned. The project's own crates, `members`, are left out: they are built anew.
pub fn seed(source: &Path, guardians: &Path, members: &[&str]) -> Result<(), String> {
    assert_ne!(source, guardians, "guardian builds apart");
    assert!(guardians.is_absolute());
    let (source, seeded) = (source.join(DEBUG), guardians.join(DEBUG));
    if seeded.is_dir() {
        return Ok(());
    }
    let make = |folder: &Path| {
        std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))
    };
    make(&seeded)?;
    // The first is newer cargo's, which locks what it builds apart from what it hands out.
    let lock = std::fs::File::open(source.join(".cargo-build-lock"))
        .or_else(|_| std::fs::File::open(source.join(".cargo-lock")));
    if let Ok(lock) = &lock {
        lock.lock_shared()
            .map_err(|error| format!("cargo's lock on {}: {error}", source.display()))?;
    }
    // Older cargo keeps every crate in `deps`; newer, each package's in `build/<package>`.
    for folder in ["deps", ".fingerprint"] {
        crate::mutate::clone_cache(&source.join(folder), &seeded.join(folder));
    }
    let Ok(packages) = std::fs::read_dir(source.join("build")) else {
        return Ok(()); // Never built: this build is cold.
    };
    make(&seeded.join("build"))?;
    assert!(!members.is_empty(), "a workspace has a package");
    for package in packages.flatten() {
        let name = package.file_name();
        if !members.iter().any(|member| name == *member) {
            crate::mutate::clone_cache(&package.path(), &seeded.join("build").join(name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_programs_own_executable_is_found() {
        let target = cargo::Target {
            kind: TargetKind::Test,
            name: "cli".to_owned(),
            root: PathBuf::from("tests/cli.rs"),
        };
        let message = |kind, name| {
            let built = serde_json::json!({ "target": { "kind": [kind], "name": name },
                "executable": "/t/out" });
            executable(&built.to_string(), &target)
        };
        assert_eq!(message("test", "cli"), Some(PathBuf::from("/t/out")));
        assert_eq!(message("bin", "cli"), None);
        assert_eq!(message("test", "other"), None);
    }
}
