//! The programs a Rust workspace's code is compiled into, for the call graph: each member's
//! library, binaries and test targets, built with their tests, to LLVM IR in debug mode with no
//! LTO. Calls into another crate are only declared in a program, so a cycle that crosses crates
//! isn't seen; one within a crate is, across all of its files.
//!
//! One cargo command builds them all, side by side ([`super::wrapper`]). The builds go in
//! `.guardian/rust/ir-target`, never the project's `target`: rustc gets extra arguments for
//! these crates, so cargo would build them again at the project's next `cargo test`. That
//! folder starts as a copy-on-write clone of the project's debug build, so the dependencies
//! come built. The arguments never change, so cargo skips a crate that hasn't changed, and
//! rustc compiles only the changed part of one that has.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::cargo::{self, Build, TargetKind};
use super::{digest, wrapper};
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
    /// The package's `Cargo.toml`, from the workspace's root: packages can have targets of the
    /// same name.
    manifest: PathBuf,
    target: cargo::Target,
    build: Build,
    /// Its tests, built for the call graph, or why they weren't.
    built: Result<PathBuf, String>,
}

impl Program {
    /// What the call graph reads of its IR.
    pub fn ir(&self) -> Result<String, String> {
        let executable = self.built.clone()?;
        assert!(executable.starts_with(&self.build.place.ir_target));
        if let Some(digest) = digest::current(&executable)? {
            return Ok(digest);
        }
        // Without its output, cargo builds it again.
        std::fs::remove_file(&executable)
            .map_err(|error| format!("{}: {error}", executable.display()))?;
        let mut again = [self.clone()];
        build_tests(&self.build, &mut again)?;
        assert_eq!(again[0].built.as_ref(), Ok(&executable), "it has one name");
        assert!(executable.is_file(), "it was built again");
        digest::current(&executable)?
            .ok_or_else(|| format!("rustc wrote no IR beside {}", executable.display()))
    }

    /// Its own executable among these. Packages can have targets of the same name.
    fn pick(&self, found: &[Built]) -> Option<PathBuf> {
        assert!(
            self.manifest.is_relative(),
            "it is from the workspace's root"
        );
        // Both sides as the system names them, since a temporary folder can have two names.
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let manifest = real(&self.build.place.directory.join(&self.manifest));
        assert!(manifest.is_absolute());
        let own = found
            .iter()
            .find(|one| one.is_of(&self.target) && real(&one.manifest) == manifest);
        own.map(|own| own.executable.clone())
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
        assert!(
            !rustc_arguments.is_empty(),
            "or it is the project's own build"
        );
        assert_ne!(target, self.build.workspace.target_directory);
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
        let remap = remap(&self.build);
        arguments.extend(remap.as_deref());
        let mut command = self.build.command(Some(target), &arguments);
        // Where the project's configuration builds elsewhere, this must not.
        command.env("CARGO_BUILD_BUILD_DIR", target);
        command.envs(variables.iter().copied());
        let output =
            crate::process::output(&mut command).map_err(|error| format!("cargo: {error}"))?;
        if !output.status.success() {
            return Err(not_compiled(&output.stderr));
        }
        let messages = String::from_utf8_lossy(&output.stdout);
        let built = messages.lines().filter_map(Built::read);
        let mut own = built.filter(|one| one.is_of(&self.target));
        let executable = own.next().map(|one| one.executable);
        let executable = executable.ok_or("cargo named no executable for it")?;
        assert!(
            executable.starts_with(target),
            "{} isn't in guardian's folder",
            executable.display()
        );
        Ok(executable)
    }
}

/// An executable that one of cargo's messages says it built.
#[derive(Debug)]
struct Built {
    target: cargo::Target,
    /// Its package's `Cargo.toml`.
    manifest: PathBuf,
    /// With its tests. A test target's build also names the package's binaries, which the tests
    /// can run.
    has_tests: bool,
    executable: PathBuf,
}

impl Built {
    fn read(message: &str) -> Option<Built> {
        assert!(!message.contains('\n'), "cargo gives one to a line");
        let value: serde_json::Value = serde_json::from_str(message).ok()?;
        Some(Built {
            executable: PathBuf::from(value["executable"].as_str()?),
            target: cargo::target(&value["target"])?,
            manifest: PathBuf::from(value["manifest_path"].as_str().unwrap_or_default()),
            has_tests: value["profile"]["test"] == true,
        })
    }

    /// By kind and name: in a copy, its root file is the copy's.
    fn is_of(&self, target: &cargo::Target) -> bool {
        assert!(!target.name.is_empty(), "every target has a name");
        self.target.kind == target.kind && self.target.name == target.name
    }
}

/// In a copy, the source paths name the copy's folder: what has rustc name the project's.
fn remap(build: &Build) -> Option<String> {
    let (directory, root) = (&build.place.directory, &build.workspace.root);
    assert!(directory.is_absolute());
    assert!(root.is_absolute());
    let prefixes = format!("{}={}", directory.display(), root.display());
    (directory != root).then(|| format!("--remap-path-prefix={prefixes}"))
}

fn not_compiled(stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    let shown = &lines[lines.len().saturating_sub(ERROR_LINES_SHOWN_MAX)..];
    assert!(shown.len() <= ERROR_LINES_SHOWN_MAX);
    format!("it didn't compile\n{}", shown.join("\n"))
}

/// Builds every target's tests in one cargo command, and gives each of `programs` its own.
/// What that leaves is built by itself: a target that doesn't compile, for its own errors, and
/// one marked `test = false`, which `--tests` leaves out.
fn build_tests(build: &Build, programs: &mut [Program]) -> Result<(), String> {
    assert!(!programs.is_empty(), "there is something to build");
    let mut together = vec!["build", "--profile", "test", "--tests", "--keep-going"];
    together.extend(build.workspace.scope());
    let (found, _) = compile_tests(build, &together)?;
    for program in programs {
        let mut own = program.pick(&found);
        let mut errors = String::new();
        if own.is_none() {
            let mut alone = vec!["test", "--no-run", "-p", &program.package];
            alone.push(program.target.kind.flag());
            if program.target.kind != TargetKind::Library {
                alone.push(&program.target.name);
            }
            let (again, stderr) = compile_tests(build, &alone)?;
            own = program.pick(&again);
            errors = not_compiled(&stderr);
        }
        assert!(
            own.is_some() || !errors.is_empty(),
            "it has one or the other"
        );
        program.built = own.ok_or(errors);
    }
    Ok(())
}

/// Runs one cargo command that builds tests, with guardian's arguments for the compiler. Gives
/// what it built, and its error output.
fn compile_tests(build: &Build, command: &[&str]) -> Result<(Vec<Built>, Vec<u8>), String> {
    let target = &build.place.ir_target;
    assert!(target.is_absolute(), "rustc runs in another folder");
    let mut arguments = command.to_vec();
    arguments.extend(build.workspace.locking());
    arguments.extend(["--message-format", "json-render-diagnostics"]);
    let mut cargo = build.command(Some(target), &arguments);
    // Where the project's configuration builds elsewhere, this must not.
    cargo.env("CARGO_BUILD_BUILD_DIR", target);
    // An incremental build keeps a second copy of the IR: 16 GB of it for a large workspace.
    cargo.env("CARGO_INCREMENTAL", "0");
    let remap = remap(build);
    let mut added = RUSTC_ARGUMENTS.to_vec();
    added.extend(remap.as_deref());
    wrapper::wrap(&mut cargo, &added)?;
    let output = crate::process::output(&mut cargo).map_err(|error| format!("cargo: {error}"))?;
    let messages = String::from_utf8_lossy(&output.stdout);
    let found = messages.lines().filter_map(Built::read);
    let found: Vec<Built> = found.filter(|one| one.has_tests).collect();
    let mut places = found.iter().map(|one| &one.executable);
    assert!(places.all(|path| path.starts_with(target)));
    Ok((found, output.stderr))
}

/// Every target of every member that holds its code, built with its tests.
pub fn programs(project_root: &Path, build_root: &Path) -> Result<Vec<Program>, String> {
    let build = cargo::prepare(project_root, build_root)?;
    let place = &build.place;
    let packages = build.workspace.packages.iter();
    let members: Vec<&str> = packages.map(|package| package.name.as_str()).collect();
    let own_target = &build.workspace.target_directory;
    let source = place.test_target.as_ref().unwrap_or(own_target);
    seed(source, &place.ir_target, &members)?;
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
                manifest: package.manifest.clone(),
                target: target.clone(),
                build: build.clone(),
                built: Err("it isn't built yet".to_owned()),
            });
        }
    }
    let names: BTreeSet<&str> = programs.iter().map(|program| &*program.name).collect();
    assert_eq!(names.len(), programs.len(), "cargo keeps names apart");
    if programs.is_empty() {
        return Err("the workspace has no library, binary or test to compile".to_owned());
    }
    build_tests(&build, &mut programs)?;
    Ok(programs)
}

/// Whether two folders are on one disk, where a copy can share its space. One that isn't made
/// yet is where the nearest folder above it is.
fn on_one_disk(one: &Path, other: &Path) -> bool {
    assert!(one.is_absolute());
    assert!(other.is_absolute());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let disk = |path: &Path| {
            let made = path.ancestors().find_map(|path| path.metadata().ok());
            made.map(|folder| folder.dev())
        };
        disk(one).is_some() && disk(one) == disk(other)
    }
    #[cfg(not(unix))]
    false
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
    // A copy to another disk costs about what building there does.
    if seeded.is_dir() || !on_one_disk(&source, &seeded) {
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
    fn a_folder_that_is_not_made_yet_has_a_disk() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(on_one_disk(here, &here.join("none/yet")), cfg!(unix));
        assert!(!on_one_disk(here, Path::new("/dev")));
    }

    #[test]
    fn the_programs_own_executable_is_found() {
        let target = cargo::Target {
            kind: TargetKind::Test,
            name: "cli".to_owned(),
            root: PathBuf::from("tests/cli.rs"),
        };
        let message = |kind, name| {
            let built = serde_json::json!({ "target": { "kind": [kind], "name": name },
                "profile": { "test": true }, "executable": "/t/out" });
            Built::read(&built.to_string()).expect("it names an executable")
        };
        let own = message("test", "cli");
        assert!(own.is_of(&target));
        assert!(own.has_tests);
        assert_eq!(own.executable, PathBuf::from("/t/out"));
        assert!(!message("bin", "cli").is_of(&target));
        assert!(!message("test", "other").is_of(&target));
        assert!(Built::read("{\"executable\": null}").is_none());
    }
}
