//! What the call graph reads of a Rust program's LLVM IR, kept beside the program. A debug
//! build's IR is hundreds of megabytes, nearly all of it types and instructions that the graph
//! never looks at, so reading it again for every run would take longer than the build.
//!
//! rustc writes one file for each codegen unit and names each run's files apart:
//! `demo-<hash>.<unit>.<run>.rcgu.ll`. With incremental builds off the names have no run:
//! `demo-<hash>.demo.<hash>-cgu.<number>.rcgu.ll`. They are deleted once digested, so any
//! that are there are from a build since. A unit that didn't change comes back with the name,
//! size and time it had, and its part of the last digest is used again.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// How rustc ends the name of one codegen unit's IR.
const UNIT_SUFFIX: &str = ".rcgu.ll";
/// The first line of a digest: its format, changed with what it keeps, and the rustc run.
const FORMAT: &str = "; guardian digest 1, run ";
/// The line before each unit's part.
const UNIT: &str = "; unit ";
/// Stack slots below this are too small for any check: half the lowest limit in the rules.
const SLOT_BYTES_MIN: u64 = 512;
/// How a debug declaration starts, up to the stack slot: in LLVM 19 and later, and before.
const DECLARATIONS: [&str; 2] = [
    "#dbg_declare(ptr ",
    "call void @llvm.dbg.declare(metadata ptr ",
];

/// One codegen unit's file.
#[derive(Debug)]
struct Unit {
    path: PathBuf,
    /// Its unit's name, size and time.
    key: String,
    /// When it was written, in nanoseconds since 1970.
    time: u128,
}

/// The digest of the last build of `executable`. None when there is neither a digest nor IR to
/// make one from, or when stopped runs left the IR of several builds and there is no telling
/// which is the last: what is there is deleted, for a new build.
pub fn current(executable: &Path) -> Result<Option<String>, String> {
    assert!(executable.is_absolute(), "cargo gives whole paths");
    let mut name = executable.file_name().ok_or("a nameless file")?.to_owned();
    let mut runs = runs(executable)?;
    name.push(".guardian-ir");
    let kept = executable.with_file_name(name);
    let last = std::fs::read_to_string(&kept).unwrap_or_default();
    let last_run = last
        .lines()
        .next()
        .and_then(|line| line.strip_prefix(FORMAT));
    // A guardian stopped while deleting leaves part of the run it had digested.
    if let Some(digested) = last_run.and_then(|run| runs.remove(run)) {
        delete(&digested)?;
    }
    if runs.is_empty() {
        return Ok(last_run.is_some().then_some(last));
    }
    if runs.len() > 1 {
        for units in runs.values() {
            delete(units)?;
        }
        if kept.is_file() {
            std::fs::remove_file(&kept).map_err(|error| format!("{}: {error}", kept.display()))?;
        }
        return Ok(None);
    }
    let (run, units) = runs.pop_first().expect("one run is left, checked above");
    assert!(last_run != Some(run.as_str()), "that one is deleted above");
    let digest = combine(&run, &units, &last)?;
    // Written whole or not at all: the IR it is made from goes next.
    let partial = kept.with_extension("partial");
    std::fs::write(&partial, &digest)
        .and_then(|()| std::fs::rename(&partial, &kept))
        .map_err(|error| format!("{}: {error}", kept.display()))?;
    delete(&units)?;
    Ok(Some(digest))
}

/// Deletes what an earlier build of `executable` left, before rustc builds it again. Only then
/// are files whose names have no run known to be from one.
pub fn clear(executable: &Path) -> Result<(), String> {
    assert!(executable.is_absolute(), "cargo gives whole paths");
    if !executable.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    for units in runs(executable)?.values() {
        assert!(!units.is_empty(), "a run is known by its files");
        delete(units)?;
    }
    Ok(())
}

/// The IR files beside `executable`, by the rustc run that wrote them.
fn runs(executable: &Path) -> Result<BTreeMap<String, Vec<Unit>>, String> {
    assert!(executable.is_absolute(), "cargo gives whole paths");
    let folder = executable.parent().ok_or("a file in no folder")?;
    let name = executable.file_name().and_then(|name| name.to_str());
    let name = name.ok_or("a program with no readable name")?;
    let fail = |error: std::io::Error| format!("{}: {error}", folder.display());
    let mut runs: BTreeMap<String, Vec<Unit>> = BTreeMap::new();
    let mut unnamed: Vec<Unit> = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let file = entry.file_name();
        let Some((unit, run)) = file.to_str().and_then(|file| unit_and_run(file, name)) else {
            continue;
        };
        let metadata = entry.metadata().map_err(fail)?;
        let modified = metadata.modified().map_err(fail)?;
        let since = modified.duration_since(std::time::UNIX_EPOCH);
        let time = since.map_or(0, |since| since.as_nanos());
        let units = match run {
            Some(run) => runs.entry(run.to_owned()).or_default(),
            None => &mut unnamed,
        };
        units.push(Unit {
            path: entry.path(),
            key: format!("{unit} {} {time}", metadata.len()),
            time,
        });
    }
    // Every run writes over these, so they are one run's, known by when it ended.
    if let Some(last) = unnamed.iter().map(|unit| unit.time).max() {
        runs.insert(format!("at {last}"), unnamed);
    }
    for units in runs.values_mut() {
        assert!(!units.is_empty());
        units.sort_by(|left, right| left.key.cmp(&right.key));
    }
    Ok(runs)
}

fn delete(units: &[Unit]) -> Result<(), String> {
    assert!(!units.is_empty(), "a run is known by its files");
    // The newest last: it names a run whose files don't, if this is stopped partway.
    let mut units: Vec<&Unit> = units.iter().collect();
    units.sort_by_key(|unit| unit.time);
    for unit in units {
        assert!(unit.path.extension().is_some_and(|kind| kind == "ll"));
        std::fs::remove_file(&unit.path)
            .map_err(|error| format!("{}: {error}", unit.path.display()))?;
    }
    Ok(())
}

/// The codegen unit and the run that `file` names, if it is IR of the program `name`.
fn unit_and_run<'a>(file: &'a str, name: &str) -> Option<(&'a str, Option<&'a str>)> {
    assert!(!name.is_empty(), "an empty name starts every file's");
    assert!(!file.contains('/'), "a name, not a path");
    let rest = file.strip_prefix(name)?.strip_prefix('.')?;
    if rest == "ll" {
        return Some(("whole", None));
    }
    let unit = rest.strip_suffix(UNIT_SUFFIX)?;
    if unit.contains("-cgu.") {
        return Some((unit, None));
    }
    Some(match unit.split_once('.') {
        Some((unit, run)) => (unit, Some(run)),
        None => (unit, None),
    })
}

/// The digest of `units`, with the parts of the `last` one whose units are the same.
fn combine(run: &str, units: &[Unit], last: &str) -> Result<String, String> {
    assert!(!run.contains('\n'), "it is one line's end");
    assert!(!units.is_empty(), "a run is known by its files");
    let mut known: HashMap<&str, &str> = HashMap::new();
    if last.starts_with(FORMAT) {
        let separator = format!("\n{UNIT}");
        let parts = last.split(separator.as_str()).skip(1);
        known.extend(parts.filter_map(|part| part.split_once('\n')));
    }
    let mut digest = format!("{FORMAT}{run}");
    for unit in units {
        write!(digest, "\n{UNIT}{}\n", unit.key).expect("writing to a String can't fail");
        if let Some(part) = known.get(unit.key.as_str()) {
            digest.push_str(part);
        } else {
            let text = std::fs::read_to_string(&unit.path);
            let text = text.map_err(|error| format!("{}: {error}", unit.path.display()))?;
            digest_unit(&text, &mut digest);
        }
    }
    assert_eq!(parts(&digest).len(), units.len());
    Ok(digest)
}

/// Each unit's part of a digest, which is IR by itself: metadata is numbered in each unit anew.
pub fn parts(digest: &str) -> Vec<&str> {
    assert!(digest.starts_with(FORMAT));
    let separator = format!("\n{UNIT}");
    let parts: Vec<&str> = digest.split(separator.as_str()).skip(1).collect();
    assert!(!parts.is_empty(), "a digest is of at least one unit");
    parts
}

/// The functions with their direct calls and their large stack slots, and the metadata that
/// gives those their lines and types. Stack bounds (phase 9) will need more: small slots, and
/// where a function's address is used.
fn digest_unit(text: &str, digest: &mut String) {
    let mut wanted: HashSet<&str> = HashSet::new();
    let mut slots: HashSet<&str> = HashSet::new();
    let start = digest.len();
    assert!(!text.starts_with(FORMAT), "it is IR, not a digest");
    let mut keep = |line: &str| {
        digest.push_str(line);
        digest.push('\n');
    };
    for line in text.lines() {
        let inner = line.trim_start();
        if line.starts_with("define ") {
            slots.clear();
            wanted.extend(line.rsplit_once("!dbg !").map(|(_, id)| number(id)));
            keep(line);
        } else if line == "}" {
            keep(line);
        } else if let Some((register, kind)) = inner.split_once(" = alloca [") {
            if number(kind)
                .parse()
                .is_ok_and(|bytes: u64| bytes >= SLOT_BYTES_MIN)
            {
                slots.insert(register);
                keep(line);
            }
        } else if let Some(declared) = DECLARATIONS.iter().find_map(|is| inner.strip_prefix(is)) {
            let (register, rest) = declared.split_once(", ").unwrap_or_default();
            let rest = rest.trim_start_matches("metadata ").trim_start_matches('!');
            if slots.contains(register) {
                wanted.insert(number(rest));
                keep(line);
            }
        } else if is_direct_call(inner) {
            keep(line);
        }
    }
    let metadata = || text.lines().filter(|line| line.starts_with('!'));
    // What is wanted names files and types, which come before or after it.
    let mut named: HashSet<&str> = HashSet::new();
    for line in metadata().filter(|line| wanted.contains(number(&line[1..]))) {
        keep(line);
        for field in ["file: !", "type: !"] {
            named.extend(line.split_once(field).map(|(_, id)| number(id)));
        }
    }
    for line in metadata().filter(|line| named.contains(number(&line[1..]))) {
        if !wanted.contains(number(&line[1..])) {
            keep(line);
        }
    }
    // A crate of constants or re-exports has a unit with no functions, and an empty part.
    assert!(
        digest.len() > start || !text.lines().any(|line| line.starts_with("define ")),
        "every function is kept"
    );
}

/// A call of a function by name, but not of one of LLVM's own.
fn is_direct_call(line: &str) -> bool {
    assert!(!line.starts_with(' '), "the indentation is gone");
    (line.contains("call ") || line.contains("invoke "))
        && line
            .split_once('@')
            .is_some_and(|(_, callee)| !callee.starts_with("llvm."))
}

/// The digits that `text` starts with.
fn number(text: &str) -> &str {
    let end = text.find(|letter: char| !letter.is_ascii_digit());
    &text[..end.unwrap_or(text.len())]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn unit_names_are_read() {
        let read = |file| unit_and_run(file, "demo-1a");
        assert_eq!(
            read("demo-1a.4sje.1n9r.rcgu.ll"),
            Some(("4sje", Some("1n9r")))
        );
        assert_eq!(read("demo-1a.4sje.rcgu.ll"), Some(("4sje", None)));
        assert_eq!(read("demo-1a.ll"), Some(("whole", None)));
        let unnamed = "demo.7edf-cgu.01";
        assert_eq!(
            read("demo-1a.demo.7edf-cgu.01.rcgu.ll"),
            Some((unnamed, None))
        );
        assert_eq!(read("demo-1a.d"), None);
        assert_eq!(read("demo-1ab.4sje.1n9r.rcgu.ll"), None);
    }

    /// Each build's files make a new digest and go; runs that can't be told apart just go.
    #[test]
    fn only_the_last_run_is_read() {
        let folder = std::env::temp_dir().join(format!("guardian-units-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("the temp folder is writable");
        let executable = folder.join("demo-1a");
        let write = |name: &str, function: &str| {
            let text = format!("define void @{function}() {{\n}}\n");
            fs::write(folder.join(name), text).expect("it is writable");
        };
        let found = || current(&executable).expect("the folder is readable");
        assert_eq!(found(), None);
        write("demo-1a.a.one.rcgu.ll", "first");
        write("demo-1a.b.one.rcgu.ll", "second");
        let digest = found().expect("one run was there");
        assert_eq!(parts(&digest).len(), 2);
        assert!(!folder.join("demo-1a.a.one.rcgu.ll").exists());
        assert_eq!(found(), Some(digest), "nothing was built in between");
        write("demo-1a.b.one.rcgu.ll", "left");
        write("demo-1a.a.two.rcgu.ll", "third");
        let next = found().expect("the run it had read is passed over");
        assert_eq!(parts(&next).len(), 1);
        assert!(next.contains("@third"));
        write("demo-1a.a.three.rcgu.ll", "fourth");
        write("demo-1a.a.four.rcgu.ll", "fifth");
        assert_eq!(found(), None, "either could be the last");
        assert_eq!(found(), None, "and nothing is left");
        fs::remove_dir_all(&folder).expect("it was made above");
    }

    /// With incremental builds off, all the units are one run's, and an old one's go first.
    #[test]
    fn units_with_no_run_are_read_together() {
        let folder = std::env::temp_dir().join(format!("guardian-unnamed-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("the temp folder is writable");
        let executable = folder.join("demo-1a");
        let write = |unit: u32, function: &str| {
            let name = format!("demo-1a.demo.7edf-cgu.{unit}.rcgu.ll");
            let text = format!("define void @{function}() {{\n}}\n");
            fs::write(folder.join(name), text).expect("it is writable");
        };
        write(0, "first");
        write(1, "second");
        write(2, "third");
        let digest = current(&executable).expect("the folder is readable");
        assert_eq!(parts(&digest.expect("one run was there")).len(), 3);
        write(2, "stale");
        assert_eq!(clear(&executable), Ok(()));
        write(0, "fourth");
        let next = current(&executable).expect("the folder is readable");
        let next = next.expect("one run was there");
        assert_eq!(parts(&next).len(), 1);
        assert!(next.contains("@fourth"));
        fs::remove_dir_all(&folder).expect("it was made above");
    }

    /// A unit with no functions has an empty part, which is used again like any other.
    #[test]
    fn a_unit_without_functions_is_an_empty_part() {
        let folder = std::env::temp_dir().join(format!("guardian-empty-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("the temp folder is writable");
        let executable = folder.join("demo-1a");
        let write = |name: &str, text: &str| {
            fs::write(folder.join(name), text).expect("it is writable");
        };
        write("demo-1a.a.one.rcgu.ll", "@LIMIT = constant i32 7\n");
        write("demo-1a.b.one.rcgu.ll", "define void @kept() {\n}\n");
        let digest = current(&executable).expect("the folder is readable");
        let digest = digest.expect("one run was there");
        let found = parts(&digest);
        assert_eq!(found.len(), 2);
        assert!(!found[0].contains("LIMIT"));
        assert!(!found[0].contains("define"));
        assert!(found[1].contains("@kept"));
        fs::remove_dir_all(&folder).expect("it was made above");
    }

    /// What is kept gives the same functions, calls, lines and arrays as the whole.
    #[test]
    fn a_digest_keeps_what_is_read() {
        let text = r#"%T = type { i8 }
define void @a() !dbg !1 {
  %big = alloca [2048 x i8], align 1
  %small = alloca [8 x i8], align 1
    #dbg_declare(ptr %big, !4, !DIExpression(), !9)
    #dbg_declare(ptr %small, !5, !DIExpression(), !9)
  store i8 0, ptr %big
  call void @b(), !dbg !9
  call void @llvm.memset(ptr %big)
}
!1 = distinct !DISubprogram(name: "a", file: !2, line: 3)
!2 = !DIFile(filename: "a.rs", directory: "/x")
!4 = !DILocalVariable(name: "big", file: !2, line: 4, type: !6)
!5 = !DILocalVariable(name: "small", file: !2, line: 5, type: !7)
!6 = !DICompositeType(tag: DW_TAG_array_type)
!7 = !DIBasicType()
"#;
        let mut digest = String::new();
        digest_unit(text, &mut digest);
        for kept in [
            "@a()",
            "%big = alloca",
            "%big, !4",
            "@b()",
            "!1 =",
            "!2 =",
            "!4 =",
            "!6 =",
        ] {
            assert!(digest.contains(kept), "{kept} in {digest}");
        }
        for dropped in ["%small", "store", "llvm.memset", "!5 =", "!7 ="] {
            assert!(!digest.contains(dropped), "{dropped} in {digest}");
        }
    }
}
