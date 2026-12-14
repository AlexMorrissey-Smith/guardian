# Xcode projects: what works and what is parked

Swift phase 7 lets guardian check an app that has an Xcode project but no `Package.swift`. The core of it works and is tested. The gaps below are parked so work can move to `guardian report`. Each gap says what goes wrong, why, and a likely fix.

## What works

- **Build roots.** A folder with a `.xcodeproj` or `.xcworkspace` and no `Package.swift` is a build root. A package inside it, such as `EucaKit` in Euca, still builds alone from its own `Package.swift`.
- **Each build's files.** The format step, the call graph and mutation testing take only the build's own files. A nested package's files belong to that package.
- **Strict build.** `xcodebuild build` runs with the registry's strict compiler flags, passed in `OTHER_SWIFT_FLAGS`, along with `-continue-building-after-errors`.
    - It writes to guardian's own derived data in `.guardian/swift/xcode` and doesn't sign.
    - Diagnostics come from the printed output and from the `.dia` files.
    - Paths are resolved through links such as `/tmp`. Findings in other builds' files are dropped.
- **Platform.** guardian builds for the Mac when the project supports it, since that needs no simulator. Otherwise it builds for iOS.
- **Scheme.** The scheme named after the project, else the one named after its first target, else the first one listed.
- **Tests.** `xcodebuild test` runs in Debug, then in Release with `ENABLE_TESTABILITY=YES`.
    - Tests run only through a shared scheme (`xcshareddata/xcschemes`) whose test action lists them. When there is none, the step is skipped and says how to share one.
    - The step summary picks up Swift Testing's failure lines. Under `xcodebuild` these start with an SF Symbols glyph, not `✘`.
- **Mutation testing.** Mutants are tested with the Debug `xcodebuild test` command.
- **Measured runs:**
    - **Euca copy (app):** the warm check takes 5.2 s. It finds 7 R21 findings and 204 format findings, and the call graph stays inside the app.
    - **Review copy:** the check takes 7.5 s.
    - **Minimal macOS project with a test target:** the tests pass in both builds, and a planted bug fails them. Mutation testing found 2 real survivors.

## Gaps

### iOS tests are not verified

The iOS path builds for `generic/platform=iOS Simulator`, then tests on an iPhone simulator.

- **The first try failed.** The simulator `simctl` listed as available couldn't boot: "Unable to boot device because it cannot be located on disk". Its data folder had been deleted.
- **The fix isn't confirmed.** guardian now prefers a booted iPhone, then one whose `dataPath` exists. The run that would confirm this was stopped while the simulator booted.
- **Next:** run `check` on an iOS-only copy of the minimal project, and time a cold simulator boot against the idle timeout (`GUARDIAN_IDLE_MINUTES`).

### Apps for more than one platform are checked for the Mac only

Euca supports both iOS and macOS, so guardian builds it for the Mac. Code under `#if os(iOS)` is never compiled, so its diagnostics are missed.

**Possible fix:** a second build for the iOS Simulator when the project supports both platforms, with the findings merged.

### Strict flags reach local packages built as dependencies

`OTHER_SWIFT_FLAGS` on the command line applies to every target the scheme builds. That includes a local package such as `EucaKit`.

- **Effect on findings:** the package's findings are dropped, since its own check reports them.
- **Effect on the build:** with `-warnings-as-errors`, a warning in the package can fail its build. The app files that import it then don't compile, so their diagnostics go missing.

**Possible fix:** an `.xcconfig` passed with `-xcconfig`, scoped to the project's own targets. Or, when the package fails, build it first without the strict flags.

### Fuzzing is not run

`xcodebuild test` picks tests with `-only-testing:Target/Suite/test`, by exact name, with no patterns. The package route's `--filter "[./](fuzz|testFuzz)"` has no equivalent, so Xcode projects report `fuzz: none`.

**Possible fix:** find the `fuzz…` and `testFuzz…` functions in the test targets' sources, and pass each with `-only-testing`.

### Mutation testing builds each worker from cold

For packages, each worker's copy clones `.build` copy-on-write, so a mutant costs an incremental build. Xcode workers start with no derived data, so the first mutant in each worker is a full build. App targets are mostly UI files, which aren't mutated, so this matters less than it would for a package.

**Possible fix:** clone `.guardian/swift/xcode-test` into each worker's copy, as `.build` is.

### Automatic schemes have no test action

Xcode creates schemes for a project that has no shared ones, but `xcodebuild` won't run tests through them ("Scheme … is not currently configured for the test action"). guardian skips the tests and asks for a shared scheme.

**Possible fix:** write a temporary scheme under `.guardian/` that lists every test target in the project file.

### Settings in `.xcconfig` files are not read

The platform comes from `SDKROOT` and `SUPPORTED_PLATFORMS` in `project.pbxproj`. A project that sets them only in an `.xcconfig` falls back to the Mac.

**Possible fix:** ask `xcodebuild -showBuildSettings -json` instead. It is slower, about 1 s, so cache the answer by the project file's fingerprint.

### Choices guardian can't be told

There is no setting to override these choices:

- the scheme;
- the platform;
- the destination;
- which of several `.xcodeproj` files in one folder to use (the first by name).

**Possible fix:** an optional `[xcode]` table in a project file guardian already reads, or flags on `check`.

### Other platforms are refused

visionOS, watchOS and tvOS projects stop the build step with a message that only macOS and iOS are supported.

### Code signing is off

The build and the tests run with `CODE_SIGNING_ALLOWED=NO`. Tests that need entitlements, such as the keychain, app groups or iCloud, may fail when they would pass in Xcode.

### Workspaces are untested

A `.xcworkspace` (for example from CocoaPods) is preferred over the `.xcodeproj`, and its schemes are read from the workspace listing. No workspace project has been run through `check` yet.

### No `guardian init` template

`guardian init swift` makes a package. There is no Xcode-project template, and fish `init --swift` has no Xcode option.

## Corpus

Euca and Review are the only Xcode projects on disk, and neither has a test target. The test path was checked on a minimal project written by hand, with a framework, a unit-test target and a shared scheme. A real app with Xcode test targets would be the next corpus entry, and it may need a download.
