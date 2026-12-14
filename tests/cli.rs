//! End-to-end: the guardian binary run on scratch git repositories, as a developer, a git
//! hook and Claude Code's hooks would run it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A scratch repository, removed when the test ends.
struct Repo {
    path: PathBuf,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "guardian-cli-{}-{number}-{name}",
            std::process::id()
        ));
        if path.exists() {
            std::fs::remove_dir_all(&path).expect("a leftover scratch directory can be removed");
        }
        std::fs::create_dir_all(&path).expect("the temporary directory is writable");
        let repo = Repo {
            path: path.canonicalize().expect("the directory exists"),
        };
        repo.git(&["init", "-q"]);
        repo
    }

    /// A repository that opted in to the hooks with a generated AGENTS.md.
    fn opted_in(name: &str) -> Repo {
        let repo = Repo::new(name);
        repo.write(
            "AGENTS.md",
            "# AGENTS.md: Zig engineering rules (guardian)\n",
        );
        repo
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.path.join(relative);
        std::fs::create_dir_all(path.parent().expect("files have parents")).expect("writable");
        std::fs::write(path, contents).expect("writable");
    }

    fn git(&self, arguments: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.path)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(arguments)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {arguments:?}: {output:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "work"]);
    }

    fn guardian(&self, arguments: &[&str]) -> Output {
        self.guardian_with_input(arguments, "")
    }

    fn guardian_with_input(&self, arguments: &[&str], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_guardian"))
            .args(arguments)
            .current_dir(&self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("guardian runs");
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(input.as_bytes())
            .expect("stdin accepts input");
        child.wait_with_output().expect("guardian finishes")
    }

    fn hook(&self, event: &serde_json::Value) -> Output {
        self.guardian_with_input(&["hook"], &event.to_string())
    }

    fn file(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            eprintln!("{}: {error}", self.path.display());
        }
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn edit_event(path: &Path) -> serde_json::Value {
    serde_json::json!({
        "hook_event_name": "PostToolUse",
        "tool_name": "Edit",
        "tool_input": { "file_path": path },
        "cwd": "/",
    })
}

/// `lint` fails on a rule finding, shows where and how to fix it, and passes once the
/// baseline records it.
#[test]
fn lint_reports_findings_and_honours_the_baseline() {
    let repo = Repo::new("lint");
    repo.write("src/a.zig", "const a = 1;\n// TODO: finish\n");
    let failed = repo.guardian(&["lint"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(
        stdout(&failed).contains("src/a.zig:2:4: R20 TODO comment"),
        "{}",
        stdout(&failed)
    );
    assert!(stdout(&failed).contains("R20 No new dependencies, no new TODOs: Finish the work"));

    assert!(repo.guardian(&["baseline"]).status.success());
    let passed = repo.guardian(&["lint"]);
    assert!(passed.status.success(), "{}", stdout(&passed));

    // The baseline doesn't cover a new violation in the same file.
    repo.write("src/a.zig", "// TODO: one\n// TODO: two\n");
    assert_eq!(repo.guardian(&["lint"]).status.code(), Some(1));
}

/// `lint --changed` holds changed lines to every rule and leaves old lines alone.
/// `report` informs and never fails: it lints the whole project, groups what it finds, and
/// writes the plan, with or without a check to read.
#[test]
fn report_ranks_findings_and_never_fails() {
    let repo = Repo::new("report");
    repo.write(
        "src/a.zig",
        "// TODO: finish\nvar counter: u32 = 0;\n// TODO: and this\n",
    );
    repo.write("src/b.zig", "// TODO: here too\n");
    let output = repo.guardian(&["report"]);
    assert!(output.status.success(), "{}", stdout(&output));
    let summary = stdout(&output);
    assert!(summary.contains("check: none yet"), "{summary}");
    assert!(
        summary.contains("lint: 4 finding(s), no baseline"),
        "{summary}"
    );
    let plan = std::fs::read_to_string(repo.file(".guardian/report.md")).expect("written");
    let first_r6 = plan
        .find("### 1. R6 ")
        .expect("structure comes before style");
    let todos = plan
        .find("R20 No new dependencies, no new TODOs: TODO comment")
        .expect("grouped");
    assert!(first_r6 < todos, "{plan}");
    assert!(
        plan.contains("style · mechanical · 3 in 2 file(s), from `lint`."),
        "{plan}"
    );
    // With a baseline, the report says how much of it is fixed; a stale exception is named.
    assert!(repo.guardian(&["baseline"]).status.success());
    repo.write(
        "src/b.zig",
        "const a: u32 = 0;\n// R6 exception: nothing here\nconst fixed: u32 = 1;\n",
    );
    let reported = repo.guardian(&["report"]);
    let summary_after = stdout(&reported);
    let fixed = "the baseline records 4, 1 of them fixed: lower it with `guardian baseline`";
    assert!(summary_after.contains(fixed), "{summary_after}");
    assert!(
        summary_after.contains("exceptions: 1, 1 with a weak reason, 1 stale"),
        "{summary_after}"
    );
    let plan_after = std::fs::read_to_string(repo.file(".guardian/report.md")).expect("written");
    assert!(
        plan_after.contains("- `src/b.zig:2` R6 (weak and stale): nothing here"),
        "{plan_after}"
    );

    // The second report compares with the first; --json carries the same.
    assert!(
        summary_after.contains("since the last report ("),
        "{summary_after}"
    );
    assert!(plan_after.contains("### Better"), "{plan_after}");
    let json = repo.guardian(&["report", "--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&stdout(&json)).expect("json");
    assert_eq!(parsed["lint"]["found"], 3, "{parsed}");
    assert!(parsed["since"]["changes"].is_array(), "{parsed}");
}

#[test]
fn lint_changed_checks_only_changed_lines() {
    let repo = Repo::new("changed");
    repo.write("src/a.zig", "// TODO: old\n");
    repo.commit();
    assert!(repo.guardian(&["lint", "--changed"]).status.success());
    repo.write("src/a.zig", "// TODO: old\n// FIXME: new\n");
    let output = repo.guardian(&["lint", "--changed"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).contains("src/a.zig:2:4: R20 FIXME"));
    assert!(!stdout(&output).contains(":1:"));
}

/// The edit hook blocks on a rule finding in an opted-in project, and stays silent in a
/// project that didn't opt in, or on a clean file.
#[test]
fn edit_hook_blocks_only_in_opted_in_projects() {
    let repo = Repo::opted_in("edit-hook");
    repo.write("src/a.zig", "// XXX: hack\n");
    let blocked = repo.hook(&edit_event(&repo.file("src/a.zig")));
    assert_eq!(blocked.status.code(), Some(2));
    assert!(stderr(&blocked).contains("src/a.zig:1:4: R20 XXX comment"));

    repo.write("src/a.zig", "const a = 1;\n");
    let clean = repo.hook(&edit_event(&repo.file("src/a.zig")));
    assert!(clean.status.success());
    assert_eq!(stdout(&clean), "");

    let other = Repo::new("not-opted-in");
    other.write("src/a.zig", "// XXX: hack\n");
    let ignored = other.hook(&edit_event(&other.file("src/a.zig")));
    assert!(ignored.status.success());
    assert_eq!(stderr(&ignored), "");
}

/// The Bash hook reports a broken rule once, not after every later command.
#[test]
fn bash_hook_reports_each_change_once() {
    let repo = Repo::opted_in("bash-hook");
    repo.commit();
    repo.write("src/a.zig", "// TODO: from a script\n");
    let event = serde_json::json!({
        "hook_event_name": "PostToolUse", "tool_name": "Bash", "cwd": repo.path,
    });
    assert_eq!(repo.hook(&event).status.code(), Some(2));
    assert!(
        repo.hook(&event).status.success(),
        "the same report isn't repeated"
    );
}

/// The Stop hook blocks while source changed since the last passing check, lets a second
/// stop through, and is satisfied by a passing `guardian check`.
#[test]
fn stop_hook_wants_a_passing_check() {
    let repo = Repo::opted_in("stop-hook");
    repo.commit();
    let stop = serde_json::json!({ "hook_event_name": "Stop", "cwd": repo.path });
    assert_eq!(stdout(&repo.hook(&stop)), "", "nothing changed yet");

    repo.write("src/a.zig", "const a = 1;\n");
    let blocked = stdout(&repo.hook(&stop));
    assert!(blocked.contains("\"decision\":\"block\""), "{blocked}");
    assert!(blocked.contains("src/a.zig"));
    let again = serde_json::json!({ "hook_event_name": "Stop", "cwd": repo.path, "stop_hook_active": true });
    assert_eq!(stdout(&repo.hook(&again)), "");

    let check = repo.guardian(&["check"]);
    assert!(check.status.success(), "{}", stderr(&check));
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert!(report.contains("result: pass"));
    assert_eq!(
        stdout(&repo.hook(&stop)),
        "",
        "a passing check satisfies the hook"
    );

    repo.write("src/a.zig", "const a = 2;\n");
    assert!(
        stdout(&repo.hook(&stop)).contains("block"),
        "a later edit needs a new check"
    );
}

/// `check` fails on a rule broken in changed code, and says so in its report.
#[test]
fn check_fails_on_changed_lines_that_break_rules() {
    let repo = Repo::new("check");
    repo.commit();
    repo.write("src/a.zig", "// TODO: unfinished\n");
    let check = repo.guardian(&["check"]);
    assert_eq!(check.status.code(), Some(1));
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert!(report.contains("result: fail"));
    assert!(report.contains("lint-changed: fail (1 rule violation(s))"));
}

/// `check` builds the call graph of a real Zig project and fails on recursion that crosses
/// files, which no per-file check can see. Needs `zig` on the PATH.
#[test]
fn check_finds_recursion_across_files() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = Repo::new("callgraph");
    repo.write(
        "build.zig",
        "const std = @import(\"std\");\n\
         pub fn build(b: *std.Build) void {\n\
         \x20   const tests = b.addTest(.{ .root_module = b.createModule(.{\n\
         \x20       .root_source_file = b.path(\"src/root.zig\"),\n\
         \x20       .target = b.standardTargetOptions(.{}),\n\
         \x20       .optimize = b.standardOptimizeOption(.{}),\n\
         \x20   }) });\n\
         \x20   b.step(\"test\", \"Run the tests\").dependOn(&b.addRunArtifact(tests).step);\n\
         }\n",
    );
    repo.write(
        "src/root.zig",
        "const std = @import(\"std\");\nconst other = @import(\"other.zig\");\n\n\
         pub fn even(n: u32) bool {\n    if (n == 0) return true;\n    return other.odd(n - 1);\n}\n\n\
         test \"even\" {\n    try std.testing.expect(even(4));\n}\n",
    );
    repo.write(
        "src/other.zig",
        "const root = @import(\"root.zig\");\n\n\
         pub fn odd(n: u32) bool {\n    if (n == 0) return false;\n    return root.even(n - 1);\n}\n",
    );
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(report.contains("test-debug: pass"), "{report}");
    assert!(
        report.contains("callgraph: fail (2 rule violation(s))"),
        "{report}"
    );
    assert!(
        report.contains("src/other.zig:3:1: R1 other.odd is recursive (a cycle of 2 function(s): other.odd, root.even)"),
        "{report}"
    );
    assert!(report.contains("stack depth is unbounded"), "{report}");
}

/// `callgraph` follows TypeScript imports across files, through a re-export and a `.js`
/// specifier, and needs no tools to do it.
#[test]
fn callgraph_finds_typescript_recursion_across_files() {
    let repo = Repo::new("typescript-callgraph");
    repo.write(
        "package.json",
        "{\"name\": \"demo\", \"type\": \"module\"}\n",
    );
    repo.write("src/index.ts", "export { odd } from \"./odd.js\";\n");
    repo.write(
        "src/even.ts",
        "import { odd } from \"./index.js\";\n\n\
         export function even(n: number): boolean {\n  return n === 0 ? true : odd(n - 1);\n}\n",
    );
    repo.write(
        "src/odd.ts",
        "import * as parity from \"./even.js\";\n\n\
         export function odd(n: number): boolean {\n  return n === 0 ? false : parity.even(n - 1);\n}\n",
    );
    repo.commit();
    let output = repo.guardian(&["callgraph"]);
    let text = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{text}{}", stderr(&output));
    assert!(
        text.contains("src/odd.ts:3:1: R1 src/odd.odd is recursive (a cycle of 2 function(s): src/odd.odd, src/even.even)"),
        "{text}"
    );
    assert!(text.contains("src/even.ts:3:1: R1"), "{text}");
}

/// `mutate` reports a change no test notices: the tests check far from the boundary, so
/// `x > 10` becoming `x >= 10` survives. Needs `zig` on the PATH.
#[test]
fn mutate_reports_untested_boundaries() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = Repo::new("mutate");
    repo.write(
        "src/root.zig",
        "const std = @import(\"std\");\n\n\
         pub fn clamp(x: u32) u32 {\n    if (x > 10) return 10;\n    return x;\n}\n\n\
         test \"clamp\" {\n    try std.testing.expect(clamp(20) == 10);\n    try std.testing.expect(clamp(3) == 3);\n}\n",
    );
    let output = repo.guardian(&["mutate", "--workers", "2", "src/root.zig"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = stdout(&output);
    assert!(
        report.contains("mutate src/root.zig: 0 of 1 caught"),
        "{report}"
    );
    assert!(
        report.contains("src/root.zig:4:11: S15 (R5, R10) `>` -> `>=` survived"),
        "{report}"
    );
    assert!(
        !repo.file(".guardian/mutate").exists(),
        "the copies are cleaned up"
    );
}

/// `check` on a Cargo project runs its tests in `dev` and `release-safe`, holds changed lines
/// to the shared rules, and skips, with reasons, the steps guardian can't run for Rust yet.
#[test]
fn check_runs_a_rust_project() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("cargo isn't installed; skipping");
        return;
    }
    let repo = Repo::new("rust");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [profile.release-safe]\ninherits = \"release\"\noverflow-checks = true\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn double(x: u32) -> u32 {\n    x * 2\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn doubles() {\n        assert_eq!(super::double(2), 4);\n    }\n}\n",
    );
    repo.write(".gitignore", "target/\n");
    repo.commit();
    repo.write(
        "src/lib.rs",
        "// TODO: halve too\npub fn double(x: u32) -> u32 {\n    x + x\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn fuzz_double() {\n        \
         let runs: u32 = std::env::var(\"FUZZ_RUNS\").map_or(10, |runs| runs.parse().expect(\"a count\"));\n        \
         for x in 1..=runs {\n            assert!(super::double(x) > x);\n        }\n    }\n}\n",
    );
    // Formatted by the machine's own rustfmt settings, which `cargo fmt --check` then uses.
    let formatted = Command::new("cargo")
        .arg("fmt")
        .current_dir(&repo.path)
        .status();
    assert!(
        formatted.is_ok_and(|status| status.success()),
        "cargo fmt runs"
    );
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(report.contains("test-dev: pass"), "{report}");
    assert!(report.contains("test-release-safe: pass"), "{report}");
    assert!(report.contains("fmt: pass"), "{report}");
    assert!(
        report.contains("clippy: pass (0 rule violation(s))"),
        "{report}"
    );
    assert!(
        report.contains("src/lib.rs:1:4: R20 TODO comment"),
        "{report}"
    );
    assert!(
        report.contains("callgraph: pass (0 rule violation(s))"),
        "{report}"
    );
    assert!(
        report.contains("mutate src/lib.rs: 1 of 1 caught"),
        "{report}"
    );
    assert!(report.contains("fuzz tests 100000 runs: pass"), "{report}");
}

/// `callgraph` and `mutate` build in guardian's own directories, never in the project's,
/// even when the project keeps its build in a target directory of its own inside the
/// repository: afterwards its `cargo test` has nothing to compile.
#[test]
fn rust_steps_leave_the_project_build_alone() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("cargo isn't installed; skipping");
        return;
    }
    let repo = Repo::new("rust-build");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write(".cargo/config.toml", "[build]\ntarget-dir = \"out\"\n");
    repo.write(
        "src/lib.rs",
        "pub fn double(x: u32) -> u32 {\n    x * 2\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn doubles() {\n        \
         assert_eq!(super::double(2), 4);\n    }\n}\n",
    );
    repo.write(".gitignore", "out/\n");
    repo.commit();
    let cargo_test = || {
        Command::new("cargo")
            .arg("test")
            .current_dir(&repo.path)
            .output()
            .expect("cargo runs")
    };
    let warm = cargo_test();
    assert!(warm.status.success(), "{}", stderr(&warm));
    let callgraph = repo.guardian(&["callgraph"]);
    assert!(callgraph.status.success(), "{}", stderr(&callgraph));
    assert!(repo.file(".guardian/ir/target").is_dir());
    // With its IR gone, Cargo sees the package as built and writes none: guardian cleans
    // the package to build it again, which must not reach the project's build.
    std::fs::remove_file(repo.file(".guardian/ir/demo.ll")).expect("callgraph wrote the IR");
    let again = repo.guardian(&["callgraph"]);
    assert!(again.status.success(), "{}", stderr(&again));
    let mutate = repo.guardian(&["mutate", "--workers", "1", "src/lib.rs"]);
    assert!(mutate.status.success(), "{}", stderr(&mutate));
    let after = cargo_test();
    assert!(after.status.success(), "{}", stderr(&after));
    assert!(
        !stderr(&after).contains("Compiling demo"),
        "the project's build was changed:\n{}",
        stderr(&after)
    );
}

/// In a workspace where one package's tests already fail, `check` still runs every package's
/// tests and names the failing one, and mutation testing still runs on the other package:
/// each mutant runs only its own package's tests.
#[test]
fn check_keeps_going_past_a_failing_package() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("cargo isn't installed; skipping");
        return;
    }
    let repo = Repo::new("rust-workspace");
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"good\", \"bad\"]\nresolver = \"3\"\n",
    );
    for name in ["good", "bad"] {
        repo.write(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        );
        repo.write(&format!("{name}/src/lib.rs"), "");
    }
    repo.write(".gitignore", "target/\n");
    repo.commit();
    repo.write(
        "good/src/lib.rs",
        "pub fn big(x: u32) -> bool {\n    x > 10\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn edges() {\n        \
         assert!(super::big(11));\n        assert!(!super::big(10));\n    }\n}\n",
    );
    repo.write(
        "bad/src/lib.rs",
        "pub fn small(x: u32) -> bool {\n    x < 10\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn wrong() {\n        \
         assert!(super::small(10));\n    }\n}\n",
    );
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(report.contains("test-dev: fail"), "{report}");
    assert!(report.contains("failed tests (1):"), "{report}");
    assert!(report.contains("test tests::wrong ... FAILED"), "{report}");
    assert!(report.contains("full output: "), "{report}");
    assert!(repo.file(".guardian/steps/test-dev.log").is_file());
    assert!(
        report.contains("mutate good/src/lib.rs: 3 of 3 caught"),
        "{report}"
    );
    assert!(
        report.contains(
            "mutate bad/src/lib.rs: skipped: the tests fail before any change (`cargo test -p bad`)"
        ),
        "{report}"
    );
}

/// Clippy's findings fail `check` with the rule each lint maps to: `unwrap` is R7.
#[test]
fn check_fails_on_clippy_rule_findings() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("cargo isn't installed; skipping");
        return;
    }
    let repo = Repo::new("clippy");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn parse(text: &str) -> u32 {\n    text.parse().unwrap()\n}\n",
    );
    repo.write(".gitignore", "target/\n");
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(
        report.contains("clippy: fail (1 rule violation(s))"),
        "{report}"
    );
    assert!(
        report.contains("src/lib.rs:2:5: R7 used `unwrap()`"),
        "{report}"
    );
}

/// The call graph finds recursion that crosses modules in a Rust crate, which no per-file
/// check can see, and names the functions readably.
#[test]
fn check_finds_rust_recursion_across_modules() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("cargo isn't installed; skipping");
        return;
    }
    let repo = Repo::new("rust-callgraph");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write(
        "src/lib.rs",
        "mod other;\n\npub fn even(n: u32) -> bool {\n    if n == 0 {\n        return true;\n    }\n    other::odd(n - 1)\n}\n",
    );
    repo.write(
        "src/other.rs",
        "pub fn odd(n: u32) -> bool {\n    if n == 0 {\n        return false;\n    }\n    crate::even(n - 1)\n}\n",
    );
    repo.write(".gitignore", "target/\n");
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(
        report.contains("callgraph: fail (2 rule violation(s))"),
        "{report}"
    );
    assert!(
        report.contains(
            "src/other.rs:1:1: R1 demo::other::odd is recursive (a cycle of 2 function(s)"
        ),
        "{report}"
    );
}

/// A project from `guardian init rust` passes its own check: the template is formatted, lint
/// clean, Clippy clean with the lints it writes into Cargo.toml, and tests in both profiles.
/// A new Python project passes its own `guardian check`: tests, `ruff format`, Ruff, mypy,
/// lint, call graph. Needs uv, which makes `.venv` with the dev tools.
#[test]
fn init_python_passes_its_own_check() {
    if Command::new("uv").arg("--version").output().is_err() {
        eprintln!("uv isn't installed; skipping");
        return;
    }
    let repo = Repo::new("init-python");
    let init = repo.guardian(&["init", "python", ".", "--no-check", "--no-git"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    // The package is named after the directory, as `guardian init` names it.
    let directory = repo.path.file_name().and_then(|name| name.to_str());
    let package = directory.expect("a named directory").replace('-', "_");
    for file in [
        "pyproject.toml".to_owned(),
        format!("src/{package}/__init__.py"),
        format!("src/{package}/__main__.py"),
        format!("src/{package}/py.typed"),
        "tests/test_no_alloc.py".to_owned(),
        "AGENTS.md".to_owned(),
        "CLAUDE.md".to_owned(),
        ".gitignore".to_owned(),
        ".githooks/pre-commit".to_owned(),
        ".venv".to_owned(),
    ] {
        assert!(repo.file(&file).exists(), "{file}");
    }
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(0), "{report}");
    for step in ["test: pass", "format: pass", "ruff: pass", "mypy: pass"] {
        assert!(report.contains(step), "{report}");
    }
}

/// `init typescript` writes a project, with tab-indented files formatted as oxfmt keeps them,
/// that passes `check`: its tests, oxfmt, oxlint and tsc.
#[test]
fn init_typescript_passes_its_own_check() {
    if Command::new("npm").arg("--version").output().is_err() {
        eprintln!("npm isn't installed; skipping");
        return;
    }
    let repo = Repo::new("init-typescript");
    let init = repo.guardian(&["init", "typescript", ".", "--no-check", "--no-git"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    for file in [
        "package.json",
        "tsconfig.json",
        ".oxlintrc.json",
        ".oxfmtrc.json",
        "src/index.ts",
        "src/main.ts",
        "tests/no_alloc.test.ts",
        "AGENTS.md",
        "CLAUDE.md",
        ".gitignore",
        ".githooks/pre-commit",
        "node_modules/.bin/oxlint",
    ] {
        assert!(repo.file(file).exists(), "{file}");
    }
    let tsconfig = std::fs::read_to_string(repo.file("tsconfig.json")).expect("written");
    assert!(tsconfig.contains("\t\t\"strict\": true"), "{tsconfig}");
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(0), "{report}");
    for step in ["test: pass", "format: pass", "oxlint: pass", "tsc: pass"] {
        assert!(report.contains(step), "{report}");
    }
}

/// `init swift` writes a package (a core library, a `SwiftUI` app on it, a heap test) that
/// passes `check`: the strict build, `swift format lint`, and the tests in debug and release.
#[test]
fn init_swift_passes_its_own_check() {
    if Command::new("swift").arg("--version").output().is_err() {
        eprintln!("swift isn't installed; skipping");
        return;
    }
    let repo = Repo::new("init-swift");
    let init = repo.guardian(&["init", "swift", ".", "--no-check", "--no-git"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    for file in [
        "Package.swift",
        ".swift-format",
        "AGENTS.md",
        "CLAUDE.md",
        ".gitignore",
        ".githooks/pre-commit",
    ] {
        assert!(repo.file(file).exists(), "{file}");
    }
    let manifest = std::fs::read_to_string(repo.file("Package.swift")).expect("written");
    let name = manifest
        .split_once("name: \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(name, _)| name.to_owned())
        .expect("the package has a name");
    for file in [
        format!("Sources/{name}Kit/{name}Kit.swift"),
        format!("Sources/{name}/{name}App.swift"),
        format!("Tests/{name}KitTests/NoAllocTests.swift"),
    ] {
        assert!(repo.file(&file).exists(), "{file}");
    }
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(0), "{report}");
    for step in [
        "build: pass",
        "format: pass",
        "test-debug: pass",
        "test-release: pass",
    ] {
        assert!(report.contains(step), "{report}");
    }
}

#[test]
fn init_rust_passes_its_own_check() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("cargo isn't installed; skipping");
        return;
    }
    let repo = Repo::new("init-rust");
    let init = repo.guardian(&["init", "rust", ".", "--no-check", "--no-git"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    for file in [
        "Cargo.toml",
        "clippy.toml",
        "rustfmt.toml",
        "src/main.rs",
        "src/lib.rs",
        "tests/no_alloc.rs",
        "AGENTS.md",
        "CLAUDE.md",
        ".gitignore",
        ".githooks/pre-commit",
    ] {
        assert!(repo.file(file).exists(), "{file}");
    }
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = std::fs::read_to_string(repo.file(".guardian/check-report.txt"))
        .expect("check writes a report");
    assert_eq!(check.status.code(), Some(0), "{report}");
    assert!(report.contains("test-release-safe: pass"), "{report}");
    assert!(report.contains("clippy: pass"), "{report}");
}
