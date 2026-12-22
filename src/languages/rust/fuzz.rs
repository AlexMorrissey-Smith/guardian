//! Rust's fuzz runs. Two kinds, and each project has either, both or neither:
//!
//! - Seeded fuzz tests: `#[test] fn fuzz_<name>()`, which read how many inputs to try from
//!   `FUZZ_RUNS`. They run in `release-safe` if the project defines it, else in `release`, so
//!   many inputs take little time.
//! - cargo-fuzz targets, in `fuzz/`: coverage-guided. They are built once, with the nightly
//!   toolchain that cargo-fuzz needs, and then each is run by itself.
//!
//! The tests build in `.guardian/rust/fuzz-target` and the targets in
//! `.guardian/rust/guided-target`, so neither waits for cargo's lock on the other's. What
//! cargo-fuzz's targets find goes in `.guardian/rust/fuzz`. The project's own corpus and seeds
//! are read, and nothing is added.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::super::{FuzzCommand, FuzzLeft, Fuzzing};
use super::cargo::{self, Package, RELEASE_SAFE, TargetKind};
use super::visitor::is_test_code;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The names of the folders that the tests and cargo-fuzz's targets build in.
pub const TARGET: &str = "fuzz-target";
pub const GUIDED_TARGET: &str = "guided-target";
/// What each cargo-fuzz target found: inputs that reach new code, and ones that fail.
const FOUND: &str = ".guardian/rust/fuzz";
/// Where cargo-fuzz keeps a project's targets.
const FUZZ_PACKAGE: &str = "fuzz";
/// The folders in it that can hold inputs to start from, each with one folder per target.
const INPUTS: [&str; 2] = ["corpus", "seeds"];
/// How long one cargo-fuzz target runs when no count of inputs was asked for. The sanitizer
/// makes each input slow: 100,000 took guardian's own lint target 10 minutes.
const GUIDED_SECONDS_MAX: u64 = 30;
/// More modules than this in one file, and the search for fuzz tests stops.
const ITEMS_MAX: usize = 100_000;

/// The fuzz runs of the build in `root`, whose sources are `files`. `configured` is the
/// project's own command for its seeded tests, if it has one. With `left`, only those that
/// changed since they passed.
pub fn runs(
    (project_root, root): (&Path, &Path),
    configured: Option<Vec<String>>,
    files: &[(PathBuf, String)],
    runs: u64,
    left: Option<&FuzzLeft>,
) -> Result<Fuzzing, String> {
    assert!(project_root.is_absolute());
    assert!(root.starts_with(project_root));
    let mut fuzzing = Fuzzing::default();
    let tests = files.iter().filter(|(_, text)| has_fuzz_test(text));
    let tests: Vec<&Path> = tests.map(|(path, _)| path.as_path()).collect();
    if configured.is_some() || !tests.is_empty() {
        let packages = left.and_then(|left| left.packages.as_deref());
        add_tests(
            (project_root, root),
            configured,
            &tests,
            packages,
            &mut fuzzing,
        )?;
    }
    let names = cargo_fuzz_targets(root)?;
    if names.is_empty() {
        return Ok(fuzzing);
    }
    if left.is_some_and(|left| !left.has_targets) {
        fuzzing.kept.push("targets".to_owned());
        return Ok(fuzzing);
    }
    match why_not(root) {
        Some(reason) => fuzzing
            .skipped
            .push(format!("{}: {reason}", names.join(", "))),
        None => fuzzing
            .commands
            .extend(guided(project_root, root, &names, runs)?),
    }
    assert!(!fuzzing.commands.is_empty() || !fuzzing.skipped.is_empty());
    let mut commands = fuzzing.commands.iter();
    assert!(commands.all(|command| !command.argv.is_empty()));
    Ok(fuzzing)
}

/// Adds the run of the seeded tests in these files: those in the packages that are `left`, if
/// only some are.
fn add_tests(
    (project_root, root): (&Path, &Path),
    configured: Option<Vec<String>>,
    tests: &[&Path],
    left: Option<&[String]>,
    fuzzing: &mut Fuzzing,
) -> Result<(), String> {
    assert!(configured.is_some() || !tests.is_empty());
    assert!(root.starts_with(project_root));
    let target = cargo::own_target(project_root, TARGET)?;
    let build = cargo::prepare(project_root, root)?;
    let is_left = |path: &Path| {
        let owner = build.workspace.owner(path);
        owner.is_some_and(|package| left.is_none_or(|left| left.contains(&package.name)))
    };
    let has_tests = tests
        .iter()
        .any(|path| build.workspace.owner(path).is_some());
    let tests: Vec<&Path> = tests.iter().copied().filter(|path| is_left(path)).collect();
    let owners = tests.iter().filter_map(|path| build.workspace.owner(path));
    let packages: BTreeSet<&str> = owners.map(|package: &Package| &*package.name).collect();
    let (argv, environment) = match configured {
        // The project's own command can run any package's.
        Some(argv) if left.is_none_or(|left| !left.is_empty()) => (argv, variables(&target)),
        None if !packages.is_empty() => {
            let mut argv = seeded(&build.workspace, &packages, &target);
            argv.extend(holders(&build.workspace, &tests));
            (argv, Vec::new())
        }
        Some(_) | None => {
            // Or they are another build's.
            if has_tests || left.is_some() {
                fuzzing.kept.push("tests".to_owned());
            }
            return Ok(());
        }
    };
    fuzzing.commands.push(FuzzCommand {
        name: "tests".to_owned(),
        seconds_max: None,
        argv,
        environment,
        directory: build.place.directory.clone(),
        is_build: false,
    });
    Ok(())
}

/// `cargo test` for the fuzz tests of these packages.
fn seeded(workspace: &cargo::Workspace, packages: &BTreeSet<&str>, target: &Path) -> Vec<String> {
    assert!(!packages.is_empty(), "with none, cargo tests the default");
    let place = cargo::building_in(target);
    let mut argv = vec!["cargo", "test", "--no-fail-fast"];
    argv.extend(place.iter().map(String::as_str));
    argv.extend(packages.iter().flat_map(|name| ["-p", name]));
    argv.extend(workspace.locking());
    assert!(argv.contains(&"-p"), "only these packages are built");
    let profile = if workspace.has_release_safe {
        RELEASE_SAFE
    } else {
        "release"
    };
    argv.extend(["--profile", profile, "fuzz_"]);
    argv.into_iter().map(str::to_owned).collect()
}

/// What selects the targets that hold these files, so no other is built. Nothing, for all of
/// them, where a file's place doesn't say which it is in.
fn holders(workspace: &cargo::Workspace, files: &[&Path]) -> Vec<String> {
    assert!(!files.is_empty(), "there are fuzz tests");
    let mut chosen = BTreeSet::new();
    for path in files {
        let Some(package) = workspace.owner(path) else {
            continue; // Another build's.
        };
        let manifest = workspace.root.join(&package.manifest);
        let folder = manifest.parent().unwrap_or(&workspace.root);
        let source = folder.join("src");
        let before = chosen.len();
        let mut is_known = false;
        for target in &package.targets {
            let near = target.root.parent().unwrap_or(folder);
            let holds = match target.kind {
                TargetKind::Library => path.starts_with(&source),
                TargetKind::Binary => path.starts_with(&source) && target.root.starts_with(&source),
                // `tests/it/main.rs` has its modules beside it; `tests/it.rs`, all of `tests`.
                TargetKind::Test => path.starts_with(near),
            };
            if holds {
                is_known = true;
                let name = (target.kind != TargetKind::Library).then_some(&target.name);
                chosen.insert((target.kind.flag(), name));
            }
        }
        assert!(chosen.len() >= before);
        if !is_known {
            return Vec::new();
        }
    }
    let words = chosen.into_iter();
    words
        .flat_map(|(flag, name)| [Some(flag.to_owned()), name.cloned()])
        .flatten()
        .collect()
}

/// The same for a command that may not be cargo's own.
fn variables(target: &Path) -> Vec<(String, String)> {
    assert!(target.is_absolute(), "cargo runs in other folders");
    let target = target.to_string_lossy().into_owned();
    ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"]
        .map(|name| (name.to_owned(), target.clone()))
        .to_vec()
}

/// One build of every cargo-fuzz target, then a run of each. They are run directly, since
/// `cargo fuzz run` writes to the project's `fuzz/`.
fn guided(
    project_root: &Path,
    root: &Path,
    names: &[String],
    runs: u64,
) -> Result<Vec<FuzzCommand>, String> {
    assert_ne!(names.len(), 0, "there is something to run");
    assert!(root.starts_with(project_root));
    let target = cargo::own_target(project_root, GUIDED_TARGET)?;
    let mut build: Vec<String> = ["cargo", "+nightly", "fuzz", "build", "--target-dir"]
        .map(str::to_owned)
        .to_vec();
    build.push(target.to_string_lossy().into_owned());
    // cargo-fuzz's default is 1, which compiles each crate on one core. guardian's own took
    // 49 s, and takes 14 s like this; the fuzzers try inputs at nearly the same speed.
    build.extend(["--codegen-units", "16"].map(str::to_owned));
    let mut commands = vec![FuzzCommand {
        name: "build".to_owned(),
        seconds_max: None,
        argv: build,
        environment: variables(&target),
        directory: root.to_path_buf(),
        is_build: true,
    }];
    let programs = target.join(host()?).join("release");
    for name in names {
        let found = project_root.join(FOUND).join(name);
        assert!(!found.starts_with(root.join(FUZZ_PACKAGE)), "only read");
        let (corpus, failing) = (found.join("corpus"), found.join("failing"));
        for folder in [&corpus, &failing] {
            std::fs::create_dir_all(folder)
                .map_err(|error| format!("{}: {error}", folder.display()))?;
        }
        let mut argv = vec![programs.join(name).to_string_lossy().into_owned()];
        // libFuzzer adds what it finds to the first folder, and only reads the others.
        argv.push(corpus.to_string_lossy().into_owned());
        let given = INPUTS.map(|inputs| root.join(FUZZ_PACKAGE).join(inputs).join(name));
        let given = given.iter().filter(|folder| folder.is_dir());
        argv.extend(given.map(|folder| folder.to_string_lossy().into_owned()));
        argv.push(format!("-runs={runs}"));
        let seconds_max = (runs == crate::fuzz::RUNS_DEFAULT).then_some(GUIDED_SECONDS_MAX);
        argv.extend(seconds_max.map(|seconds| format!("-max_total_time={seconds}")));
        argv.push(format!("-artifact_prefix={}/", failing.display()));
        commands.push(FuzzCommand {
            name: name.clone(),
            seconds_max,
            argv,
            // As cargo-fuzz sets it: Rust's own crates break that rule.
            environment: vec![(
                "ASAN_OPTIONS".to_owned(),
                "detect_odr_violation=0".to_owned(),
            )],
            directory: root.to_path_buf(),
            is_build: false,
        });
    }
    assert_eq!(commands.len(), names.len() + 1);
    Ok(commands)
}

/// The machine's target triple, which names the folder that cargo-fuzz builds in.
fn host() -> Result<String, String> {
    let mut command = Command::new("rustc");
    let output = crate::process::output(command.args(["+nightly", "-vV"]))
        .map_err(|error| format!("rustc +nightly -vV: {error}"))?;
    let version = String::from_utf8_lossy(&output.stdout);
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .ok_or("rustc +nightly -vV names no host")?;
    assert!(!host.contains('/'), "{host}");
    assert!(host.contains('-'), "{host}");
    Ok(host.to_owned())
}

/// Why the cargo-fuzz targets can't be run here, if they can't.
fn why_not(root: &Path) -> Option<&'static str> {
    assert!(root.is_absolute());
    assert!(root.join(FUZZ_PACKAGE).is_dir(), "it has targets");
    let succeeds = |folder: &Path, arguments: &[&str]| {
        let mut command = Command::new("cargo");
        command.args(arguments).current_dir(folder);
        crate::process::output(&mut command).is_ok_and(|output| output.status.success())
    };
    if !succeeds(root, &["+nightly", "fuzz", "--version"]) {
        return Some("they need a nightly toolchain and `cargo install cargo-fuzz`");
    }
    let locked = ["metadata", "--locked", "--format-version", "1"];
    if !succeeds(&root.join(FUZZ_PACKAGE), &locked) {
        return Some(
            "`fuzz/Cargo.lock` is missing or out of date, and building would write it; run \
             `cargo check` in `fuzz/`",
        );
    }
    None
}

/// Whether `text` holds a test whose name starts with `fuzz_`.
fn has_fuzz_test(text: &str) -> bool {
    // Most files have none, and then nothing is parsed.
    if !text.contains("fn fuzz_") {
        return false;
    }
    let found = super::on_deep_stack(text, || {
        let Ok(file) = syn::parse_file(text) else {
            return false;
        };
        let mut pending: Vec<&syn::Item> = file.items.iter().collect();
        for _ in 0..ITEMS_MAX {
            match pending.pop() {
                None => return false,
                Some(syn::Item::Fn(function)) => {
                    let name = function.sig.ident.to_string();
                    if name.starts_with("fuzz_") && is_test_code(&function.attrs) {
                        return true;
                    }
                }
                Some(syn::Item::Mod(module)) => {
                    pending.extend(module.content.iter().flat_map(|(_, items)| items));
                }
                Some(_) => {}
            }
        }
        false
    });
    found.unwrap_or_else(|error| {
        eprintln!("guardian: looking for fuzz tests: {error}");
        false
    })
}

/// The names of the cargo-fuzz targets that `root`'s `fuzz/Cargo.toml` declares.
fn cargo_fuzz_targets(root: &Path) -> Result<Vec<String>, String> {
    let path = root.join(FUZZ_PACKAGE).join(super::BUILD_FILE);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    assert!(path.starts_with(root));
    let manifest = cargo::read_manifest(&path)?;
    let metadata = manifest.get("package").and_then(|one| one.get("metadata"));
    let marked = metadata.and_then(|metadata| metadata.get("cargo-fuzz"));
    if marked.and_then(toml::Value::as_bool) != Some(true) {
        return Ok(Vec::new()); // Some other package of that name.
    }
    let targets = manifest.get("bin").and_then(toml::Value::as_array);
    let names = targets.into_iter().flatten();
    let names = names.filter_map(|target| target.get("name")?.as_str().map(str::to_owned));
    let names: Vec<String> = names.collect();
    assert!(names.len() <= targets.map_or(0, Vec::len));
    Ok(names)
}

/// The path of the failing input that a line of libFuzzer's output says it saved, as in
/// `artifact_prefix='/a/'; Test unit written to /a/crash-0f`.
pub fn saved_input(line: &str) -> Option<&str> {
    let (_, path) = line.split_once("Test unit written to ")?;
    let path = path.trim();
    (!path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a test counts: not a helper of that name, nor the name in a string.
    #[test]
    fn fuzz_tests_are_found_by_name() {
        assert!(has_fuzz_test("#[test]\nfn fuzz_decode() {}"));
        assert!(has_fuzz_test(
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn fuzz_x() {}\n}"
        ));
        assert!(!has_fuzz_test("pub fn fuzz_runs() {}"));
        assert!(!has_fuzz_test("#[test]\nfn decode() { f(\"fn fuzz_x\") }"));
        assert!(!has_fuzz_test("#[test]\nfn fuzz_x( {}"));
    }

    /// guardian's own targets are found by their manifest, and a folder that only has the name
    /// isn't cargo-fuzz's.
    #[test]
    fn cargo_fuzz_targets_come_from_the_manifest() {
        let own = cargo_fuzz_targets(Path::new(env!("CARGO_MANIFEST_DIR")));
        let own = own.expect("guardian's fuzz/Cargo.toml reads");
        assert!(own.contains(&"rust_lint".to_owned()), "{own:?}");
        let dir = crate::testing::TempDir::new("cargo-fuzz");
        assert_eq!(cargo_fuzz_targets(dir.path()), Ok(Vec::new()));
        dir.write(
            "fuzz/Cargo.toml",
            "[package]\nname = \"a\"\n[[bin]]\nname = \"b\"\n",
        );
        assert_eq!(cargo_fuzz_targets(dir.path()), Ok(Vec::new()));
        dir.write("fuzz/Cargo.toml", "package = 3 4");
        assert!(cargo_fuzz_targets(dir.path()).is_err());
    }

    /// Only the targets that can hold a fuzz test are built, or all where that isn't clear.
    #[test]
    fn fuzz_tests_choose_their_targets() {
        let dir = crate::testing::TempDir::new("fuzz-targets");
        dir.write("Cargo.toml", "[package]\nname = \"a\"\n");
        let target = |kind, name: &str, root: &str| cargo::Target {
            kind,
            name: name.to_owned(),
            root: dir.path().join(root),
        };
        let workspace = cargo::Workspace {
            root: dir.path().to_path_buf(),
            packages: vec![Package {
                name: "a".to_owned(),
                manifest: PathBuf::from("Cargo.toml"),
                has_own_lints: false,
                has_own_harness: false,
                needs: Vec::new(),
                targets: vec![
                    target(TargetKind::Library, "a", "src/lib.rs"),
                    target(TargetKind::Test, "it", "tests/it/main.rs"),
                    target(TargetKind::Test, "ui", "tests/ui/main.rs"),
                ],
            }],
            is_workspace: false,
            has_release_safe: false,
            has_lock: false,
            target_directory: dir.path().join("target"),
            outside: Vec::new(),
        };
        let chosen = |file: &str| holders(&workspace, &[&dir.path().join(file)]);
        dir.write("src/lib.rs", "");
        dir.write("tests/it/fuzz.rs", "");
        assert_eq!(chosen("src/parse.rs"), ["--lib"]);
        assert_eq!(chosen("tests/it/fuzz.rs"), ["--test", "it"]);
        assert_eq!(chosen("other/fuzz.rs"), Vec::<String>::new());
    }

    #[test]
    fn libfuzzer_names_the_input_it_saves() {
        let line = "artifact_prefix='/a b/'; Test unit written to /a b/crash-0f";
        assert_eq!(saved_input(line), Some("/a b/crash-0f"));
        assert_eq!(saved_input("#2 INITED cov: 5"), None);
        assert_eq!(saved_input("Test unit written to "), None);
    }
}
