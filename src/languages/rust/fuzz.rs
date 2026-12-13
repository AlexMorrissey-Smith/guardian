//! Rust's fuzz runs. Two kinds, and `check` runs whichever the build has:
//!
//! - Seeded fuzz tests: `#[test] fn fuzz_<name>()` functions that read how many inputs to
//!   try from `FUZZ_RUNS`. They run in `release-safe` when the project defines it (what
//!   ships), else in `release`, so many inputs take little time.
//! - cargo-fuzz targets, `fuzz/fuzz_targets/<name>.rs`: coverage-guided, one run per target.
//!   cargo-fuzz needs a nightly toolchain.

use super::super::FuzzCommand;
use std::path::Path;

/// Where cargo-fuzz keeps its targets, from the build root.
const CARGO_FUZZ_TARGETS: &str = "fuzz/fuzz_targets";

/// Whether the manifest at `root` defines the `release-safe` profile.
pub fn has_release_safe(root: &Path) -> bool {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    manifest
        .lines()
        .any(|line| line.trim() == "[profile.release-safe]")
}

pub fn fuzz_commands(root: &Path, sources: &[String], runs: u64) -> Vec<FuzzCommand> {
    let mut commands = Vec::new();
    if sources.iter().any(|text| has_fuzz_test(text)) {
        let profile = if has_release_safe(root) {
            "release-safe"
        } else {
            "release"
        };
        let argv = [
            "cargo",
            "test",
            "--workspace",
            "--profile",
            profile,
            "fuzz_",
        ];
        commands.push(FuzzCommand {
            name: "tests".to_owned(),
            argv: argv.map(str::to_owned).to_vec(),
        });
    }
    for target in cargo_fuzz_targets(root) {
        let argv = vec![
            "cargo".to_owned(),
            "+nightly".to_owned(),
            "fuzz".to_owned(),
            "run".to_owned(),
            target.clone(),
            "--".to_owned(),
            format!("-runs={runs}"),
        ];
        commands.push(FuzzCommand { name: target, argv });
    }
    commands
}

/// Whether `text` declares a `fn fuzz_` function. Only test code calls a function by that
/// name, so a match is a fuzz test.
fn has_fuzz_test(text: &str) -> bool {
    text.match_indices("fn fuzz_").any(|(at, _)| {
        at == 0
            || text[..at]
                .ends_with(|character: char| !character.is_alphanumeric() && character != '_')
    })
}

/// The cargo-fuzz targets under `root`, sorted by name.
fn cargo_fuzz_targets(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join(CARGO_FUZZ_TARGETS)) else {
        return Vec::new();
    };
    let mut targets: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .filter_map(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned)
        })
        .collect();
    targets.sort();
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzz_tests_are_found_by_name() {
        assert!(has_fuzz_test("#[test]\nfn fuzz_decode() {}"));
        assert!(has_fuzz_test("    fn fuzz_x() {}"));
        assert!(!has_fuzz_test("fn unfuzz_x() {}"));
        assert!(!has_fuzz_test("fn decode() {}"));
    }

    /// guardian's own tree has cargo-fuzz targets and no seeded fuzz tests in these sources.
    #[test]
    fn cargo_fuzz_targets_each_get_a_run() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let commands = fuzz_commands(root, &[], 7);
        let names: Vec<&str> = commands
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert!(names.contains(&"rust_lint"), "{names:?}");
        let rust_lint = commands.iter().find(|command| command.name == "rust_lint");
        let argv = &rust_lint.expect("found above").argv;
        assert_eq!(argv[argv.len() - 1], "-runs=7");
    }
}
