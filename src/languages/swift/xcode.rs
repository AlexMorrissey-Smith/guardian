//! Xcode projects with no `Package.swift`: the folder holding a `.xcodeproj` (or a
//! `.xcworkspace`) is a build root, built and tested through `xcodebuild` with the same
//! strict flags `swift build` gets. A package inside the folder builds alone, as it does
//! in Xcode's own workspace, so its files belong to it and not to the app.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the strict build keeps its derived data, under the strict build's directory.
const DERIVED: &str = "xcode";
/// Where the tests keep theirs, from the build root: apart from the strict build, whose
/// flags differ, and inside a mutation worker's copy, so workers don't share it.
const TEST_DERIVED: &str = ".guardian/swift/xcode-test";
/// Flags that shape the compiler's output for guardian to read, on top of the registry's.
const OUTPUT_FLAGS: [&str; 4] = [
    "-print-diagnostic-groups",
    "-diagnostic-style",
    "llvm",
    "-continue-building-after-errors",
];
/// What a project file says when it has a test target.
const TEST_PRODUCTS: [&str; 2] = [
    "com.apple.product-type.bundle.unit-test",
    "com.apple.product-type.bundle.ui-testing",
];

/// The `.xcworkspace` or `.xcodeproj` in `dir`, workspace first: a workspace holds the
/// project and the packages it builds with.
pub fn container(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "xcworkspace" || extension == "xcodeproj")
        })
        .collect();
    found.sort_by_key(|path| {
        let is_project = path
            .extension()
            .is_some_and(|extension| extension == "xcodeproj");
        (is_project, path.clone())
    });
    found.into_iter().next()
}

/// What runs the app's build: Apple's simulators need a device to test on, so iOS apps
/// build for any simulator and test on the first iPhone one available.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Platform {
    Mac,
    Ios,
}

/// An Xcode project, and the scheme guardian builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Xcode {
    /// `-project` or `-workspace`, and its file name in the build root.
    flag: &'static str,
    container: String,
    scheme: String,
    platform: Platform,
    /// The project file's text, read for test targets.
    pbxproj: String,
    /// The shared schemes that run tests; Xcode's automatic schemes run none.
    test_schemes: Vec<String>,
}

impl Xcode {
    /// The project in `build_root`, its scheme and platform. The scheme is the one named
    /// after the project, or failing that its first target's, or the first listed.
    pub fn find(build_root: &Path) -> Result<Xcode, String> {
        let container = container(build_root)
            .ok_or_else(|| format!("no .xcodeproj in {}", build_root.display()))?;
        let is_workspace = container
            .extension()
            .is_some_and(|extension| extension == "xcworkspace");
        let flag = if is_workspace {
            "-workspace"
        } else {
            "-project"
        };
        let name = container
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("the Xcode project's name isn't UTF-8")?
            .to_owned();
        let output = Command::new("xcodebuild")
            .args(["-list", "-json", flag, &name])
            .current_dir(build_root)
            .output()
            .map_err(|error| format!("xcodebuild: {error}"))?;
        let listed: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("xcodebuild -list: {error}"))?;
        let stem = name
            .rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem);
        let scheme =
            pick_scheme(&listed, stem).ok_or_else(|| format!("{name} has no scheme to build"))?;
        let pbxproj = project_text(&container);
        let platform = platform(&pbxproj)?;
        Ok(Xcode {
            flag,
            container: name,
            scheme,
            platform,
            pbxproj,
            test_schemes: test_schemes(&container),
        })
    }

    fn base(&self, scheme: &str) -> Vec<String> {
        [self.flag, &self.container, "-scheme", scheme]
            .iter()
            .map(|&part| part.to_owned())
            .collect()
    }

    /// `xcodebuild build` with the registry's strict compiler flags, into guardian's own
    /// derived data under `scratch`, unsigned.
    pub fn build_command(&self, scratch: &Path, swiftc_flags: &[String]) -> Vec<String> {
        let destination = match self.platform {
            Platform::Mac => "platform=macOS",
            Platform::Ios => "generic/platform=iOS Simulator",
        };
        let flags: Vec<&str> = swiftc_flags
            .iter()
            .map(String::as_str)
            .chain(OUTPUT_FLAGS)
            .collect();
        let mut argv = vec!["xcodebuild".to_owned(), "build".to_owned()];
        argv.extend(self.base(&self.scheme));
        argv.extend([
            "-destination".to_owned(),
            destination.to_owned(),
            "-derivedDataPath".to_owned(),
            scratch.join(DERIVED).display().to_string(),
            format!("OTHER_SWIFT_FLAGS=$(inherited) {}", flags.join(" ")),
            "CODE_SIGNING_ALLOWED=NO".to_owned(),
        ]);
        argv
    }

    /// The tests in debug and in release, when the project has a test target and there is
    /// somewhere to run them. Release builds turn testability off, so it is turned back on.
    pub fn test_commands(&self) -> Result<[Vec<String>; 2], String> {
        if !TEST_PRODUCTS
            .iter()
            .any(|product| self.pbxproj.contains(product))
        {
            return Err("the Xcode project has no test target".to_owned());
        }
        // The build's scheme if it runs tests, else the first shared one that does.
        let scheme = self
            .test_schemes
            .iter()
            .find(|scheme| **scheme == self.scheme)
            .or_else(|| self.test_schemes.first())
            .ok_or(
                "no shared scheme runs the tests: share one in Xcode (Product, Scheme, Manage \
                 Schemes, Shared) so the tests run outside Xcode",
            )?;
        let destination = match self.platform {
            Platform::Mac => "platform=macOS".to_owned(),
            Platform::Ios => format!("id={}", simulator()?),
        };
        let mut debug = vec!["xcodebuild".to_owned(), "test".to_owned()];
        debug.extend(self.base(scheme));
        debug.extend([
            "-destination".to_owned(),
            destination,
            "-derivedDataPath".to_owned(),
            TEST_DERIVED.to_owned(),
            "CODE_SIGNING_ALLOWED=NO".to_owned(),
        ]);
        let mut release = debug.clone();
        release.extend([
            "-configuration".to_owned(),
            "Release".to_owned(),
            "ENABLE_TESTABILITY=YES".to_owned(),
        ]);
        Ok([debug, release])
    }
}

/// The `.dia` files the strict build left, at any depth under its derived data.
pub fn dia_files(scratch: &Path) -> Vec<PathBuf> {
    const DEPTH_MAX: usize = 12;
    let mut files = Vec::new();
    let mut pending = vec![(scratch.join(DERIVED).join("Build"), 0)];
    while let Some((directory, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.is_dir() && depth < DEPTH_MAX {
                pending.push((path, depth + 1));
            } else if path.extension().is_some_and(|extension| extension == "dia") {
                files.push(path);
            }
        }
    }
    files
}

/// The registry's flags for `swift build` as the compiler's own: without `-Xswiftc`.
pub fn swiftc_flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .filter(|flag| *flag != "-Xswiftc")
        .cloned()
        .collect()
}

/// The text of the project file: `project.pbxproj` in the `.xcodeproj`, or for a workspace
/// in the `.xcodeproj` of the same name beside it.
fn project_text(container: &Path) -> String {
    let project = if container
        .extension()
        .is_some_and(|extension| extension == "xcodeproj")
    {
        container.to_path_buf()
    } else {
        container.with_extension("xcodeproj")
    };
    std::fs::read_to_string(project.join("project.pbxproj")).unwrap_or_default()
}

/// The shared schemes with tests to run: `xcshareddata/xcschemes/*.xcscheme` in the project,
/// or in a workspace and the project of the same name beside it, sorted by name.
fn test_schemes(container: &Path) -> Vec<String> {
    let mut found: Vec<String> = [
        container.to_path_buf(),
        container.with_extension("xcodeproj"),
    ]
    .iter()
    .filter_map(|holder| std::fs::read_dir(holder.join("xcshareddata/xcschemes")).ok())
    .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
    .filter(|path| {
        path.extension()
            .is_some_and(|extension| extension == "xcscheme")
    })
    .filter(|path| {
        std::fs::read_to_string(path).is_ok_and(|text| text.contains("<TestableReference"))
    })
    .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
    .collect();
    found.sort();
    found.dedup();
    found
}

/// The scheme named `stem`, else the one named after the first target, else the first.
fn pick_scheme(listed: &serde_json::Value, stem: &str) -> Option<String> {
    let section = listed.get("project").or_else(|| listed.get("workspace"))?;
    let names = |key: &str| -> Vec<String> {
        section
            .get(key)
            .and_then(serde_json::Value::as_array)
            .map_or_else(Vec::new, |values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
    };

    let schemes = names("schemes");
    let targets = names("targets");
    let preferred = std::iter::once(stem).chain(targets.iter().map(String::as_str));
    preferred
        .into_iter()
        .find_map(|name| schemes.iter().find(|scheme| *scheme == name))
        .or_else(|| schemes.first())
        .cloned()
}

/// The platform the app builds for: the Mac when it supports it, which needs no simulator,
/// else iOS. Other platforms aren't supported yet.
fn platform(pbxproj: &str) -> Result<Platform, String> {
    // Each `SDKROOT = …;` and `SUPPORTED_PLATFORMS = …;`, wherever it is on its line.
    let settings: Vec<&str> = ["SDKROOT = ", "SUPPORTED_PLATFORMS = "]
        .iter()
        .flat_map(|key| {
            pbxproj
                .match_indices(key)
                .map(move |(at, _)| at + key.len())
        })
        .filter_map(|start| pbxproj[start..].split(';').next())
        .collect();
    let says = |platform: &str| settings.iter().any(|line| line.contains(platform));
    if says("macosx") || settings.is_empty() {
        Ok(Platform::Mac)
    } else if says("iphoneos") {
        Ok(Platform::Ios)
    } else {
        Err(format!(
            "guardian builds Xcode projects for macOS and iOS only; this one sets {}",
            settings.first().copied().unwrap_or("another SDK")
        ))
    }
}

/// An iPhone simulator to test on: a booted one, else one whose data is on disk. `simctl`
/// lists as available some devices it can't boot, whose data was deleted.
fn simulator() -> Result<String, String> {
    let output = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available", "--json"])
        .output()
        .map_err(|error| format!("xcrun simctl: {error}"))?;
    let listed: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("xcrun simctl list: {error}"))?;
    let text = |device: &serde_json::Value, key: &str| -> String {
        device
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    // (not booted, identifier): a booted device sorts first.
    let mut usable: Vec<(bool, String)> = listed
        .get("devices")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flat_map(|runtimes| {
            runtimes
                .iter()
                .filter(|(runtime, _)| runtime.contains("iOS"))
                .flat_map(|(_, devices)| devices.as_array().into_iter().flatten())
        })
        .filter(|device| text(device, "name").starts_with("iPhone"))
        .filter(|device| Path::new(&text(device, "dataPath")).is_dir())
        .map(|device| (text(device, "state") != "Booted", text(device, "udid")))
        .filter(|(_, identifier)| !identifier.is_empty())
        .collect();
    usable.sort();
    usable
        .into_iter()
        .next()
        .map(|(_, identifier)| identifier)
        .ok_or_else(|| "no iPhone simulator is available to test on".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scheme_is_the_projects_or_its_targets() {
        let listed: serde_json::Value = serde_json::from_str(
            r#"{"project": {"name": "Euca", "schemes": ["EucaKit", "Euca"], "targets": ["Euca"]}}"#,
        )
        .expect("json");
        assert_eq!(pick_scheme(&listed, "Euca").as_deref(), Some("Euca"));
        assert_eq!(pick_scheme(&listed, "Other").as_deref(), Some("Euca"));
        let only: serde_json::Value =
            serde_json::from_str(r#"{"workspace": {"schemes": ["App"]}}"#).expect("json");
        assert_eq!(pick_scheme(&only, "W").as_deref(), Some("App"));
    }

    #[test]
    fn the_mac_is_preferred_and_other_sdks_are_refused() {
        let both =
            "\t\tSDKROOT = auto;\n\t\tSUPPORTED_PLATFORMS = \"iphoneos iphonesimulator macosx\";\n";
        assert_eq!(platform(both), Ok(Platform::Mac));
        assert_eq!(platform("SDKROOT = iphoneos;\n"), Ok(Platform::Ios));
        assert!(platform("SDKROOT = xros;\n").is_err());
        let inline =
            "A = { isa = XCBuildConfiguration; buildSettings = { SDKROOT = iphoneos; }; };";
        assert_eq!(platform(inline), Ok(Platform::Ios));
    }

    #[test]
    fn a_container_is_found_workspace_first() {
        let dir = crate::testing::TempDir::new("xcode-container");
        assert_eq!(container(dir.path()), None);
        dir.write("App.xcodeproj/project.pbxproj", "");
        let project = container(dir.path()).expect("the project");
        assert!(project.ends_with("App.xcodeproj"));
        dir.write("App.xcworkspace/contents.xcworkspacedata", "");
        let workspace = container(dir.path()).expect("the workspace");
        assert!(workspace.ends_with("App.xcworkspace"));
    }

    #[test]
    fn tests_need_a_test_target() {
        let xcode = Xcode {
            flag: "-project",
            container: "App.xcodeproj".to_owned(),
            scheme: "App".to_owned(),
            platform: Platform::Mac,
            pbxproj: "productType = \"com.apple.product-type.application\";".to_owned(),
            test_schemes: vec!["AppTests".to_owned()],
        };
        assert!(xcode.test_commands().is_err());
        let unshared = Xcode {
            pbxproj: "productType = \"com.apple.product-type.bundle.unit-test\";".to_owned(),
            test_schemes: Vec::new(),
            ..xcode
        };
        let reason = unshared.test_commands().expect_err("no shared scheme");
        assert!(reason.contains("share one"), "{reason}");
        let tested = Xcode {
            test_schemes: vec!["AppTests".to_owned()],
            ..unshared
        };
        let [debug, release] = tested.test_commands().expect("a test target");
        assert!(debug.contains(&"platform=macOS".to_owned()));
        assert!(debug.contains(&"AppTests".to_owned()), "{debug:?}");
        assert!(release.ends_with(&["ENABLE_TESTABILITY=YES".to_owned()]));
    }
}
