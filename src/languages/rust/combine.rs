//! Many mutants in one build, for Rust's mutation testing: each file is written with every
//! mutant it can hold behind a switch, `crate::guardian_mutant::on(N)`, which is true only for
//! the mutant that `VARIABLE` names. So one build tests them all, each by a run of the tests.
//!
//! Each mutant has a site of one of three shapes, and keeps its operands where they were, so
//! that each is evaluated once and in its order:
//!
//! - an operator: `a < b` becomes `(match (&(a), &(b)) { (l, r) => if on(N) { *l <= *r } else
//!   { *l < *r } })`. Comparisons borrow their operands, as the operators do; `+` and `-` take
//!   them by value. `a && b` keeps `b` lazy: `(match ((a), on(N)) { (l, s) => if l == s { s }
//!   else { (b) } })` is `a && b` when `s` is false and `a || b` when it is true.
//! - a literal: `0` becomes `(if on(N) { 1 } else { 0 })`.
//! - a function's body: `if on(N) { return true; }` goes first in it.
//!
//! A `match` keeps the operands' temporaries alive for the whole expression, as the operator
//! did; a `let` wouldn't. Some places can't hold a switch, and their mutants are built one at a
//! time: what the compiler works out (`const fn`, constants, statics, array lengths, enum
//! values, const generics), patterns, and an `&&` or `||` with a `let` in it.
//!
//! With `REACH` set to a file, each switch reached for the first time writes its number there,
//! so the tests that reach each mutant can be told from those that don't.
//!
//! Where each mutant can sit is `mutants::sites`, found on syn's tree. The expansion is a list
//! of edits, each an insertion or a replacement at one place in the file, applied in one pass:
//! sites nest, but no walk of the nesting is needed.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

pub use super::mutants::Site;
use crate::mutate::{Kind, Mutant};
use std::collections::BTreeMap;

/// The variable that chooses the mutant. Zero, or none, chooses none.
pub const VARIABLE: &str = "GUARDIAN_RUST_MUTANT";
/// The variable that names the file where the switches reached are written.
pub const REACH: &str = "GUARDIAN_RUST_REACH";
/// The module that holds the switch, at each crate's root.
const MODULE: &str = "guardian_mutant";

/// One mutant to compile in: its number, what it changes, and where it sits.
#[derive(Debug, Clone)]
pub struct Choice<'a> {
    pub number: u32,
    pub mutant: &'a Mutant,
    pub site: Site,
}

/// A file with its mutants behind switches, and where each mutant's text is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expanded {
    pub text: String,
    /// Each mutant's number, with the byte range of its site in `text`.
    pub ranges: Vec<(u32, usize, usize)>,
}

impl Expanded {
    /// The mutant whose site holds the byte at `at`: the innermost, as an error there is most
    /// likely its own.
    pub fn blame(&self, at: usize) -> Option<u32> {
        let holding = self.ranges.iter();
        let holding = holding.filter(|&&(_, start, end)| start <= at && at < end);
        let &(number, start, end) = holding.min_by_key(|&&(_, start, end)| end - start)?;
        assert!(start <= at, "the site starts at or before the byte");
        assert!(at < end, "and ends after it");
        Some(number)
    }
}

/// What an edit does at its place.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    /// Writes text, and marks where a site starts in the result.
    Open(String, u32),
    /// Writes text, and marks where a site ends.
    Close(String, u32),
    /// Writes text in place of the original's up to `end`.
    Replace(String, usize),
}

/// An edit at a place in the original text. At one place, the sites that end there close
/// first, innermost first; then those that start there open, outermost first; then the token
/// there is replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    at: usize,
    /// Orders the edits at one place.
    order: (u8, i64),
    action: Action,
}

/// The text with each chosen mutant behind its switch.
pub fn expand(text: &str, chosen: &[Choice<'_>]) -> Expanded {
    let edits = chosen.iter().flat_map(|choice| edits_of(text, choice));
    let mut edits: Vec<Edit> = edits.collect();
    edits.sort_by_key(|edit| (edit.at, edit.order));
    let mut out = String::with_capacity(text.len() * 2);
    let mut starts: BTreeMap<u32, usize> = BTreeMap::new();
    let mut ranges = Vec::with_capacity(chosen.len());
    let mut copied = 0;
    for edit in edits {
        assert!(
            edit.at >= copied,
            "replacements don't overlap the edits after them"
        );
        out.push_str(&text[copied..edit.at]);
        copied = edit.at;
        match edit.action {
            Action::Open(inserted, number) => {
                starts.insert(number, out.len());
                out.push_str(&inserted);
            }
            Action::Close(inserted, number) => {
                out.push_str(&inserted);
                let start = starts.get(&number).copied().unwrap_or(0);
                ranges.push((number, start, out.len()));
            }
            Action::Replace(inserted, end) => {
                out.push_str(&inserted);
                copied = end;
            }
        }
    }
    out.push_str(&text[copied..]);
    assert_eq!(ranges.len(), chosen.len(), "each site closes");
    assert!(out.len() >= text.len(), "every edit adds to the text");
    Expanded { text: out, ranges }
}

/// The call that is true for this mutant.
fn switch(number: u32) -> String {
    format!("crate::{MODULE}::on({number})")
}

/// The edits that put one mutant behind its switch.
fn edits_of(text: &str, choice: &Choice<'_>) -> Vec<Edit> {
    let (mutant, number) = (choice.mutant, choice.number);
    let (start, end) = (mutant.start, mutant.end);
    assert!(start < end, "a mutant changes some text");
    assert!(end <= text.len(), "in this file");
    let on = switch(number);
    let size = i64::try_from(end - start).unwrap_or(i64::MAX);
    let open = |at: usize, inserted: String, width: i64| Edit {
        at,
        order: (1, -width),
        action: Action::Open(inserted, number),
    };
    let close = |at: usize, inserted: String, width: i64| Edit {
        at,
        order: (0, width),
        action: Action::Close(inserted, number),
    };
    let replace = |inserted: String| Edit {
        at: start,
        order: (2, 0),
        action: Action::Replace(inserted, end),
    };
    match choice.site {
        Site::Literal => {
            let (original, replacement) = (&mutant.original, &mutant.replacement);
            let inserted = format!("(if {on} {{ {replacement} }} else {{ {original} }})");
            vec![
                open(start, String::new(), size),
                replace(inserted),
                close(end, String::new(), size),
            ]
        }
        Site::Body => {
            let returned = match mutant.replacement.as_str() {
                "{ true }" => "return true;",
                "{ false }" => "return false;",
                _ => "return;",
            };
            let inserted = format!(" if {on} {{ {returned} }}");
            vec![
                open(start + 1, inserted, size),
                close(end, String::new(), size),
            ]
        }
        Site::Operator { whole, .. } => {
            assert!(whole.0 < start, "the left operand comes first");
            let width = i64::try_from(whole.1 - whole.0).unwrap_or(i64::MAX);
            let (before, between, after) = operator_pieces(mutant, &on);
            vec![
                open(whole.0, before, width),
                replace(between),
                close(whole.1, after, width),
            ]
        }
    }
}

/// What goes before the left operand, between the operands in place of the operator, and
/// after the right operand.
fn operator_pieces(mutant: &Mutant, on: &str) -> (String, String, String) {
    let (original, replacement) = (mutant.original.as_str(), mutant.replacement.as_str());
    assert_ne!(original, replacement, "a mutant changes its operator");
    assert!(on.starts_with("crate::"), "the switch is the crate's own");
    let (l, r) = ("guardian_l", "guardian_r");
    let chosen = |left: &str, right: &str| {
        let mutated = format!("{left} {replacement} {right}");
        let unchanged = format!("{left} {original} {right}");
        format!(")) {{ ({l}, {r}) => if {on} {{ {mutated} }} else {{ {unchanged} }} }})")
    };
    match mutant.kind {
        Kind::Logic => {
            // `&&` when the switch's value is false, `||` when it is true.
            let switched = if original == "&&" {
                on.to_owned()
            } else {
                format!("!{on}")
            };
            let pick = format!("if {l} == guardian_s {{ guardian_s }} else {{ (");
            (
                "(match ((".to_owned(),
                format!("), {switched}) {{ ({l}, guardian_s) => {pick}"),
                ") } })".to_owned(),
            )
        }
        Kind::Arithmetic => ("(match ((".to_owned(), "), (".to_owned(), chosen(l, r)),
        // Comparisons. The rest are Zig's kinds, which have no site here.
        Kind::Comparison
        | Kind::Equality
        | Kind::Constant
        | Kind::Negation
        | Kind::Condition
        | Kind::Statement
        | Kind::DefaultReturn
        | Kind::Unreachable
        | Kind::Errdefer
        | Kind::Boundary
        | Kind::RangeEnd
        | Kind::Prong => (
            "(match (&(".to_owned(),
            "), &(".to_owned(),
            chosen(&format!("*{l}"), &format!("*{r}")),
        ),
    }
}

/// The module that each crate root gets, with room to note the switches up to `highest` as
/// reached.
pub fn module(highest: u32) -> String {
    assert!(highest > 0, "a build with no mutant needs no switch");
    let slots = highest.checked_add(1).expect("fewer than 2^32 mutants");
    format!(
        "
#[doc(hidden)]
pub mod {MODULE} {{
    use std::io::Write as _;
    use std::sync::atomic::{{AtomicBool, Ordering}};

    static SEEN: [AtomicBool; {slots}] = [const {{ AtomicBool::new(false) }}; {slots}];

    struct Chosen {{
        number: u32,
        reach: Option<std::path::PathBuf>,
    }}

    fn chosen() -> &'static Chosen {{
        static CHOSEN: std::sync::OnceLock<Chosen> = std::sync::OnceLock::new();
        CHOSEN.get_or_init(|| Chosen {{
            number: std::env::var(\"{VARIABLE}\")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            reach: std::env::var_os(\"{REACH}\").map(std::path::PathBuf::from),
        }})
    }}

    pub fn on(number: u32) -> bool {{
        let chosen = chosen();
        if let Some(path) = &chosen.reach {{
            let seen = usize::try_from(number).ok().and_then(|index| SEEN.get(index));
            if seen.is_some_and(|seen| !seen.swap(true, Ordering::Relaxed)) {{
                let file = std::fs::OpenOptions::new().append(true).create(true).open(path);
                if let Ok(mut file) = file {{
                    let _ = writeln!(file, \"{{number}}\");
                }}
            }}
        }}
        chosen.number == number
    }}
}}
"
    )
}

/// The numbers a run wrote to its `REACH` file.
pub fn reached(text: &str) -> std::collections::BTreeSet<u32> {
    let numbers = text.lines().filter_map(|line| line.trim().parse().ok());
    let reached: std::collections::BTreeSet<u32> = numbers.collect();
    assert!(!reached.contains(&0), "no mutant is numbered 0");
    reached
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::rust::mutants;

    /// Each mutant of `text` that has a site, numbered from 1.
    fn chosen<'a>(text: &str, found: &'a [Mutant]) -> Vec<Choice<'a>> {
        let sites = mutants::sites(text).expect("the text parses");
        let with_sites = found
            .iter()
            .filter_map(|mutant| Some((mutant, *sites.get(&(mutant.start, mutant.end))?)));
        with_sites
            .zip(1..)
            .map(|((mutant, site), number)| Choice {
                number,
                mutant,
                site,
            })
            .collect()
    }

    /// Patterns, types, array lengths, constants, `const fn` and tests hold no switch; an
    /// expression, a body and a `let` chain's comparison do.
    #[test]
    fn only_runtime_code_has_sites() {
        let text = "\
fn f(a: u8, v: Option<u8>) -> bool {
    let x: [u8; 1] = [0; 1];
    if let Some(1) = v && a < 1 { return true; }
    matches!(a, 0) || a == 1
}
const N: u8 = 1 + 1;
const fn g(a: u8) -> u8 { a + 1 }
enum E { A = 0 }
#[cfg(test)]
mod tests { fn t() -> bool { 1 == 0 } }
";
        let found = mutants::sites(text).expect("the text parses");
        let mut shapes: Vec<&str> = found
            .iter()
            .map(|(&(start, end), _)| &text[start..end])
            .collect();
        shapes.sort_unstable();
        // The body, `[0; 1]`'s value, `<` and its `1`, `||`, `==` and its `1`.
        assert_eq!(found.len(), 7, "{shapes:?}");
        for shape in ["<", "||", "=="] {
            assert!(shapes.contains(&shape), "{shapes:?}");
        }
        assert!(!shapes.contains(&"&&"), "a `let` chain's `&&` can't move");
        assert!(
            !shapes.contains(&"+"),
            "constants and `const fn` are the compiler's"
        );
    }

    /// Every shape expands, each mutant's site is found again in the result, and nested sites
    /// close inside their parents.
    #[test]
    fn nested_sites_expand_in_one_pass() {
        let text = "fn f(a: u8, b: u8) -> bool { a + 1 < b && b == 0 }\n";
        let found = mutants::mutants("src/lib.rs", text);
        let chosen = chosen(text, &found);
        assert_eq!(chosen.len(), found.len(), "every mutant here has a site");
        let expanded = expand(text, &chosen);
        assert_eq!(expanded.ranges.len(), chosen.len());
        for choice in &chosen {
            assert!(
                expanded.text.contains(&switch(choice.number)),
                "{}",
                expanded.text
            );
        }
        let range = |number: u32| {
            let known = expanded.ranges.iter().find(|range| range.0 == number);
            known
                .map(|&(_, start, end)| (start, end))
                .expect("each mutant has a range")
        };
        let of = |original: &str| {
            let choice = chosen
                .iter()
                .find(|choice| choice.mutant.original == original);
            choice.expect("the mutant is there").number
        };
        let (plus, less, and) = (range(of("+")), range(of("<")), range(of("&&")));
        assert!(less.0 <= plus.0, "`+` is inside `<`");
        assert!(plus.1 <= less.1, "`+` is inside `<`");
        assert!(and.0 <= less.0, "`<` is inside `&&`");
        assert!(less.1 <= and.1, "`<` is inside `&&`");
        assert_eq!(expanded.blame(plus.0 + 1), Some(of("+")));
        assert!(syn::parse_file(&expanded.text).is_ok(), "{}", expanded.text);
    }

    /// Compiles `source` as a program in `dir`, and gives a way to run it as each mutant.
    fn compiled(dir: &crate::testing::TempDir, source: &str) -> impl Fn(u32) -> Option<i32> {
        dir.write("main.rs", source);
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2024", "-o", "program", "main.rs"])
            .current_dir(dir.path())
            .output()
            .expect("rustc runs");
        let errors = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{errors}\n{source}");
        let folder = dir.path().to_path_buf();
        move |number: u32| {
            let mut command = std::process::Command::new(folder.join("program"));
            command.env(VARIABLE, number.to_string());
            command.env(REACH, folder.join("reach"));
            command.status().expect("it runs").code()
        }
    }

    /// The expanded file compiles and runs as the original with no mutant chosen, and as each
    /// mutant with its number.
    #[test]
    fn the_switch_chooses_each_mutant() {
        let text = "\
pub fn f(a: u64, s: &str) -> bool {
    let n: u8 = 2 + 2;
    let named = String::from(\"a\").as_str() == s;
    n > 0 && named || a < 10
}
pub fn check(a: u64) { if a == 7 { panic!() } }
fn main() {
    check(3);
    std::process::exit(i32::from(f(3, \"a\")));
}
";
        let found = mutants::mutants("src/lib.rs", text);
        let chosen = chosen(text, &found);
        let mut source = expand(text, &chosen).text;
        source.push_str(&module(u32::try_from(chosen.len()).expect("few mutants")));
        let dir = crate::testing::TempDir::new("combine");
        let run = compiled(&dir, &source);
        assert_eq!(run(0), Some(1), "unchanged, `f` is true");
        let reach = std::fs::read_to_string(dir.path().join("reach")).unwrap_or_default();
        assert!(
            !reached(&reach).is_empty(),
            "the unchanged run notes what it reached"
        );
        let replaced = |replacement: &str| {
            let choice = chosen
                .iter()
                .find(|choice| choice.mutant.replacement == replacement);
            choice.expect("the body's mutant is there").number
        };
        let numbered = |original: &str, replacement: &str| {
            let choice = chosen.iter().find(|choice| {
                choice.mutant.original == original && choice.mutant.replacement == replacement
            });
            choice.expect("the mutant is there").number
        };
        assert_eq!(run(numbered("==", "!=")), Some(1), "`a < 10` holds anyway");
        assert_eq!(
            run(numbered("<", "<=")),
            Some(1),
            "3 is below 10 either way"
        );
        assert_eq!(run(numbered("||", "&&")), Some(1), "both sides are true");
        assert_eq!(run(replaced("{ false }")), Some(0), "`f` returns false");
        let empty = chosen
            .iter()
            .find(|choice| choice.mutant.replacement == "{}");
        assert!(empty.is_some(), "`check`'s body can be emptied");
    }
}
