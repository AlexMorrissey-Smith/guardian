//! Which packages' tests passed, in `.guardian/rust/passed.txt`, with the hash of what those tests
//! are made from ([`crate::languages::rust::inputs`]). A package whose hash is still the same isn't
//! tested or fuzzed again, whatever happened to the repository in between: it is the contents that
//! count, not commits. `check --all` runs everything, and keeps what passes.
//!
//! A pass counts only when the files are the same after the tests as before them, so an edit made
//! meanwhile is never taken for tested. Without a `Cargo.lock` the dependencies can change by
//! themselves, so nothing is kept.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::git::Fingerprint;
use crate::languages::rust::cargo::{self, Build};
use crate::languages::rust::inputs::{self, Inputs};
use crate::project::Project;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FILE: &str = ".guardian/rust/passed.txt";
/// Where cargo-fuzz keeps a project's targets.
const FUZZ_PACKAGE: &str = "fuzz";
/// The step and the package that their passes go under.
const TARGETS: (&str, &str) = ("fuzz targets", "-");
/// What cargo reads above the workspace, too.
const SETTINGS: [&str; 4] = [
    "rust-toolchain",
    "rust-toolchain.toml",
    ".cargo/config",
    ".cargo/config.toml",
];
/// What cargo reads from the environment that changes every build.
const VARIABLES: [&str; 3] = ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN"];

/// What passed, by step and package.
type Passed = BTreeMap<(String, String), String>;

pub struct Kept {
    file: PathBuf,
    /// By package. None when nothing can be kept.
    hashes: Option<BTreeMap<String, String>>,
    /// The compiler and the settings, which every hash includes.
    tools: String,
    /// Of what cargo-fuzz's targets are made from. None when there are none, or it isn't known.
    targets: Option<String>,
    build_root: PathBuf,
    reruns_all: bool,
    passed: Mutex<Passed>,
}

impl Kept {
    /// What is known of this build's packages.
    pub fn open(project: &Project, (build, build_root): (&Build, &Path), reruns_all: bool) -> Kept {
        let root = &build.workspace.root;
        assert!(root.is_absolute(), "cargo gives whole paths");
        let file = project.root.join(FILE);
        assert!(file.starts_with(&project.root));
        let tools = tools(root);
        let hashes = if build.workspace.has_lock {
            hashes(build, &tools)
        } else {
            None
        };
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let known = hashes.as_ref();
        Kept {
            targets: known.and_then(|known| targets(build, build_root, known)),
            build_root: build_root.to_path_buf(),
            file,
            hashes,
            tools,
            reruns_all,
            passed: Mutex::new(parse(&text)),
        }
    }

    /// The packages that this step still has to run for. None for all of them.
    pub fn left(&self, step: &str) -> Option<Vec<String>> {
        assert!(!step.contains(['\t', '\n']), "it is one field of a line");
        let hashes = self.hashes.as_ref().filter(|_| !self.reruns_all)?;
        assert_ne!(hashes.len(), 0, "a build has a package");
        let passed = self.passed.lock().expect("no writer panics with the lock");
        let left = hashes.iter().filter(|(package, hash)| {
            passed.get(&(step.to_owned(), (*package).clone())) != Some(*hash)
        });
        let left: Vec<String> = left.map(|(package, _)| package.clone()).collect();
        assert!(left.len() <= hashes.len());
        (left.len() < hashes.len()).then_some(left)
    }

    /// Whether cargo-fuzz's targets still have to run.
    pub fn has_targets_left(&self) -> bool {
        assert!(!TARGETS.0.contains('\t'), "it is one field of a line");
        let Some(hash) = self.targets.as_ref().filter(|_| !self.reruns_all) else {
            return true;
        };
        let passed = self.passed.lock().expect("no writer panics with the lock");
        assert_eq!(hash.len(), 16, "64 bits in hex");
        passed.get(&(TARGETS.0.to_owned(), TARGETS.1.to_owned())) != Some(hash)
    }

    /// Keeps that cargo-fuzz's targets passed, if their files are as they were.
    pub fn targets_passed(&self, build: &Build) {
        assert!(self.build_root.is_absolute());
        let Some(before) = &self.targets else {
            return;
        };
        let after = hashes(build, &self.tools);
        let after = after.and_then(|hashes| targets(build, &self.build_root, &hashes));
        if after.as_ref() == Some(before) {
            let mut passed = self.passed.lock().expect("no writer panics with the lock");
            passed.insert((TARGETS.0.to_owned(), TARGETS.1.to_owned()), before.clone());
            assert!(!passed.is_empty());
            self.write(&passed);
        }
    }

    fn write(&self, passed: &Passed) {
        assert!(self.file.ends_with(FILE), "only guardian's file");
        assert!(self.hashes.is_some(), "or there is nothing to keep");
        if let Err(error) = crate::mutate::replace(&self.file, &text(passed)) {
            eprintln!(
                "guardian: {}: {error}; passes aren't kept",
                self.file.display()
            );
        }
    }

    /// Keeps that this step passed for these packages, or for all of them, if their files are as
    /// they were when it started.
    pub fn passed(&self, build: &Build, step: &str, packages: Option<&[String]>) {
        assert!(!step.contains(['\t', '\n']), "it is one field of a line");
        let Some(before) = &self.hashes else {
            return;
        };
        let after = hashes(build, &self.tools).unwrap_or_default();
        let mut passed = self.passed.lock().expect("no writer panics with the lock");
        for (package, hash) in before {
            let is_run = packages.is_none_or(|packages| packages.contains(package));
            if is_run && after.get(package) == Some(hash) {
                passed.insert((step.to_owned(), package.clone()), hash.clone());
            }
        }
        assert!(before.len() >= packages.map_or(0, <[String]>::len));
        self.write(&passed);
    }
}

/// The hash of what cargo-fuzz's targets in `build_root` are made from: their own package's
/// files, and the members it needs, whose hashes are given.
fn targets(build: &Build, build_root: &Path, hashes: &BTreeMap<String, String>) -> Option<String> {
    let folder = build_root.join(FUZZ_PACKAGE);
    if !folder.join("Cargo.toml").is_file() {
        return None;
    }
    let main = &build.workspace;
    let own = cargo::workspace(&folder).ok()?;
    if own.root == main.root {
        let package = main.owner(&folder.join("Cargo.toml"))?;
        return hashes.get(&package.name).cloned();
    }
    let mut all = Fingerprint::new();
    all.update(inputs::read(&own).ok()?.whole.as_bytes());
    for package in &main.packages {
        let manifest = main.root.join(&package.manifest);
        let is_needed = own
            .outside
            .iter()
            .any(|path| manifest.parent() == Some(path));
        if is_needed {
            all.update(hashes.get(&package.name)?.as_bytes());
        }
    }
    assert!(
        own.root.starts_with(&folder),
        "it is a workspace of its own"
    );
    assert!(hashes.len() <= main.packages.len());
    Some(all.hex())
}

fn hashes(build: &Build, tools: &str) -> Option<BTreeMap<String, String>> {
    assert!(!tools.is_empty(), "it is a hash");
    let Inputs { packages, .. } = match inputs::read(&build.workspace) {
        Ok(inputs) => inputs,
        Err(reason) => {
            eprintln!("guardian: {reason}, so every test runs");
            return None;
        }
    };
    assert_eq!(packages.len(), build.workspace.packages.len());
    let packages = packages.into_iter().map(|(package, hash)| {
        let mut all = Fingerprint::new();
        all.update(tools.as_bytes());
        all.update(hash.as_bytes());
        (package, all.hex())
    });
    Some(packages.collect())
}

/// The compiler, guardian's version, where the workspace is, and what cargo reads besides it.
fn tools(root: &Path) -> String {
    assert!(root.is_absolute(), "every folder above it is read");
    let mut tools = Fingerprint::new();
    tools.update(env!("CARGO_PKG_VERSION").as_bytes());
    // Before this, a pass was kept when no test had run.
    tools.update(b"a pass ran a test");
    tools.update(cargo::compiler_version(root).as_bytes());
    tools.update(root.as_os_str().as_encoded_bytes());
    for name in VARIABLES {
        let value = std::env::var_os(name).unwrap_or_default();
        tools.update(value.as_encoded_bytes());
    }
    for folder in root.ancestors().skip(1) {
        for name in SETTINGS {
            // Most aren't there.
            tools.update(&std::fs::read(folder.join(name)).unwrap_or_default());
        }
    }
    let hash = tools.hex();
    assert_eq!(hash.len(), 16, "64 bits in hex");
    hash
}

fn text(passed: &Passed) -> String {
    let lines = passed
        .iter()
        .map(|((step, package), hash)| format!("{step}\t{package}\t{hash}\n"));
    let text: String = lines.collect();
    assert!(text.is_empty() || text.ends_with('\n'));
    assert_eq!(text.lines().count(), passed.len());
    text
}

fn parse(text: &str) -> Passed {
    let lines = text.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split('\t').collect();
        let [step, package, hash] = fields[..] else {
            return None;
        };
        Some(((step.to_owned(), package.to_owned()), hash.to_owned()))
    });
    let passed: Passed = lines.collect();
    assert!(passed.keys().all(|(step, _)| !step.contains('\t')));
    assert!(passed.len() <= text.lines().count());
    passed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn package(dir: &TempDir) -> Build {
        dir.git(&["init", "-q"]);
        dir.write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
        );
        dir.write("Cargo.lock", "version = 4\n");
        for name in ["a", "b"] {
            let manifest = format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n");
            dir.write(&format!("{name}/Cargo.toml"), &manifest);
            dir.write(&format!("{name}/src/lib.rs"), "");
        }
        cargo::prepare(dir.path(), dir.path()).expect("cargo reads it")
    }

    /// A pass holds for the next run until the package's files change, comes back when they do,
    /// and isn't kept for files that changed while the tests ran.
    #[test]
    fn a_pass_holds_for_the_same_files() {
        let dir = TempDir::new("kept");
        let build = package(&dir);
        let project = Project::containing(dir.path());
        let open = |reruns_all| Kept::open(&project, (&build, dir.path()), reruns_all);
        let names = |names: &[&str]| Some(names.iter().map(|&n| n.to_owned()).collect::<Vec<_>>());
        let first = open(false);
        assert_eq!(first.left("dev"), None, "nothing passed yet");
        first.passed(&build, "dev", None);
        assert_eq!(first.left("dev"), names(&[]));
        assert_eq!(first.left("safe"), None, "that is another step");
        dir.write("a/src/lib.rs", "// new");
        let edited = open(false);
        assert_eq!(edited.left("dev"), names(&["a"]));
        assert_eq!(open(true).left("dev"), None, "all were asked for");
        dir.write("a/src/lib.rs", "// newer");
        edited.passed(&build, "dev", Some(&["a".to_owned()]));
        assert_eq!(open(false).left("dev"), names(&["a"]), "edited meanwhile");
        dir.write("a/src/lib.rs", "");
        assert_eq!(open(false).left("dev"), names(&[]), "it is as it passed");
    }

    /// cargo-fuzz's targets run again when their own files change, or those of a member that
    /// they need, and not for another's.
    #[test]
    fn fuzz_targets_follow_what_they_need() {
        let dir = TempDir::new("kept-fuzz");
        dir.write(
            "fuzz/Cargo.toml",
            "[package]\nname = \"f\"\nedition = \"2024\"\n[workspace]\n\
             [dependencies]\na = { path = \"../a\" }\n",
        );
        dir.write("fuzz/src/lib.rs", "");
        let build = package(&dir);
        // Files in no member's folder count for all, so this one's own hashes are what differ.
        let project = Project::containing(dir.path());
        let open = || Kept::open(&project, (&build, dir.path()), false);
        assert!(open().has_targets_left());
        open().targets_passed(&build);
        assert!(!open().has_targets_left());
        dir.write("b/src/lib.rs", "// new");
        assert!(!open().has_targets_left(), "it doesn't need that one");
        dir.write("a/src/lib.rs", "// new");
        assert!(open().has_targets_left());
        dir.write("a/src/lib.rs", "");
        dir.write("fuzz/src/lib.rs", "// new");
        assert!(open().has_targets_left());
    }

    #[test]
    fn nothing_is_kept_without_a_lock_file() {
        let dir = TempDir::new("kept-lock");
        let mut build = package(&dir);
        build.workspace.has_lock = false;
        let kept = Kept::open(
            &Project::containing(dir.path()),
            (&build, dir.path()),
            false,
        );
        kept.passed(&build, "dev", None);
        assert_eq!(kept.left("dev"), None);
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn passes_round_trip_through_text() {
        let line = "rust-test-dev\tapp\t00ff\n";
        assert_eq!(text(&parse(line)), line);
        assert_eq!(parse("cut\tshort"), Passed::new());
    }
}
