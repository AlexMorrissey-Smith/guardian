//! End-to-end: the guardian binary run on scratch git repositories, as a developer, a git
//! hook and Claude Code's hooks would run it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

// R6 exception: tests run in parallel threads, and each needs a directory of its own.
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A scratch repository, removed when the test ends.
struct Repo {
    path: PathBuf,
}

/// guardian, without the settings of who runs these tests for where things build.
fn guardian_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_guardian"));
    for name in ["CARGO_TARGET_DIR", "GUARDIAN_BUILD_DIR"] {
        command.env_remove(name);
    }
    command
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
        let mut child = guardian_command()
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

/// A Rust project is linted when it says it is Rust: its `.rs` files, at the line and column of
/// each finding, but not what Cargo built in `target`, and not `.rs` files in a Zig project,
/// even one with a `Cargo.toml`.
#[test]
fn rust_projects_are_linted_when_they_say_so() {
    let repo = Repo::new("rust-lint");
    repo.write("Cargo.toml", "[package]\nname = \"a\"\n");
    repo.write("src/lib.rs", "pub fn run() {\n    loop {}\n}\n");
    // A module may have the name of Cargo's folder; only the folder beside Cargo.toml is output.
    repo.write("src/target/mod.rs", "// TODO: finish\n");
    repo.write("target/debug/build/out.rs", "// TODO: generated\n");
    repo.write("build.zig", "");
    let zig_only = repo.guardian(&["lint"]);
    assert!(zig_only.status.success(), "{}", stdout(&zig_only));

    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    let failed = repo.guardian(&["lint"]);
    assert_eq!(failed.status.code(), Some(1));
    let text = stdout(&failed);
    assert!(text.contains("src/lib.rs:2:5: R2 "), "{text}");
    assert!(text.contains("src/target/mod.rs:1:4: R20 "), "{text}");
    assert!(!text.contains("out.rs"), "{text}");

    assert!(repo.guardian(&["baseline"]).status.success());
    let passed = repo.guardian(&["lint"]);
    assert!(passed.status.success(), "{}", stdout(&passed));
}

/// A Rust file that no target reaches is found, in the package it belongs to, unless it says why.
#[test]
fn lint_finds_unreached_rust_files() {
    let repo = Repo::new("rust-unreached");
    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    repo.write("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n");
    repo.write("a/Cargo.toml", "[package]\nname = \"a\"\n");
    repo.write("a/src/lib.rs", "mod used;\n");
    repo.write("a/src/used.rs", "");
    repo.write("a/src/lost.rs", "#[test]\nfn f() {\n    assert!(g());\n}\n");
    repo.write(
        "a/src/kept.rs",
        "//! R10 exception: an example for the docs.\n",
    );
    // In no package, so nothing can be said of it.
    repo.write("scripts/a.rs", "");
    let linted = repo.guardian(&["lint"]);
    let text = stdout(&linted);
    let expected = "a/src/lost.rs:1:1: R10 nothing the build compiles imports this file, so its \
                    tests never run";
    assert!(text.contains(expected), "{text}");
    assert_eq!(text.matches(": R10 ").count(), 1, "{text}");
}

/// A Rust file that can't be parsed, as while it is half-written, gets a note and the checks
/// that need no syntax tree. The note fails neither `lint` nor the edit hook; a rule does.
#[test]
fn unparsed_rust_files_get_a_note_not_a_block() {
    let repo = Repo::new("rust-unparsed");
    repo.write(
        "AGENTS.md",
        "# AGENTS.md: Rust engineering rules (guardian)\n",
    );
    repo.write("src/lib.rs", "pub fn run() {\n    let a = (1;\n");
    let linted = repo.guardian(&["lint"]);
    let text = format!("{}{}", stdout(&linted), stderr(&linted));
    assert!(linted.status.success(), "{text}");
    assert!(text.contains("src/lib.rs: can't be parsed"), "{text}");

    let noted = repo.hook(&edit_event(&repo.file("src/lib.rs")));
    let context = format!("{}{}", stdout(&noted), stderr(&noted));
    assert!(noted.status.success(), "{context}");
    assert!(context.contains("can't be parsed"), "{context}");

    repo.write("src/lib.rs", "// XXX: hack\npub fn run() {\n");
    let blocked = repo.hook(&edit_event(&repo.file("src/lib.rs")));
    assert_eq!(blocked.status.code(), Some(2), "{}", stderr(&blocked));
    assert!(stderr(&blocked).contains("src/lib.rs:1:4: R20 XXX comment"));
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
    repo.write("guardian.toml", "no_build = true\n");
    repo.commit();
    let stop = serde_json::json!({ "hook_event_name": "Stop", "cwd": repo.path });
    assert_eq!(stdout(&repo.hook(&stop)), "", "nothing changed yet");

    repo.write("src/a.zig", "const a = 1;\n");
    let blocked = stdout(&repo.hook(&stop));
    assert!(blocked.contains("\"decision\":\"block\""), "{blocked}");
    assert!(blocked.contains("src/a.zig"));
    let again = serde_json::json!({
        "hook_event_name": "Stop",
        "cwd": repo.path,
        "stop_hook_active": true
    });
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

/// The Stop hook passes over changes in the folders in `ignore`, and blocks with the error when
/// the setting can't be read.
#[test]
fn stop_hook_reads_ignored_folders() {
    let repo = Repo::new("stop-hook-ignore");
    repo.write("guardian.toml", "ignore = [\"examples\"]\n");
    repo.commit();
    let stop = serde_json::json!({ "hook_event_name": "Stop", "cwd": repo.path });
    repo.write("examples/a.zig", "const a = 1;\n");
    let passed = repo.hook(&stop);
    assert!(passed.status.success(), "{}", stderr(&passed));
    assert_eq!(stdout(&passed), "");

    repo.write("src/a.zig", "const a = 1;\n");
    repo.write("guardian.toml", "ignore = \"examples\"\n");
    let blocked = repo.hook(&stop);
    assert_eq!(blocked.status.code(), Some(2), "{}", stdout(&blocked));
    let error = "guardian: guardian.toml: `ignore` must be a list of folders";
    assert!(stderr(&blocked).contains(error), "{}", stderr(&blocked));
}

/// `scope` says what is checked and left out, `--files` names each file, and a language that
/// the build isn't in fails it, and `check` too, which would otherwise test nothing and pass.
#[test]
fn scope_shows_what_is_checked_and_what_looks_wrong() {
    let repo = Repo::new("scope");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nedition = \"2024\"\n",
    );
    repo.write("src/lib.rs", "pub mod a;\n");
    repo.write("src/a.rs", "pub const A: u8 = 1;\n");
    repo.write("samples/bad.rs", "pub const B: u8 = 1;\n");
    repo.write("guardian.toml", "ignore = [\"samples\"]\n");
    repo.commit();
    let right = repo.guardian(&["scope"]);
    let text = stdout(&right);
    assert!(right.status.success(), "{text}{}", stderr(&right));
    for expected in [
        "languages: rust (from the build file at the root)",
        "checked: 2 file(s)\n  src/ 2\n",
        "left out: 1 file(s), `ignore` names samples/",
        "the commit that opted in to guardian",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }
    assert!(!text.contains("looks wrong"), "{text}");
    assert!(stdout(&repo.guardian(&["scope", "--files"])).contains("  src/a.rs\n"));

    repo.write("guardian.toml", "languages = [\"zig\"]\n");
    let wrong = repo.guardian(&["scope"]);
    assert_eq!(wrong.status.code(), Some(1), "{}", stdout(&wrong));
    assert!(stdout(&wrong).contains("this is a rust build"));
    let first = repo.guardian(&["check"]);
    assert_eq!(first.status.code(), Some(1), "{}", stderr(&first));
    assert!(stderr(&first).contains("the first check here"));
    let report = check_report(&repo);
    assert!(
        report.contains("scope: fail: this is a rust build"),
        "{report}"
    );
    assert!(!stderr(&repo.guardian(&["check"])).contains("the first check here"));
}

/// A project with nothing to build fails `check`, which ran no test, unless it says so.
#[test]
fn check_fails_with_nothing_to_build() {
    let repo = Repo::new("no-build");
    repo.write("src/a.zig", "const a = 1;\n");
    repo.commit();
    assert_eq!(repo.guardian(&["check"]).status.code(), Some(1));
    let failed = check_report(&repo);
    assert!(
        failed.contains("scope: fail: there is no build here"),
        "{failed}"
    );
    repo.write("guardian.toml", "no_build = true\n");
    let passed = repo.guardian(&["check"]);
    assert!(passed.status.success(), "{}", check_report(&repo));
}

/// Two packages, `far` on its own and `near` with a dependency on `base`, with a lock file.
fn workspace_repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("guardian.toml", "[check.rust]\nnextest = false\n");
    repo.write(".gitignore", "target/\n.guardian/\n");
    repo.write("rustfmt.toml", "hard_tabs = false\n");
    let members = "[workspace]\nmembers = [\"base\", \"far\", \"near\"]\nresolver = \"3\"\n";
    repo.write("Cargo.toml", members);
    for (package, needs) in [
        ("base", ""),
        ("far", ""),
        ("near", "\n[dependencies]\nbase = { path = \"../base\" }\n"),
    ] {
        let manifest = format!(
            "[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{needs}"
        );
        repo.write(&format!("{package}/Cargo.toml"), &manifest);
        write_sum(&repo, package, "a + b");
    }
    let mut lock = Command::new("cargo");
    lock.args(["generate-lockfile", "--offline"]);
    let locked = lock.current_dir(&repo.path).output().expect("cargo runs");
    assert!(locked.status.success(), "{}", stderr(&locked));
    repo.commit();
    repo
}

fn write_sum(repo: &Repo, package: &str, sum: &str) {
    let library = format!(
        "pub fn sum(a: u32, b: u32) -> u32 {{\n    {sum}\n}}\n\n\
         #[cfg(test)]\nmod tests {{\n    #[test]\n    fn sum_of_{package}() {{\n        \
         assert_eq!(super::sum(2, 3), 5);\n    }}\n}}\n"
    );
    repo.write(&format!("{package}/src/lib.rs"), &library);
}

/// `check` tests the packages whose files, or those of what they need, changed since they
/// passed. A change that is undone needs no test, and `--all` runs them all.
#[test]
fn check_tests_only_packages_that_changed() {
    if !has("cargo") {
        return;
    }
    let repo = workspace_repo("affected");
    let checked = |arguments: &[&str]| {
        let ran = repo.guardian(arguments);
        let report = check_report(&repo);
        assert!(ran.status.success(), "{report}\n{}", stderr(&ran));
        let log = std::fs::read_to_string(repo.file(".guardian/steps/rust-test-dev.log"));
        (report, log.expect("the step is logged"))
    };
    let kept = "rust-test-dev: pass (kept: nothing it runs changed since it passed)";
    let (first, first_log) = checked(&["check"]);
    assert!(!first.contains("packages; the others"), "{first}");
    assert!(
        ["base", "far", "near"]
            .iter()
            .all(|one| first_log.contains(&format!("sum_of_{one}")))
    );
    assert!(checked(&["check"]).0.contains(kept));

    write_sum(&repo, "base", "b + a");
    let (edited, edited_log) = checked(&["check"]);
    assert!(edited.contains("for 2 of 3 packages"), "{edited}");
    assert!(edited_log.contains("sum_of_near"), "{edited_log}");
    assert!(!edited_log.contains("sum_of_far"), "{edited_log}");
    write_sum(&repo, "base", "a + b");
    write_sum(&repo, "far", "a - b");
    let failed = repo.guardian(&["check"]);
    assert_eq!(failed.status.code(), Some(1), "{}", check_report(&repo));
    write_sum(&repo, "far", "a + b");
    // The pass kept for `base` is of its later text.
    assert!(checked(&["check"]).0.contains("for 2 of 3 packages"));
    let (all, all_log) = checked(&["check", "--all"]);
    assert!(!all.contains(kept), "{all}");
    assert!(all_log.contains("sum_of_far"), "{all_log}");
}

/// The same with nextest, which every project has where it is installed.
#[test]
fn check_uses_nextest_where_it_is_installed() {
    let mut version = Command::new("cargo");
    let version = version.args(["nextest", "--version"]).output();
    if !version.is_ok_and(|output| output.status.success()) {
        eprintln!("cargo-nextest isn't installed; skipping");
        return;
    }
    let repo = workspace_repo("affected-nextest");
    repo.write("guardian.toml", "");
    let log = || {
        let ran = repo.guardian(&["check"]);
        assert!(ran.status.success(), "{}", check_report(&repo));
        std::fs::read_to_string(repo.file(".guardian/steps/rust-test-dev.log"))
            .expect("the step is logged")
    };
    let first = log();
    assert!(first.contains("3 tests run: 3 passed"), "{first}");
    write_sum(&repo, "far", "b + a");
    let second = log();
    assert!(second.contains("1 test run: 1 passed"), "{second}");
    assert!(check_report(&repo).contains("for 1 of 3 packages"));
}

/// Two machines each run their share, and once merged, the whole run has nothing left to do.
#[test]
fn mutate_is_shared_out_and_merged() {
    if !has("cargo") {
        return;
    }
    let repo = workspace_repo("shards");
    let results = repo.file(".guardian/mutants.txt");
    let run = |arguments: &[&str]| {
        let ran = repo.guardian(arguments);
        assert!(ran.status.success(), "{}", stderr(&ran));
        stdout(&ran)
    };
    let one = run(&["mutate", ".", "--shard", "1/2"]);
    std::fs::rename(&results, repo.file(".guardian/one.txt")).expect("the results are there");
    let two = run(&["mutate", ".", "--shard", "2/2"]);
    for package in ["base", "far", "near"] {
        let line = format!("{package}/src/lib.rs: 1 of 1 caught");
        assert!(one.contains(&line) != two.contains(&line), "{one}\n{two}");
    }
    let merged = run(&["mutate", "--merge", ".guardian/one.txt"]);
    assert!(merged.contains("result(s) merged"), "{merged}");
    let whole = run(&["mutate", "."]);
    assert_eq!(whole.matches("1 of 1 caught").count(), 3, "{whole}");
    let log = std::fs::read_to_string(repo.file(".guardian/steps/mutate.log"));
    let log = log.expect("each result is logged");
    assert!(log.lines().all(|line| line.ends_with("(kept)")), "{log}");

    // An edit costs the results of its package and those that need it.
    write_sum(&repo, "near", "b + a");
    run(&["mutate", "."]);
    let after = std::fs::read_to_string(repo.file(".guardian/steps/mutate.log"));
    let after = after.expect("each result is logged");
    let kept = after.lines().filter(|line| line.ends_with("(kept)"));
    assert_eq!(kept.count(), 2, "{after}");
}

/// Committing what failed the first check doesn't take it out of the next one.
#[test]
fn a_failed_first_check_keeps_its_base() {
    let repo = Repo::new("failed-base");
    repo.write("guardian.toml", "no_build = true\n");
    repo.write("src/a.zig", "const a = 1;\n");
    repo.commit();
    repo.write("src/a.zig", "// TODO: unfinished\n");
    assert_eq!(repo.guardian(&["check"]).status.code(), Some(1));
    repo.commit();
    let again = repo.guardian(&["check"]);
    assert_eq!(again.status.code(), Some(1), "{}", check_report(&repo));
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
         pub fn even(n: u32) bool {\n    if (n == 0) return true;\n    return other.odd(n - \
         1);\n}\n\n\
         test \"even\" {\n    try std.testing.expect(even(4));\n}\n",
    );
    repo.write(
        "src/other.zig",
        "const root = @import(\"root.zig\");\n\n\
         pub fn odd(n: u32) bool {\n    if (n == 0) return false;\n    return root.even(n - \
         1);\n}\n",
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
        report.contains(
            "src/other.zig:3:1: R1 other.odd is recursive (a cycle of 2 function(s): \
         other.odd, root.even)"
        ),
        "{report}"
    );
    assert!(report.contains("stack depth is unbounded"), "{report}");
}

/// `callgraph` follows TypeScript imports across files, through a re-export and a `.js`
/// specifier, and needs no tools to do it.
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
         test \"clamp\" {\n    try std.testing.expect(clamp(20) == 10);\n    \
         try std.testing.expect(clamp(11) == 10);\n    try std.testing.expect(clamp(3) == 3);\n}\n",
    );
    let output = repo.guardian(&[
        "mutate",
        "--workers",
        "2",
        "--seed",
        "0x1234",
        "src/root.zig",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = stdout(&output);
    let progress = stderr(&output);
    // The seed given is the one the tests ran with, and the summary says so.
    assert!(report.contains("score 83%"), "{report}");
    assert!(report.contains("seeds 0x1234"), "{report}");
    // `>`, the condition as `true`, the statement, 10 -> 11, and the body as `return 0;` and
    // `return 1;`.
    assert!(progress.contains("6 mutant(s) in one build"), "{progress}");
    // Only the survivor is built again by itself, to be sure of it.
    assert!(progress.contains("1 mutant(s) one by one"), "{progress}");
    assert!(
        report.contains("mutate src/root.zig: 5 of 6 caught"),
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
    // Accepted with a reason, it isn't reported; an entry for a caught mutant is.
    repo.write(
        "accepted-mutants.txt",
        "# Ten is clamped to itself either way.\n\
         src/root.zig clamp: if (x > 10) return 10; => if (x >= 10) return 10;\n\
         src/root.zig clamp: if (x > 10) return 10; => (gone)\n",
    );
    let accepted = repo.guardian(&["mutate", "--workers", "2", "src/root.zig"]);
    let summary = stdout(&accepted);
    assert!(
        summary.contains("5 of 6 caught, score 100%; 1 accepted"),
        "{summary}"
    );
    assert!(!summary.contains("S15"), "{summary}");
    assert!(
        summary.contains(
            "now caught, so take it out of accepted-mutants.txt: src/root.zig clamp: \
         if (x > 10) return 10; => (gone)"
        ),
        "{summary}"
    );
}

/// A test that reads the source tree, as a self-lint does, sees guardian's mutants in the
/// combined build and fails there with no mutant chosen. Only it is set aside, and named: the
/// rest stay in one build, and what it alone could catch is run by itself.
#[test]
fn mutate_sets_aside_a_test_that_reads_the_source() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = Repo::new("mutate-self-lint");
    repo.write(
        "src/root.zig",
        "const std = @import(\"std\");\n\n\
         pub fn clamp(x: u32) u32 {\n    if (x > 10) return 10;\n    return x;\n}\n\n\
         test \"clamp\" {\n    try std.testing.expect(clamp(20) == 10);\n    \
         try std.testing.expect(clamp(11) == 10);\n    \
         try std.testing.expect(clamp(3) == 3);\n}\n\n\
         pub fn plain(text: []const u8) bool {\n    \
         const needle = \"guardian_\" ++ \"mutant\";\n    \
         return std.mem.indexOf(u8, text, needle) == null;\n}\n\n\
         test \"the source is plain\" {\n    \
         try std.testing.expect(plain(@embedFile(\"root.zig\")));\n}\n",
    );
    let output = repo.guardian(&["mutate", "--workers", "2", "src/root.zig"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = stdout(&output);
    let progress = stderr(&output);
    assert!(progress.contains("9 mutant(s) in one build"), "{progress}");
    assert!(
        progress.contains("without the tests that fail by themselves there"),
        "{progress}"
    );
    assert!(
        progress.contains("    root.test.the source is plain"),
        "{progress}"
    );
    assert!(!progress.contains("mutants run one by one"), "{progress}");
    // What nothing noticed runs by itself, where every test passes. `plain` is called only by
    // the test set aside, so the combined build proves nothing about its mutants: the test
    // catches two of them there.
    assert!(progress.contains("4 mutant(s) one by one"), "{progress}");
    assert!(
        !progress.contains("survived the combined build"),
        "{progress}"
    );
    assert!(
        report.contains("mutate src/root.zig: 7 of 9 caught"),
        "{report}"
    );
    assert!(report.contains("`>` -> `>=` survived"), "{report}");
    assert!(
        report.contains("`plain` -> `return true;` survived"),
        "{report}"
    );
}

/// A function no test calls gets one finding, not one per mutant, and its mutants count against
/// the score without being run again by themselves.
#[test]
fn mutate_reports_a_function_no_test_calls_once() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = Repo::new("mutate-uncalled");
    repo.write(
        "src/root.zig",
        "const std = @import(\"std\");\n\n\
         pub fn double(x: u32) u32 {\n    return x * 2;\n}\n\n\
         pub fn halve(x: u32) u32 {\n    return x / 2;\n}\n\n\
         test \"double\" {\n    try std.testing.expect(double(3) == 6);\n}\n",
    );
    let output = repo.guardian(&["mutate", "--workers", "2", "src/root.zig"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report = stdout(&output);
    assert!(report.contains("in functions no test calls"), "{report}");
    assert_eq!(
        report.matches("no test calls `halve`").count(),
        1,
        "{report}"
    );
    assert!(!report.contains("`/` -> `*` survived"), "{report}");
}

/// A project with two test binaries: `upper` is built from `base` and tests it better. Each
/// `count` has a mutant that never ends.
fn layered(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write(
        "build.zig",
        "const std = @import(\"std\");\n\n\
         pub fn build(b: *std.Build) void {\n    \
         const step = b.step(\"test\", \"Run the tests\");\n    \
         const base = b.createModule(.{\n        \
         .root_source_file = b.path(\"src/base.zig\"),\n        \
         .target = b.graph.host,\n    });\n    \
         const upper = b.createModule(.{\n        \
         .root_source_file = b.path(\"src/upper.zig\"),\n        \
         .target = b.graph.host,\n    });\n    \
         upper.addImport(\"base\", base);\n    \
         const base_tests = b.addTest(.{ .name = \"base\", .root_module = base });\n    \
         const upper_tests = b.addTest(.{ .name = \"upper\", .root_module = upper });\n    \
         step.dependOn(&b.addRunArtifact(base_tests).step);\n    \
         step.dependOn(&b.addRunArtifact(upper_tests).step);\n}\n",
    );
    let mut base = "const std = @import(\"std\");\n\n\
                    pub fn clamp(x: u32) u32 {\n    if (x > 10) return 11;\n    return x;\n}\n"
        .to_owned();
    for number in 1..=3 {
        let count = format!(
            "\npub fn count{number}(n: u32) u32 {{\n    var i: u32 = 0;\n    \
             while (i < n) {{\n        i += 1;\n    }}\n    return i;\n}}\n\n\
             test \"count{number}\" {{\n    \
             try std.testing.expectEqual(3, count{number}(3));\n}}\n"
        );
        base.push_str(&count);
    }
    base.push_str("\ntest \"clamp\" {\n    try std.testing.expectEqual(3, clamp(3));\n}\n");
    repo.write("src/base.zig", &base);
    repo.write(
        "src/upper.zig",
        "const std = @import(\"std\");\nconst base = @import(\"base\");\n\n\
         test \"clamp\" {\n    try std.testing.expectEqual(10, base.clamp(10));\n    \
         try std.testing.expectEqual(11, base.clamp(20));\n}\n",
    );
    repo
}

/// A mutant counts as a survivor only once every binary that calls it has passed, the first that
/// fails decides, and one that never ends is caught.
#[test]
fn mutants_run_in_every_binary_that_calls_them() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = layered("layers");
    let output = repo.guardian(&["mutate", "--workers", "2", "src/base.zig"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let log = std::fs::read_to_string(repo.file(".guardian/steps/mutate.log")).expect("a log");
    let has = |line: &str| assert!(log.contains(line), "{line}\n{log}");
    has("src/base.zig:4:11: `>` -> `>=`: caught by upper");
    has("`if (x > 10) return 11;` taken out: caught by upper");
    has("src/base.zig:11:14: `1` -> `0`: caught (timed out) by base");
    has("`+=` -> `-=`: caught by base");
    // Counting from 1 gives the same result, so nothing can notice.
    has("src/base.zig:9:18: `0` -> `1`: SURVIVED");
    // No test clamps 11.
    has("src/base.zig:4:13: `10` -> `11`: SURVIVED");
    // Both binaries catch it: the quicker decides.
    has("body of `clamp` -> `return 0;`: caught by ");
    assert_eq!(log.matches("SURVIVED").count(), 4, "{log}");
}

/// The processes whose environment or command names this folder.
#[cfg(unix)]
fn processes_of(folder: &Path) -> Vec<String> {
    let output = Command::new("ps")
        .args(["axwwe", "-o", "pid=,command="])
        .output()
        .expect("ps runs");
    let folder = folder.to_string_lossy().into_owned();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(&folder))
        .map(str::to_owned)
        .collect()
}

/// Starts mutation testing and, once there are some results, sends it this signal.
#[cfg(unix)]
fn stopped_by(repo: &Repo, signal: &str) -> std::process::ExitStatus {
    const WAITS_MAX: usize = 6_000;
    const WAIT: std::time::Duration = std::time::Duration::from_millis(20);
    let mut child = guardian_command()
        .args(["mutate", "--workers", "1", "src/base.zig"])
        .current_dir(&repo.path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("guardian runs");
    let results = repo.file(".guardian/steps/mutate.log");
    let has_results = (0..WAITS_MAX).any(|_| {
        std::thread::sleep(WAIT);
        std::fs::read_to_string(&results).is_ok_and(|log| log.contains("caught"))
    });
    assert!(has_results, "no result came");
    let sent = Command::new("kill")
        .args([format!("-{signal}"), child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success(), "guardian ended before it was stopped");
    child.wait().expect("guardian ends")
}

/// A run that is asked to stop leaves no process and no copy. One that is killed outright does,
/// and the next run stops what is left, keeps its results, and finds the same.
#[cfg(unix)]
#[test]
fn a_stopped_run_leaves_nothing_and_is_picked_up() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = layered("stopped");
    let status = stopped_by(&repo, "TERM");
    assert_eq!(status.code(), Some(128 + 15));
    assert_eq!(processes_of(&repo.path), [""; 0]);
    assert!(!repo.file(".guardian/mutate").exists(), "copies are left");
    let kept = std::fs::read_to_string(repo.file(".guardian/mutants.txt")).expect("results");
    assert!(kept.lines().count() > 1, "{kept}");

    stopped_by(&repo, "KILL");
    let output = repo.guardian(&["mutate", "--workers", "2", "src/base.zig"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(processes_of(&repo.path), [""; 0]);
    assert!(!repo.file(".guardian/mutate").exists(), "copies are left");
    let log = std::fs::read_to_string(repo.file(".guardian/steps/mutate.log")).expect("a log");
    assert!(log.contains("(kept)"), "{log}");
    // Where two binaries catch a mutant, which one decides depends on their times.
    let outcome = |line: &str| {
        let line = line.replace(" (kept)", "");
        line.split_once(" by ")
            .map_or(line.clone(), |(outcome, _)| outcome.to_owned())
    };
    let mut resumed: Vec<String> = log.lines().map(outcome).collect();

    let whole = layered("whole");
    let ran = whole.guardian(&["mutate", "--workers", "2", "src/base.zig"]);
    assert!(ran.status.success(), "{}", stderr(&ran));
    let results = std::fs::read_to_string(whole.file(".guardian/steps/mutate.log"));
    let results = results.expect("a log");
    let mut expected: Vec<String> = results.lines().map(outcome).collect();
    resumed.sort();
    expected.sort();
    assert_eq!(resumed, expected);
}

/// A project from `guardian init zig` is lint clean and its tests pass.
#[test]
fn init_zig_passes_its_own_tests() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = Repo::new("init-zig");
    let init = repo.guardian(&["init", "zig", ".", "--no-git"]);
    assert!(init.status.success(), "{}", stderr(&init));
    for file in [
        "AGENTS.md",
        "CLAUDE.md",
        "build.zig",
        "src/main.zig",
        ".gitignore",
        ".githooks/pre-commit",
    ] {
        assert!(repo.file(file).is_file(), "{file}");
    }
    let lint = repo.guardian(&["lint"]);
    assert!(lint.status.success(), "{}{}", stdout(&lint), stderr(&lint));
}

/// Zig's fuzzer ends with success when an input fails. guardian doesn't, and keeps the input.
#[test]
fn fuzz_fails_on_a_failing_input_and_keeps_it() {
    if Command::new("zig").arg("version").output().is_err() {
        eprintln!("zig isn't installed; skipping");
        return;
    }
    let repo = Repo::new("fuzz");
    repo.write(
        "build.zig",
        "const std = @import(\"std\");\n\
         pub fn build(b: *std.Build) void {\n    \
         const tests = b.addTest(.{ .root_module = b.createModule(.{\n        \
         .root_source_file = b.path(\"src/root.zig\"),\n        .target = b.graph.host,\n    }) \
         });\n    \
         b.step(\"test\", \"Test\").dependOn(&b.addRunArtifact(tests).step);\n}\n",
    );
    repo.write(
        "src/root.zig",
        "const std = @import(\"std\");\n\
         fn one(_: void, smith: *std.testing.Smith) anyerror!void {\n    \
         if (smith.value(u8) == 77) return error.Bad;\n}\n\
         test \"one\" {\n    try std.testing.fuzz({}, one, .{});\n}\n",
    );
    let output = repo.guardian(&["fuzz", "--runs", "20000"]);
    let report = stdout(&output);
    assert!(!output.status.success(), "{report}");
    assert!(report.contains("fuzz 20000 runs: fail"), "{report}");
    assert!(
        report.contains("1 failing input(s) in .guardian/fuzz"),
        "{report}"
    );
}

/// Whether a tool runs here; a test that needs one that doesn't is skipped, and says so.
fn has(tool: &str) -> bool {
    let found = Command::new(tool).arg("--version").output().is_ok();
    if !found {
        eprintln!("{tool} isn't installed; skipping");
    }
    found
}

/// A Cargo package that says it is checked in Rust, with the build and guardian's folder
/// ignored.
fn cargo_repo(name: &str, library: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    repo.write(".gitignore", "target/\n.guardian/\n");
    // The machine's own rustfmt settings would apply otherwise.
    repo.write("rustfmt.toml", "hard_tabs = false\n");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write("src/lib.rs", library);
    repo
}

fn check_report(repo: &Repo) -> String {
    std::fs::read_to_string(repo.file(".guardian/check-report.txt")).expect("check writes a report")
}

fn git_status(repo: &Repo) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(&repo.path)
        .args(["status", "--porcelain"])
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// `check` on a Cargo package runs its tests, doctests too, in `dev` and `release-safe`,
/// `cargo fmt --check` and Clippy, holds changed lines to the shared rules, and mutates the
/// function that changed.
#[test]
fn check_runs_a_rust_project() {
    if !has("cargo") {
        return;
    }
    let repo = cargo_repo(
        "rust",
        "pub fn double(x: u32) -> u32 {\n    x * 2\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn doubles() {\n        \
         assert_eq!(super::double(2), 4);\n    }\n}\n",
    );
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [profile.release-safe]\ninherits = \"release\"\noverflow-checks = true\n",
    );
    repo.commit();
    repo.write(
        "src/lib.rs",
        "// TODO: halve too\n/// ```\n/// assert_eq!(demo::double(2), 4);\n/// ```\n\
         pub fn double(x: u32) -> u32 {\n    x + x\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn doubles() {\n        \
         assert_eq!(super::double(2), 4);\n    }\n}\n",
    );
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert_eq!(check.status.code(), Some(1), "{report}");
    for step in [
        "rust-test-dev: pass",
        "rust-test-release-safe: pass",
        "rust-fmt: pass",
        "rust-clippy: pass (0 rule violation(s); guardian's levels)",
        "src/lib.rs:1:4: R20 TODO comment",
        "callgraph: pass (0 rule violation(s))",
        "mutate: pass (0 survivor(s))",
        "mutate src/lib.rs: 1 of 1 caught",
        "fuzz: none (no fuzz tests)",
    ] {
        assert!(report.contains(step), "{step}\n{report}");
    }
}

/// Three functions to mutate. The tests try `at_limit` at 1 and 100 but not at its limit, 10.
/// `a.to_owned() - "!"` doesn't compile, and `countdown` never ends if it counts by 0 or past 0.
const MUTATED: &str = r#"#[cfg(test)]
mod helper;

pub fn at_limit(x: u32) -> bool {
    x < next_door::LIMIT
}

pub fn joined(a: &str) -> String {
    a.to_owned() + "!"
}

pub fn countdown(from: u64) -> u64 {
    let mut left = from;
    while left > 0 {
        left = left.wrapping_sub(1);
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works() {
        assert!(helper::yes() && at_limit(1) && !at_limit(100));
        assert_eq!(joined("a"), "a!");
        assert_eq!(countdown(3), 0);
        assert!(std::env::var_os("CARGO_TARGET_DIR").is_none());
    }
}
"#;

/// A package in `app/` that depends on the one beside it, with `MUTATED` in its library.
fn mutated_repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    repo.write(".gitignore", "target/\n.guardian/\n");
    let package = "[package]\nedition = \"2024\"\nname = ";
    repo.write("near/Cargo.toml", &format!("{package}\"next_door\"\n"));
    repo.write("near/src/lib.rs", "pub const LIMIT: u32 = 10;\n");
    repo.write(
        "app/Cargo.toml",
        &format!(
            "{package}\"app\"\n\n[workspace]\n\n\
             [dependencies]\nnext_door = {{ path = \"../near\" }}\n"
        ),
    );
    repo.write("app/src/lib.rs", MUTATED);
    repo.write(
        "app/src/helper.rs",
        "pub fn yes() -> bool {\n    1 > 0\n}\n",
    );
    repo.commit();
    repo
}

/// Runs `guardian mutate` in `app/`, and returns its report and what it said meanwhile.
fn mutate_app(repo: &Repo, argument: &str) -> (String, String) {
    let mut command = guardian_command();
    command.args(["mutate", argument]);
    // The machine's own setting would reach the tests.
    command.env_remove("CARGO_TARGET_DIR");
    let ran = command.current_dir(repo.file("app")).output();
    let ran = ran.expect("guardian runs");
    assert!(ran.status.success(), "{}", stderr(&ran));
    (stdout(&ran), stderr(&ran))
}

/// Mutants of a Rust file each end as they should: caught, missed, not compiling, or hung. The
/// package beside it is found from the copies, a test that runs cargo isn't told where to
/// build, and nothing of the project's changes. The next run keeps every result.
#[test]
fn mutate_tests_rust_functions() {
    if !has("cargo") {
        return;
    }
    let repo = mutated_repo("rust-mutate");
    let (report, said) = mutate_app(&repo, "src/lib.rs");
    for expected in [
        "app/src/lib.rs:5:7: S15 (R5, R10) `<` -> `<=` survived: no test uses the exact boundary",
        "2 timed out",
        "1 did not compile",
    ] {
        assert!(report.contains(expected), "{expected}\n{report}\n{said}");
    }
    assert_eq!(report.matches(" survived").count(), 1, "{report}");
    // Cargo would write both in the project, and the copies go when the run ends.
    for made in ["app/Cargo.lock", "app/target", "app/.guardian/mutate"] {
        assert!(!repo.file(made).exists(), "{made}");
    }
    assert_eq!(git_status(&repo), "");
    assert_eq!(mutate_app(&repo, "src/lib.rs").0, report);
    let log = std::fs::read_to_string(repo.file("app/.guardian/steps/mutate.log"));
    let log = log.expect("each result is logged");
    assert!(log.lines().all(|line| line.ends_with("(kept)")), "{log}");
}

/// Of what changed, a module that only tests compile isn't mutated: that would test the tests.
#[test]
fn mutate_leaves_out_rust_test_support() {
    if !has("cargo") {
        return;
    }
    let repo = mutated_repo("rust-support");
    let helper = "pub fn yes() -> bool {\n    2 > 0\n}\n";
    repo.write("app/src/helper.rs", helper);
    let (report, said) = mutate_app(&repo, "--changed");
    assert!(said.contains("only tests use src/helper.rs"), "{said}");
    assert!(
        report.contains("app/src/helper.rs: 0 of 0 caught"),
        "{report}"
    );
}

/// A seeded fuzz test runs with the count it is given, and one that fails is reported. With no
/// nightly toolchain or cargo-fuzz, its targets are skipped with the reason. The project's own
/// build and its `fuzz/` are left alone.
#[test]
fn fuzz_runs_rust_tests() {
    if !has("cargo") {
        return;
    }
    let library = |most: u64| {
        format!(
            "#[cfg(test)]\nmod tests {{\n    #[test]\n    fn fuzz_count() {{\n        \
             let runs = std::env::var(\"FUZZ_RUNS\").expect(\"it is set\");\n        \
             assert!(runs.parse::<u64>().expect(\"a count\") < {most});\n    }}\n}}\n"
        )
    };
    let repo = cargo_repo("rust-fuzz", &library(100));
    // It has no lock file, so cargo-fuzz would write one: that is said, and it isn't run.
    repo.write(
        "fuzz/Cargo.toml",
        "[package]\nname = \"demo-fuzz\"\n\n[package.metadata]\ncargo-fuzz = true\n\n\
         [workspace]\n\n[[bin]]\nname = \"decode\"\npath = \"fuzz_targets/decode.rs\"\n",
    );
    repo.write("fuzz/fuzz_targets/decode.rs", "fn main() {}\n");
    repo.commit();
    let passing = repo.guardian(&["fuzz", "--runs", "7"]);
    let report = stdout(&passing);
    assert!(passing.status.success(), "{report}{}", stderr(&passing));
    assert!(report.contains("fuzz tests, 7 runs: pass"), "{report}");
    assert!(report.contains("fuzz: skipped: decode: "), "{report}");
    repo.write("src/lib.rs", &library(5));
    let failing = repo.guardian(&["fuzz", "--runs", "7"]);
    let failures = stdout(&failing);
    assert_eq!(failing.status.code(), Some(1), "{failures}");
    for expected in [
        "fuzz tests, 7 runs: fail",
        "test tests::fuzz_count ... FAILED",
    ] {
        assert!(failures.contains(expected), "{expected}\n{failures}");
    }
    for made in ["target", "Cargo.lock", "fuzz/Cargo.lock", "fuzz/target"] {
        assert!(!repo.file(made).exists(), "{made}");
    }
}

/// With a `Cargo.lock`, the tests run in the project's own target and Clippy in guardian's,
/// even when the project keeps its build in a folder of its own: afterwards the project's
/// `cargo test` has nothing to compile.
#[test]
fn rust_steps_leave_the_project_build_alone() {
    if !has("cargo") {
        return;
    }
    let repo = cargo_repo(
        "rust-build",
        "pub fn double(x: u32) -> u32 {\n    x * 2\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn doubles() {\n        \
         assert_eq!(super::double(2), 4);\n    }\n}\n",
    );
    repo.write(".cargo/config.toml", "[build]\ntarget-dir = \"out\"\n");
    repo.write(".gitignore", "out/\n.guardian/\n");
    let cargo = |arguments: &[&str]| {
        Command::new("cargo")
            .args(arguments)
            .current_dir(&repo.path)
            .output()
            .expect("cargo runs")
    };
    assert!(cargo(&["generate-lockfile", "--offline"]).status.success());
    repo.commit();
    let warm = cargo(&["test", "--all-targets"]);
    assert!(warm.status.success(), "{}", stderr(&warm));
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    assert!(repo.file(".guardian/rust/target").is_dir(), "{report}");
    assert!(!repo.file(".guardian/rust/copy").exists(), "{report}");
    let after = cargo(&["test", "--all-targets"]);
    assert!(after.status.success(), "{}", stderr(&after));
    assert!(
        !stderr(&after).contains("Compiling demo"),
        "the project's build was changed:\n{}",
        stderr(&after)
    );
    assert_eq!(git_status(&repo), "");
}

/// With no `Cargo.lock`, everything runs in a copy, so the project is left without one and
/// `git status` is clean.
#[test]
fn rust_check_leaves_no_lock_file() {
    if !has("cargo") {
        return;
    }
    let repo = cargo_repo("rust-unlocked", "pub fn one() -> u32 {\n    1\n}\n");
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    assert!(report.contains("rust-test-dev: pass"), "{report}");
    assert!(!repo.file("Cargo.lock").exists());
    assert!(!repo.file("target").exists());
    assert_eq!(git_status(&repo), "");
}

/// Recursion that leaves a file and comes back is found in a Rust build, and so is a large
/// stack array in a function that nothing calls, each on its own line. An edit is seen, and the
/// project's own build is untouched, with and without a `Cargo.lock`.
#[test]
fn callgraph_reads_rust_builds() {
    if !has("cargo") {
        return;
    }
    let library = "mod other;\n\npub fn even(n: u32) -> bool {\n    \
                   if n == 0 { true } else { other::odd(n - 1) }\n}\n\n\
                   pub fn large() -> u8 {\n    let bytes = [7u8; 8192];\n    \
                   std::hint::black_box(&bytes)[3]\n}\n";
    let odd = "pub fn odd(n: u32) -> bool {\n    \
               if n == 0 { false } else { crate::even(n - 1) }\n}\n";
    let repo = cargo_repo("rust-callgraph", library);
    repo.write("src/other.rs", odd);
    repo.commit();
    for is_locked in [false, true] {
        if is_locked {
            let mut lock = Command::new("cargo");
            lock.args(["generate-lockfile", "--offline"]);
            let locked = lock.current_dir(&repo.path).output();
            assert!(locked.is_ok_and(|output| output.status.success()));
            repo.commit();
        }
        // The second run has nothing to build, and reads what the first one kept.
        for _ in 0..2 {
            let found = repo.guardian(&["callgraph"]);
            let text = String::from_utf8_lossy(&found.stdout).into_owned();
            assert_eq!(found.status.code(), Some(1), "{text}");
            let line = text
                .lines()
                .find(|line| line.starts_with("src/lib.rs:3:1: R1 "));
            assert!(
                line.is_some_and(|line| line.contains("::other::odd")),
                "{text}"
            );
            assert!(text.contains("src/other.rs:1:1: R1 "), "{text}");
            assert!(text.contains("src/lib.rs:7:1: R3 "), "{text}");
            assert!(text.contains("a 8192-byte array"), "{text}");
        }
        assert!(!repo.file("target").exists());
        assert_eq!(git_status(&repo), "");
    }
    repo.write(
        "src/other.rs",
        "pub fn odd(n: u32) -> bool {\n    n % 2 == 1\n}\n",
    );
    let fixed = repo.guardian(&["callgraph"]);
    let text = String::from_utf8_lossy(&fixed.stdout).into_owned();
    assert!(!text.contains("R1"), "{text}");
    assert!(text.contains("src/lib.rs:7:1: R3 "), "{text}");
}

/// A workspace is one build: packages whose tests have the same name are told apart, one that
/// doesn't compile hides no other, and the build can go to another disk.
#[test]
fn callgraph_builds_a_workspace_at_once() {
    if !has("cargo") {
        return;
    }
    let repo = Repo::new("rust-callgraph-workspace");
    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    repo.write(".gitignore", "target/\n.guardian/\nbuilds/\n");
    repo.write(
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"one\", \"two\", \"bad\"]\n",
    );
    for name in ["one", "two", "bad"] {
        let manifest =
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
        repo.write(&format!("{name}/Cargo.toml"), &manifest);
        repo.write(&format!("{name}/src/lib.rs"), "pub const LIMIT: u32 = 7;\n");
    }
    let turns = "fn turn(n: u32) -> u32 {\n    if n == 0 { 0 } else { turn(n - 1) }\n}\n\n\
                 #[test]\nfn turns() {\n    assert_eq!(turn(3), 0);\n}\n";
    repo.write("one/tests/it.rs", turns);
    repo.write("two/tests/it.rs", &format!("\n\n{turns}"));
    repo.write(
        "bad/src/lib.rs",
        "pub fn broken() -> u32 {\n    \"text\"\n}\n",
    );
    repo.commit();
    let builds = repo.file("builds");
    let mut command = guardian_command();
    command.arg("callgraph").current_dir(&repo.path);
    let output = command.env("GUARDIAN_BUILD_DIR", &builds).output();
    let output = output.expect("guardian runs");
    let text = stdout(&output);
    assert!(text.contains("one/tests/it.rs:1:1: R1 "), "{text}");
    assert!(text.contains("two/tests/it.rs:3:1: R1 "), "{text}");
    assert!(text.contains("callgraph doesn't cover bad (lib)"), "{text}");
    assert!(text.contains("mismatched types"), "{text}");
    assert!(builds.is_dir(), "it builds where it was told to");
    assert!(!repo.file(".guardian/rust/ir-target").exists());
}

/// A Cargo project that says nothing to guardian is checked as Rust in every step.
#[test]
fn a_cargo_project_needs_no_settings() {
    if !has("cargo") {
        return;
    }
    let repo = cargo_repo(
        "rust-unsaid",
        "pub fn double(x: u32) -> u32 {\n    x * 2\n}\n",
    );
    std::fs::remove_file(repo.file("guardian.toml")).expect("it was just written");
    repo.commit();
    repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(report.contains("rust-test-dev: pass"), "{report}");
    assert!(report.contains("rust-clippy: "), "{report}");
    assert!(!report.contains("build.zig"), "{report}");

    repo.write("AGENTS.md", "# The project's own rules\n");
    let init = repo.guardian(&["init", "rust", ".", "--no-check", "--no-git"]);
    assert!(init.status.success(), "{}", stderr(&init));
    let config = std::fs::read_to_string(repo.file("guardian.toml")).expect("init writes it");
    assert!(config.contains("languages = [\"rust\"]"), "{config}");
}

/// With a nextest configuration, each test has a process of its own, and the doctests still
/// run. A test that fails is run again by itself.
#[test]
fn check_uses_nextest_where_it_is_set_up() {
    let nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output();
    if !nextest.is_ok_and(|output| output.status.success()) {
        eprintln!("cargo-nextest isn't installed; skipping");
        return;
    }
    let count = |name: &str| {
        format!(
            "    #[test]\n    fn {name}() {{\n        \
             assert_eq!(super::COUNT.fetch_add(1, super::Ordering::SeqCst), 0);\n    }}\n"
        )
    };
    let library = format!(
        "use std::sync::atomic::{{AtomicU32, Ordering}};\n\n\
         static COUNT: AtomicU32 = AtomicU32::new(0);\n\n\
         /// ```\n/// assert_eq!(demo::next(), 0);\n/// ```\n\
         pub fn next() -> u32 {{\n    COUNT.fetch_add(1, Ordering::SeqCst)\n}}\n\n\
         #[cfg(test)]\nmod tests {{\n{}\n{}}}\n",
        count("first"),
        count("second")
    );
    let repo = cargo_repo("rust-nextest", &library);
    repo.write(".config/nextest.toml", "[profile.default]\nretries = 0\n");
    repo.commit();
    repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(report.contains("rust-test-dev: pass"), "{report}");
    assert!(report.contains("rust-doctest: pass"), "{report}");

    let failing = library.replace(
        "fetch_add(1, super::Ordering::SeqCst), 0)",
        "load(super::Ordering::SeqCst), 1)",
    );
    repo.write("src/lib.rs", &failing);
    repo.guardian(&["check"]);
    let failed = check_report(&repo);
    assert!(failed.contains("rust-test-dev: fail"), "{failed}");
    assert!(failed.contains("demo tests::first"), "{failed}");
    assert!(failed.contains("failed tests (2):"), "{failed}");
    let log = std::fs::read_to_string(repo.file(".guardian/steps/rust-test-dev.log"));
    assert!(log.is_ok_and(|log| log.contains("2 tests run: 0 passed, 2 failed")));
}

/// A thread that says how much stack it takes: its bound, down to the project's deepest
/// function, is that much or up to a tenth more.
#[test]
fn callgraph_bounds_a_rust_thread() {
    if !has("cargo") {
        return;
    }
    let repo = cargo_repo("rust-stack", "");
    let main = "use std::hint::black_box;\n\n\
        #[inline(never)]\nfn deep(top: usize) -> usize {\n    let bytes = [7u8; 65536];\n    \
        top - black_box(&bytes).as_ptr().addr()\n}\n\n\
        fn main() {\n    let used = std::thread::spawn(|| {\n        let top = 0u8;\n        \
        deep((&raw const top).addr())\n    });\n    \
        println!(\"{}\", used.join().unwrap_or_default());\n}\n";
    repo.write("src/main.rs", main);
    repo.commit();
    let mut run = Command::new("cargo");
    run.args(["run", "--quiet", "--offline", "--target-dir"]);
    run.arg(repo.path.join(".guardian/run"));
    let run = run.current_dir(&repo.path).output().expect("cargo runs");
    let used = String::from_utf8_lossy(&run.stdout).trim().to_owned();
    let used: u64 = used.parse().expect("it prints a number");
    assert!(used > 65536);
    // The second run reads what the first built.
    for _ in 0..2 {
        let found = repo.guardian(&["callgraph"]);
        let text = String::from_utf8_lossy(&found.stdout).into_owned();
        assert!(text.contains("stack for main "), "{text}");
        let thread = text
            .lines()
            .find(|line| line.starts_with("stack for thread "));
        let thread = thread.expect("the thread is an entry point");
        let own = thread
            .split(", ")
            .nth(1)
            .and_then(|own| own.split(' ').next());
        let own: u64 = own.expect("it says how much").parse().expect("a number");
        assert!(own >= used, "{used} used: {thread}");
        assert!(own < used + used / 10, "{used} used: {thread}");
    }
}

/// In a workspace where one package's tests already fail, `check` still runs every package's
/// tests and names the failing test.
#[test]
fn check_keeps_going_past_a_failing_package() {
    if !has("cargo") {
        return;
    }
    let repo = Repo::new("rust-workspace");
    repo.write("guardian.toml", "[check.rust]\nnextest = false\n");
    repo.write(".gitignore", "target/\n.guardian/\n");
    // The machine's own rustfmt settings would apply otherwise.
    repo.write("rustfmt.toml", "hard_tabs = false\n");
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"good\", \"bad\"]\nresolver = \"3\"\n",
    );
    for name in ["good", "bad"] {
        repo.write(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        );
    }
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
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(report.contains("rust-test-dev: fail"), "{report}");
    assert!(report.contains("failed tests (1):"), "{report}");
    assert!(report.contains("test tests::wrong ... FAILED"), "{report}");
    assert!(report.contains("full output: "), "{report}");
    assert!(repo.file(".guardian/steps/rust-test-dev.log").is_file());
}

/// Clippy's findings fail `check` with the rule each lint maps to: `unwrap` is R7.
#[test]
fn check_fails_on_clippy_rule_findings() {
    if !has("cargo") {
        return;
    }
    let repo = cargo_repo(
        "clippy",
        "pub fn parse(text: &str) -> u32 {\n    text.parse().unwrap()\n}\n",
    );
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(
        report.contains("rust-clippy: fail (1 rule violation(s); guardian's levels)"),
        "{report}"
    );
    assert!(
        report.contains("src/lib.rs:2:5: R7 used `unwrap()`"),
        "{report}"
    );
}

/// A package with its own `[lints]` keeps its levels; the others get guardian's. So the same
/// `unwrap` fails only where guardian's levels apply.
#[test]
fn own_lints_win_in_a_workspace() {
    if !has("cargo") {
        return;
    }
    let repo = Repo::new("rust-own-lints");
    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    repo.write(".gitignore", "target/\n.guardian/\n");
    // The machine's own rustfmt settings would apply otherwise.
    repo.write("rustfmt.toml", "hard_tabs = false\n");
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"own\", \"plain\"]\nresolver = \"3\"\n",
    );
    let unwrap = "pub fn parse(text: &str) -> u32 {\n    text.parse().unwrap()\n}\n";
    repo.write(
        "own/Cargo.toml",
        "[package]\nname = \"own\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [lints.clippy]\nall = \"warn\"\n",
    );
    repo.write(
        "plain/Cargo.toml",
        "[package]\nname = \"plain\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write("own/src/lib.rs", unwrap);
    repo.write("plain/src/lib.rs", unwrap);
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert!(
        report.contains(
            "rust-clippy: fail (1 rule violation(s); the project's own levels where it has \
             `[lints]`, guardian's elsewhere)"
        ),
        "{report}"
    );
    assert!(report.contains("plain/src/lib.rs:2:5: R7"), "{report}");
    assert!(!report.contains("own/src/lib.rs:2:5"), "{report}");
}

/// A repository with both languages checks the main build, then the other build that holds
/// changed files, with each step named by its language and the other build's folder.
#[test]
fn check_runs_both_languages() {
    if !has("cargo") || !has("zig") {
        return;
    }
    let repo = Repo::new("both");
    repo.write("guardian.toml", "languages = [\"zig\", \"rust\"]\n");
    repo.write(".gitignore", ".zig-cache/\nzig-out/\ntarget/\n.guardian/\n");
    repo.write("tools/demo/rustfmt.toml", "hard_tabs = false\n");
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
        "const std = @import(\"std\");\n\npub fn one() u32 {\n    return 1;\n}\n\n\
         test \"one\" {\n    try std.testing.expect(one() == 1);\n}\n",
    );
    repo.write(
        "tools/demo/Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write("tools/demo/src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n");
    repo.commit();
    repo.write(
        "tools/demo/src/lib.rs",
        "pub fn one() -> u32 {\n    2 - 1\n}\n",
    );
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    for step in [
        "test-debug: pass",
        "rust-test-dev (tools/demo): pass",
        "rust-clippy (tools/demo): pass",
    ] {
        assert!(report.contains(step), "{step}\n{report}");
    }
    assert!(!repo.file("tools/demo/Cargo.lock").exists());
}

/// `init rust` writes a project whose own check passes.
#[test]
fn init_rust_passes_its_own_check() {
    if !has("cargo") {
        return;
    }
    let repo = Repo::new("init-rust");
    let init = repo.guardian(&["init", "rust", ".", "--no-check", "--no-git"]);
    assert!(init.status.success(), "{}", stderr(&init));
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
    let hook = std::fs::read_to_string(repo.file(".githooks/pre-commit")).expect("a hook");
    assert!(hook.contains("cargo fmt --check\n"), "{hook}");
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert_eq!(check.status.code(), Some(0), "{report}");
    assert!(report.contains("rust-test-release-safe: pass"), "{report}");
    assert!(report.contains("rust-clippy: pass"), "{report}");
    assert_eq!(git_status(&repo), "");
}

/// `init rust` in a project with guardian's rules for Zig keeps its AGENTS.md, and writes a
/// `guardian.toml` that names both languages, so the Rust is checked too.
#[test]
fn init_rust_beside_zig_names_both() {
    let repo = Repo::opted_in("init-rust-beside-zig");
    let init = repo.guardian(&["init", "rust", ".", "--no-check", "--no-git"]);
    assert!(init.status.success(), "{}", stderr(&init));
    assert!(
        stderr(&init).contains("kept your AGENTS.md"),
        "{}",
        stderr(&init)
    );
    let config = std::fs::read_to_string(repo.file("guardian.toml")).expect("written");
    assert!(
        config.contains("languages = [\"zig\", \"rust\"]"),
        "{config}"
    );
}

/// A folder in `ignore` is left out of `lint`, but a file in it that is named is still linted.
#[test]
fn lint_leaves_ignored_folders_out() {
    let repo = Repo::new("lint-ignore");
    repo.write("guardian.toml", "ignore = [\"tests/fixtures/\"]\n");
    repo.write("src/a.zig", "const a = 1;\n");
    repo.write("tests/fixtures/b.zig", "// TODO: on purpose\n");
    let whole = repo.guardian(&["lint"]);
    assert!(whole.status.success(), "{}", stdout(&whole));
    let named = repo.guardian(&["lint", "tests/fixtures/b.zig"]);
    assert_eq!(named.status.code(), Some(1), "{}", stdout(&named));
    assert!(
        stdout(&named).contains("tests/fixtures/b.zig:1:4: R20"),
        "{}",
        stdout(&named)
    );
}

/// A Zig project whose `ignore` names `examples`, a package of its own that the project's tests
/// never build.
fn repo_with_ignored_package(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write("guardian.toml", "ignore = [\"examples\"]\n");
    repo.write(".gitignore", ".zig-cache/\nzig-out/\n.guardian/\n");
    let build = "const std = @import(\"std\");\n\
         pub fn build(b: *std.Build) void {\n\
         \x20   const tests = b.addTest(.{ .root_module = b.createModule(.{\n\
         \x20       .root_source_file = b.path(\"src/root.zig\"),\n\
         \x20       .target = b.standardTargetOptions(.{}),\n\
         \x20       .optimize = b.standardOptimizeOption(.{}),\n\
         \x20   }) });\n\
         \x20   b.step(\"test\", \"Run the tests\").dependOn(&b.addRunArtifact(tests).step);\n\
         }\n";
    repo.write("build.zig", build);
    repo.write("examples/build.zig", build);
    write_limits(&repo, "src/root.zig", 10);
    write_limits(&repo, "examples/src/root.zig", 10);
    repo.commit();
    repo
}

/// Writes a Zig file with a function that keeps a number to `limit`, and a test of it.
fn write_limits(repo: &Repo, path: &str, limit: u32) {
    let text = format!(
        "const std = @import(\"std\");\n\n\
         pub fn clamp(x: u32) u32 {{\n    if (x > {limit}) return {limit};\n    return x;\n}}\n\n\
         test \"clamp\" {{\n    try std.testing.expect(clamp({}) == {limit});\n    \
         try std.testing.expect(clamp(3) == 3);\n}}\n",
        limit + 1
    );
    repo.write(path, &text);
}

/// `check` mutates what changed outside the folders in `ignore`, and nothing in them.
#[test]
fn check_mutates_nothing_in_ignored_folders() {
    if !has("zig") {
        return;
    }
    let repo = repo_with_ignored_package("check-ignore");
    write_limits(&repo, "src/root.zig", 20);
    write_limits(&repo, "examples/src/root.zig", 20);
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    assert!(report.contains("mutate src/root.zig: "), "{report}");
    assert!(!report.contains("examples/"), "{report}");
}

/// With changes only in the folders in `ignore`, `check` has nothing to mutate, and passes.
#[test]
fn check_passes_when_only_ignored_folders_changed() {
    if !has("zig") {
        return;
    }
    let repo = repo_with_ignored_package("check-ignore-only");
    write_limits(&repo, "examples/src/root.zig", 20);
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    assert!(
        report.contains("mutate: nothing changed to mutate\n"),
        "{report}"
    );
}

/// A recursive function, a call to `unwrap` and bad formatting, each in a function whose name
/// starts with `name`.
fn careless(name: &str) -> String {
    format!(
        "pub fn {name}_turn(n: u32) -> u32 {{\n    if n == 0 {{ 0 }} else {{ \
         {name}_turn(n - 1) }}\n}}\n\n\
         pub fn {name}_first(x: Option<u32>) -> u32 {{\n    x.unwrap( )\n}}\n"
    )
}

/// The call graph, Clippy and `cargo fmt` cover a whole build, and leave out what they find in
/// the folders in `ignore`. A lint that such a package denies, which stops cargo before what
/// depends on it, hides nothing there.
#[test]
fn whole_build_steps_leave_ignored_folders_out() {
    if !has("cargo") {
        return;
    }
    let library = "pub fn two() -> u32 {\n    made::made_turn(2)\n}\n";
    let repo = cargo_repo("rust-ignore", library);
    repo.write(
        "guardian.toml",
        "languages = [\"rust\"]\nignore = [\"made\"]\n",
    );
    let package = "version = \"0.1.0\"\nedition = \"2024\"\n";
    repo.write(
        "Cargo.toml",
        &format!(
            "[package]\nname = \"demo\"\n{package}\n[workspace]\nmembers = [\"made\"]\n\n\
             [dependencies]\nmade = {{ path = \"made\" }}\n\n\
             [lints.clippy]\nunwrap_used = \"deny\"\n"
        ),
    );
    repo.write(
        "made/Cargo.toml",
        &format!("[package]\nname = \"made\"\n{package}\n[lints.clippy]\nunwrap_used = \"deny\"\n"),
    );
    repo.write("made/src/lib.rs", &careless("made"));
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    for step in ["rust-fmt", "rust-clippy", "callgraph"] {
        assert!(
            report.contains(&format!("{step}: pass")),
            "{step}\n{report}"
        );
    }
    assert!(!report.contains("made/src"), "{report}");

    repo.write("src/lib.rs", &format!("{library}\n{}", careless("own")));
    let failing = repo.guardian(&["check"]);
    let failed = check_report(&repo);
    assert_eq!(failing.status.code(), Some(1), "{failed}");
    for found in [
        "rust-fmt: fail",
        "src/lib.rs:10:5: R7 used `unwrap()`",
        "src/lib.rs:5:1: R1 ",
    ] {
        assert!(failed.contains(found), "{found}\n{failed}");
    }
    assert!(!failed.contains("made/src"), "{failed}");
}

/// `mutate --changed` leaves out the folders in `ignore`, but a file in one that is named is
/// still mutated.
#[test]
fn mutate_leaves_ignored_folders_out() {
    if !has("zig") {
        return;
    }
    let repo = repo_with_ignored_package("mutate-ignore");
    write_limits(&repo, "src/root.zig", 20);
    write_limits(&repo, "examples/src/root.zig", 20);
    let changed = repo.guardian(&["mutate", "--changed", "--workers", "2"]);
    assert!(changed.status.success(), "{}", stderr(&changed));
    let report = stdout(&changed);
    assert!(report.contains("mutate src/root.zig: "), "{report}");
    assert!(!report.contains("examples/"), "{report}");

    let path = "examples/src/root.zig";
    for arguments in [&["mutate", path][..], &["mutate", "--changed", path]] {
        let named = repo.guardian(arguments);
        assert!(named.status.success(), "{}", stderr(&named));
        let mutated = stdout(&named);
        assert!(mutated.contains(&format!("mutate {path}: ")), "{mutated}");
        assert!(!mutated.contains("0 of 0 caught"), "{mutated}");
    }
}

/// The tests leave out a target marked `test = false`, as cargo-fuzz marks each fuzzer, which
/// would never end, and still run the doctests.
#[test]
fn rust_tests_keep_to_cargos_own_targets() {
    if !has("cargo") {
        return;
    }
    let library = |answer: u32| {
        format!(
            "/// ```\n/// assert_eq!(demo::double(2), {answer});\n/// ```\n\
             pub fn double(x: u32) -> u32 {{\n    x * 2\n}}\n"
        )
    };
    let repo = cargo_repo("rust-test-false", &library(4));
    repo.write("guardian.toml", "[check.rust]\nnextest = false\n");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [[bin]]\nname = \"never\"\npath = \"src/never.rs\"\ntest = false\n",
    );
    repo.write(
        "src/never.rs",
        "fn main() {}\n\n#[test]\nfn never_runs() {\n    panic!(\"test = false\");\n}\n",
    );
    repo.commit();
    let passed = repo.guardian(&["check"]);
    assert!(
        check_report(&repo).contains("rust-test-dev: pass"),
        "{}",
        stderr(&passed)
    );

    repo.write("src/lib.rs", &library(5));
    repo.guardian(&["check"]);
    assert!(
        check_report(&repo).contains("rust-test-dev: fail"),
        "{}",
        check_report(&repo)
    );
}

/// With its own `[lints]`, Clippy runs as the project's own `cargo clippy`, in its own
/// `target`, and a path dependency's warnings, such as a vendored crate's, don't count.
#[test]
fn clippy_keeps_to_the_workspace_in_its_own_target() {
    if !has("cargo") {
        return;
    }
    let repo = Repo::new("rust-vendored");
    repo.write("guardian.toml", "languages = [\"rust\"]\n");
    repo.write(".gitignore", "target/\n.guardian/\n");
    repo.write("rustfmt.toml", "hard_tabs = false\n");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [dependencies]\nvendored = { path = \"vendor/vendored\" }\n\n\
         [lints.clippy]\nall = \"warn\"\n",
    );
    repo.write(
        "src/lib.rs",
        "pub fn two() -> u32 {\n    vendored::two()\n}\n",
    );
    repo.write(
        "vendor/vendored/Cargo.toml",
        "[package]\nname = \"vendored\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    repo.write(
        "vendor/vendored/src/lib.rs",
        "pub fn two() -> u32 {\n    let unused = 1;\n    2\n}\n",
    );
    let locked = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(&repo.path)
        .output()
        .expect("cargo is on the PATH, as `has` found");
    assert!(locked.status.success(), "{}", stderr(&locked));
    repo.commit();
    let check = repo.guardian(&["check"]);
    let report = check_report(&repo);
    assert!(check.status.success(), "{report}");
    assert!(
        report.contains("rust-clippy: pass (0 rule violation(s); the project's own levels)"),
        "{report}"
    );
    assert!(repo.file("target/debug").is_dir(), "{report}");
    assert!(!repo.file(".guardian/rust/target").exists(), "{report}");
}
