//! Swift's check-time tools: the strict build, `swift format lint`, and the tests. Each tool's
//! findings are mapped to the rule they check by the registry's `[languages.swift]` settings.

use crate::finding::Finding;
use crate::project::Project;
use crate::registry::{Language, LintSettings, Registry, TypeSettings};
use crate::report::{FileFindings, Located};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the strict build keeps its products, under the project root: apart from `.build`,
/// so the project's own build keeps its flags and its cache.
const BUILD_DIRECTORY: &str = ".guardian/swift";
/// The configuration `swift format lint` runs with, under the project root.
const FORMAT_CONFIG: &str = ".guardian/swift-format.json";
/// Flags that shape the build's output for guardian to read, on top of the registry's. The
/// native build system keeps compiling a module's other files after one fails, so every
/// diagnostic is printed, and a module that failed is compiled whole the next time.
const OUTPUT_FLAGS: [&str; 11] = [
    "--build-system",
    "native",
    "--build-tests",
    "-Xswiftc",
    "-print-diagnostic-groups",
    "-Xswiftc",
    "-diagnostic-style",
    "-Xswiftc",
    "llvm",
    "-Xswiftc",
    "-continue-building-after-errors",
];

fn type_settings(registry: &Registry) -> Result<&TypeSettings, String> {
    registry
        .language(Language::Swift)
        .types
        .as_ref()
        .ok_or_else(|| "the registry has no build settings for Swift".to_owned())
}

fn lint_settings(registry: &Registry) -> Result<&LintSettings, String> {
    registry
        .language(Language::Swift)
        .lints
        .as_ref()
        .ok_or_else(|| "the registry has no swift format settings for Swift".to_owned())
}

/// The strict build's directory for the package at `build_root`.
fn build_directory(project: &Project, build_root: &Path) -> PathBuf {
    let directory = project.root.join(BUILD_DIRECTORY);
    match project.relative(build_root) {
        Some(relative) if relative != "." => directory.join(relative),
        _ => directory,
    }
}

/// Builds the package and its tests with the registry's strict flags, and returns the
/// compiler's diagnostics in the project's Swift files. An error means the build couldn't
/// run, or failed without saying where.
pub fn build(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
) -> Result<Vec<FileFindings>, String> {
    let settings = type_settings(registry)?;
    let scratch = build_directory(project, build_root);
    if !build_root.join("Package.swift").is_file() {
        return build_xcode(project, build_root, &scratch, settings);
    }
    let mut built = run_build(&scratch, build_root, settings)?;
    // A project moved since its last check: Clang's module cache records the old path, and
    // every compile fails. The cache is guardian's own, so it goes and the build runs again.
    if built.1.contains(MOVED_CACHE) {
        for triple in std::fs::read_dir(&scratch).into_iter().flatten().flatten() {
            for configuration in ["debug", "release"] {
                let cache = triple.path().join(configuration).join("ModuleCache");
                // A cache that is already gone needs nothing more; one that stays fails the
                // build again, which reports it.
                if let Err(error) = std::fs::remove_dir_all(&cache) {
                    debug_assert!(error.kind() != std::io::ErrorKind::InvalidInput, "{error}");
                }
            }
        }
        built = run_build(&scratch, build_root, settings)?;
    }
    let (succeeded, text) = built;
    let printed = parse_build(&text, settings);
    if printed.is_empty() && !succeeded {
        let shown: Vec<&str> = text.lines().rev().take(20).collect();
        let tail: Vec<&str> = shown.into_iter().rev().collect();
        return Err(format!(
            "swift build failed:\n{}",
            strip_color(&tail.join("\n"))
        ));
    }
    let found = with_serialized(
        printed,
        serialized(&dia_files(&scratch), build_root, settings),
    );
    Ok(own_files(project, build_root, found))
}

/// The strict build of an Xcode project, through `xcodebuild`.
fn build_xcode(
    project: &Project,
    build_root: &Path,
    scratch: &Path,
    settings: &TypeSettings,
) -> Result<Vec<FileFindings>, String> {
    let xcode = super::xcode::Xcode::find(build_root)?;
    let argv = xcode.build_command(scratch, &super::xcode::swiftc_flags(&settings.flags));
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("xcodebuild: {error}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = parse_build(&text, settings);
    if printed.is_empty() && !output.status.success() {
        let failed: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("error:"))
            .take(20)
            .collect();
        return Err(format!("xcodebuild failed:\n{}", failed.join("\n")));
    }
    let dia = super::xcode::dia_files(scratch);
    let found = with_serialized(printed, serialized(&dia, build_root, settings));
    Ok(own_files(project, build_root, found))
}

/// The printed diagnostics, and those only the `.dia` files hold, once each.
fn with_serialized(mut found: Vec<Located>, kept: Vec<Located>) -> Vec<Located> {
    for (file, finding) in kept {
        let seen = found.iter().any(|(path, earlier)| {
            *path == file
                && earlier.line == finding.line
                && earlier.column == finding.column
                && earlier.message == finding.message
        });
        if !seen {
            found.push((file, finding));
        }
    }
    found
}

/// The findings in this build's own Swift files, by their real paths: not in a package
/// inside it, which is checked from its own `Package.swift`, nor in dependencies checked out
/// under `.build` or the build's directory. The compiler may print a path through a link
/// (`/tmp` for `/private/tmp`), so each is resolved first.
fn own_files(project: &Project, build_root: &Path, found: Vec<Located>) -> Vec<FileFindings> {
    let root = build_root
        .canonicalize()
        .unwrap_or_else(|_| build_root.to_path_buf());
    let owned: Vec<Located> = found
        .into_iter()
        .filter_map(|(file, finding)| {
            let path = build_root.join(&file);
            let real = path.canonicalize().unwrap_or(path);
            let belongs = real
                .parent()
                .is_some_and(|parent| project.build_root(parent) == root);
            belongs.then(|| (real.display().to_string(), finding))
        })
        .collect();
    swift_files(crate::report::group(project, build_root, owned))
}

/// What Clang says when its module cache was built at another path.
const MOVED_CACHE: &str = "was compiled with module cache path";

/// Runs the strict build: whether it succeeded, and its output.
fn run_build(
    scratch: &Path,
    build_root: &Path,
    settings: &TypeSettings,
) -> Result<(bool, String), String> {
    let output = Command::new("swift")
        .arg("build")
        .arg("--scratch-path")
        .arg(scratch)
        .args(OUTPUT_FLAGS)
        .args(&settings.flags)
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("swift build: {error}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.success(), text))
}

/// The diagnostics in every `.dia` file the build keeps, in the form the build prints them:
/// a file the build didn't compile again (it was cached) printed nothing, but its `.dia`
/// still holds what it found. One older than its source is stale, and left out, and so is one
/// about a file outside the project: a build directory copied with the project names the
/// original's files.
fn serialized(dia: &[PathBuf], build_root: &Path, settings: &TypeSettings) -> Vec<Located> {
    let root = build_root
        .canonicalize()
        .unwrap_or_else(|_| build_root.to_path_buf());
    let mut found = Vec::new();
    for path in dia {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let written = std::fs::metadata(path).and_then(|metadata| metadata.modified());
        for diagnostic in super::dia::read(&bytes) {
            let changed =
                std::fs::metadata(&diagnostic.file).and_then(|metadata| metadata.modified());
            let is_stale = match (&written, changed) {
                (Ok(written), Ok(changed)) => changed > *written,
                // A source that is gone has nothing to report.
                (_, Err(_)) => true,
                (Err(_), Ok(_)) => false,
            };
            let is_inside = Path::new(&diagnostic.file)
                .canonicalize()
                .is_ok_and(|file| file.starts_with(&root));
            if is_stale || !is_inside {
                continue;
            }
            let id = diagnostic
                .group
                .as_ref()
                .and_then(|group| settings.ids.get(group))
                .map_or(settings.default.as_str(), String::as_str);
            let id = crate::registry::interned(id).unwrap_or("R10");
            let message = match &diagnostic.group {
                Some(group) => format!("{} [#{group}]", diagnostic.message),
                None => diagnostic.message.clone(),
            };
            let finding = Finding::at(id, diagnostic.line, diagnostic.column, message);
            found.push((diagnostic.file, finding));
        }
    }
    found
}

/// The `.dia` files under the build directory: `<triple>/<configuration>/<Module>.build/`.
fn dia_files(scratch: &Path) -> Vec<PathBuf> {
    let children = |directory: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(directory).map_or_else(
            |_| Vec::new(),
            |entries| entries.flatten().map(|entry| entry.path()).collect(),
        )
    };
    let mut files = Vec::new();
    for triple in children(scratch) {
        for module in children(&triple.join("debug")) {
            let is_module = module
                .extension()
                .is_some_and(|extension| extension == "build");
            if !is_module {
                continue;
            }
            files.extend(
                children(&module)
                    .into_iter()
                    .filter(|file| file.extension().is_some_and(|extension| extension == "dia")),
            );
        }
    }
    files
}

/// Reads the compiler's `path:line:column: error: message [#Group]` lines, once each: the
/// same diagnostic is printed by every file that includes the declaration.
pub fn parse_build(output: &str, settings: &TypeSettings) -> Vec<Located> {
    let mut found: Vec<Located> = Vec::new();
    for line in strip_color(output).lines() {
        let Some((file, line_number, column, rest)) = place(line) else {
            continue;
        };
        let Some(message) = ["error: ", "warning: "]
            .iter()
            .find_map(|severity| rest.strip_prefix(severity))
        else {
            continue;
        };
        let group = message
            .strip_suffix(']')
            .and_then(|text| text.rsplit_once(" [#"))
            .map(|(_, group)| group);
        let id = group
            .and_then(|group| settings.ids.get(group))
            .map_or(settings.default.as_str(), String::as_str);
        let id = crate::registry::interned(id).unwrap_or("R10");
        let finding = Finding::at(id, line_number, column, message.to_owned());
        let seen = found.iter().any(|(path, earlier)| {
            *path == file
                && earlier.line == line_number
                && earlier.column == column
                && earlier.message == finding.message
        });
        if !seen {
            found.push((file, finding));
        }
    }
    found
}

/// `swift format lint`'s configuration: the project's `.swift-format` for the style, or the
/// registry's when it has none, with the registry's rules turned on and off.
pub fn format_config(registry: &Registry, build_root: &Path) -> Result<serde_json::Value, String> {
    let lints = lint_settings(registry)?;
    let own = build_root.join(".swift-format");
    let mut config = if own.is_file() {
        let text =
            std::fs::read_to_string(&own).map_err(|error| format!("{}: {error}", own.display()))?;
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", own.display()))?
    } else {
        serde_json::to_value(&lints.config).map_err(|error| error.to_string())?
    };
    let object = config
        .as_object_mut()
        .ok_or_else(|| format!("{}: not a JSON object", own.display()))?;
    let rules = object
        .entry("rules")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let rules = rules
        .as_object_mut()
        .ok_or_else(|| format!("{}: `rules` is not an object", own.display()))?;
    for name in lints.warn.iter().chain(&lints.deny) {
        rules.insert(name.clone(), true.into());
    }
    for name in &lints.allow {
        rules.insert(name.clone(), false.into());
    }
    Ok(config)
}

/// Runs `swift format lint` on the package's Swift files, and returns its findings.
pub fn format_lint(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    files: &[String],
) -> Result<Vec<FileFindings>, String> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let lints = lint_settings(registry)?;
    let config = format_config(registry, build_root)?;
    let path = project.root.join(FORMAT_CONFIG);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let written = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    std::fs::write(&path, written).map_err(|error| format!("{}: {error}", path.display()))?;
    let output = Command::new("swift")
        .args(["format", "lint", "--configuration"])
        .arg(&path)
        .args(files)
        .current_dir(build_root)
        .output()
        .map_err(|error| format!("swift format: {error}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let found = parse_format(&text, lints);
    if found.is_empty() && !output.status.success() {
        return Err(format!("swift format failed:\n{}", text.trim_end()));
    }
    Ok(crate::report::group(project, build_root, found))
}

/// Reads `swift format lint`'s `path:line:column: warning: [Rule] message` lines.
pub fn parse_format(output: &str, lints: &LintSettings) -> Vec<Located> {
    strip_color(output)
        .lines()
        .filter_map(|line| {
            let (file, line_number, column, rest) = place(line)?;
            let message = rest
                .strip_prefix("warning: ")
                .or_else(|| rest.strip_prefix("error: "))?;
            let (rule, text) = message.strip_prefix('[')?.split_once("] ")?;
            let id = lints.ids.get(rule).map_or("R10", String::as_str);
            let id = crate::registry::interned(id).unwrap_or("R10");
            let finding = Finding::at(id, line_number, column, format!("{text} ({rule})"));
            Some((file, finding))
        })
        .collect()
}

/// The test runs: the debug build, and the release build that ships. An error says why
/// there are none: a package with no test target, as `swift test` then fails with nothing
/// to run, or an Xcode project with none or nowhere to run them.
pub fn test_commands(build_root: &Path) -> Result<[Vec<String>; 2], String> {
    let Ok(manifest) = std::fs::read_to_string(build_root.join("Package.swift")) else {
        return super::xcode::Xcode::find(build_root)?.test_commands();
    };
    if !manifest.contains(".testTarget(") {
        return Err("Package.swift has no test target".to_owned());
    }
    let owned = |parts: &[&str]| parts.iter().map(|&part| part.to_owned()).collect();
    Ok([
        owned(&["swift", "test"]),
        owned(&["swift", "test", "-c", "release"]),
    ])
}

/// The fuzz run for a package whose sources are `sources`: its tests named `fuzz…` (Swift
/// Testing) or `testFuzz…` (`XCTest`), through `swift test --filter`. `fuzz::run` passes
/// `FUZZ_RUNS`. None when there are no such tests, or no test target to hold them.
pub fn fuzz_commands(build_root: &Path, sources: &[String]) -> Vec<crate::languages::FuzzCommand> {
    let has_fuzz_test = sources
        .iter()
        .any(|text| text.contains("func fuzz") || text.contains("func testFuzz"));
    // `xcodebuild` runs tests by exact name only, so fuzzing needs a package.
    let is_package = build_root.join("Package.swift").is_file();
    if !has_fuzz_test || !is_package || test_commands(build_root).is_err() {
        return Vec::new();
    }
    // A test's full name is `Module.Suite/name()` or `Module.name()`.
    let argv = ["swift", "test", "--filter", FUZZ_FILTER];
    vec![crate::languages::FuzzCommand {
        name: String::new(),
        argv: argv.iter().map(|&part| part.to_owned()).collect(),
    }]
}

const FUZZ_FILTER: &str = "[./](fuzz|testFuzz)";

/// Keeps the findings in the project's own Swift files: not in dependencies checked out
/// under `.build` or the strict build's directory.
fn swift_files(files: Vec<FileFindings>) -> Vec<FileFindings> {
    files
        .into_iter()
        .filter(|file| crate::languages::detect(&file.path) == Some(Language::Swift))
        .collect()
}

/// `path:line:column: rest` as its parts.
fn place(line: &str) -> Option<(String, usize, usize, &str)> {
    let (head, rest) = line.split_once(": ")?;
    let mut parts = head.rsplitn(3, ':');
    let column = parts.next()?.parse::<usize>().ok()?.max(1);
    let line_number = parts.next()?.parse::<usize>().ok()?.max(1);
    let file = parts.next()?;
    std::path::Path::new(file)
        .extension()
        .is_some_and(|extension| extension == "swift")
        .then(|| (file.to_owned(), line_number, column, rest))
}

/// Text without the terminal's color codes, which the build prints even into a pipe.
fn strip_color(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut in_code = false;
    for character in text.chars() {
        if in_code {
            in_code = !character.is_ascii_alphabetic();
        } else if character == '\u{1b}' {
            in_code = true;
        } else {
            plain.push(character);
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_diagnostics_map_by_group() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let settings = type_settings(&registry).expect("settings");
        let output = "\u{1b}[1m/p/Sources/A/S.swift:36:21: \u{1b}[0merror: static property 'h' is \
			not concurrency-safe [#MutableGlobalVariable]\n\
			/p/Sources/A/S.swift:46:13: warning: expression uses unsafe constructs but is not \
			marked with 'unsafe' [#StrictMemorySafety]\n\
			/p/Sources/A/S.swift:46:13: warning: expression uses unsafe constructs but is not \
			marked with 'unsafe' [#StrictMemorySafety]\n\
			/p/Sources/A/P.swift:68:16: error: reference to var 'k' is not concurrency-safe\n\
			warning: language mode was overridden by extra Swift flags\n\
			error: Build failed\n";
        let found = parse_build(output, settings);
        let ids: Vec<(&str, usize, &str)> = found
            .iter()
            .map(|(file, finding)| (file.as_str(), finding.line, finding.id))
            .collect();
        assert_eq!(
            ids,
            [
                ("/p/Sources/A/S.swift", 36, "R25"),
                ("/p/Sources/A/S.swift", 46, "R21"),
                ("/p/Sources/A/P.swift", 68, "R10"),
            ]
        );
    }

    #[test]
    fn format_findings_map_by_rule() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let lints = lint_settings(&registry).expect("settings");
        let output = "Sources/A/R.swift:17:58: warning: [AddLines] add 1 line break\n\
			Sources/A/R.swift:20:9: warning: [NeverForceUnwrap] do not force unwrap 'x'\n\
			Sources/A/R.swift:21:3: warning: [OnlyOneTrailingClosureArgument] revise this call\n";
        let ids: Vec<&str> = parse_format(output, lints)
            .iter()
            .map(|(_, finding)| finding.id)
            .collect();
        assert_eq!(ids, ["R11", "R7", "R10"]);
    }

    #[test]
    fn format_config_keeps_the_style_and_forces_the_rules() {
        let registry = crate::registry::load().expect("the shipped registry is valid");
        let dir = crate::testing::TempDir::new("swift-format-config");
        let config = format_config(&registry, dir.path()).expect("the registry's style");
        assert_eq!(config["indentation"]["tabs"], 1);
        assert_eq!(config["rules"]["NeverForceUnwrap"], true);
        dir.write(
            ".swift-format",
            "{\"version\": 1, \"indentation\": {\"spaces\": 2}, \
			 \"rules\": {\"NeverForceUnwrap\": false, \"UseEarlyExits\": true}}",
        );
        let own = format_config(&registry, dir.path()).expect("the project's style");
        assert_eq!(own["indentation"]["spaces"], 2);
        assert_eq!(own["rules"]["NeverForceUnwrap"], true);
        assert_eq!(own["rules"]["UseEarlyExits"], true);
    }

    #[test]
    fn tests_run_only_with_a_test_target() {
        let dir = crate::testing::TempDir::new("swift-tests");
        dir.write(
            "Package.swift",
            "let package = Package(name: \"A\", targets: [])",
        );
        assert!(test_commands(dir.path()).is_err());
        dir.write(
            "Package.swift",
            "let package = Package(name: \"A\", targets: [.testTarget(name: \"ATests\")])",
        );
        assert!(test_commands(dir.path()).is_ok());
    }
}
