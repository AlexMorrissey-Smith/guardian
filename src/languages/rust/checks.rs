//! The Rust checks guardian makes from syntax, on `syn`'s tree: one file in, findings out.
//! Clippy covers what needs types. R11, R20 and exception comments are the checks every
//! language shares, in `languages`.
//!
//! What they can't see: calls across files, calls through traits or closures, loops bounded by
//! a variable, and whether an assertion is meaningful. Code review covers those.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::expressions::has_proof_comment;
use super::visitor::{CallSite, FunctionSummary, Visitor};
use proc_macro2::Span;
use std::collections::{BTreeMap, BTreeSet};
use syn::visit::Visit;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Check {
    R1,
    R2,
    R3,
    R4,
    R5,
    R6,
    R7,
    R8,
    R9,
    /// An `#[expect]` whose reason doesn't name the rule it waives, an `#[ignore]` with no
    /// reason, and a test that expects nothing.
    R10,
    R12,
    /// R5's per-file assertion density: about the file, not a line.
    R5File,
    S1,
    S2,
    S3,
    S4,
    S6,
    S7,
    S8,
    S9,
    S10,
    S16,
    S17,
    S18,
    S26,
    S28,
    S29,
}

impl Check {
    pub fn id(self) -> &'static str {
        match self {
            Check::R1 => "R1",
            Check::R2 => "R2",
            Check::R3 => "R3",
            Check::R4 => "R4",
            Check::R5 | Check::R5File => "R5",
            Check::R6 => "R6",
            Check::R7 => "R7",
            Check::R8 => "R8",
            Check::R9 => "R9",
            Check::R10 => "R10",
            Check::R12 => "R12",
            Check::S1 => "S1",
            Check::S2 => "S2",
            Check::S3 => "S3",
            Check::S4 => "S4",
            Check::S6 => "S6",
            Check::S7 => "S7",
            Check::S8 => "S8",
            Check::S9 => "S9",
            Check::S10 => "S10",
            Check::S16 => "S16",
            Check::S17 => "S17",
            Check::S18 => "S18",
            Check::S26 => "S26",
            Check::S28 => "S28",
            Check::S29 => "S29",
        }
    }
}

/// Where a finding is, as editors show it: both 1-based, the column in characters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub line: u32,
    pub column: u32,
}

impl Place {
    /// Where a finding about the file as a whole is shown.
    const FIRST: Place = Place { line: 1, column: 1 };
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub place: Place,
    pub check: Check,
    pub message: String,
}

/// The limits and setup names the checks use, from the registry.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub function_lines_max: u32,
    pub function_lines_near: u32,
    pub function_lines_trivial: u32,
    pub assertions_per_function_min: u32,
    pub proof_words_min: usize,
    /// Function-name prefixes that mark setup, which may allocate (R3); `main` too.
    pub setup_prefixes: Vec<String>,
}

/// Every finding in one parsed file from its syntax.
pub fn check(
    file: &syn::File,
    source: &str,
    is_test_file: bool,
    settings: &Settings,
) -> Vec<crate::finding::Finding> {
    let mut visitor = Visitor::new(file, is_test_file, settings.clone());
    visitor.visit_file(file);
    let seen = visitor.finish();

    let mut findings = seen.findings;
    findings.extend(recursion_findings(&seen.calls));
    findings.extend(super::errors::error_findings(file));
    findings.extend(super::tested::findings(file, is_test_file));
    let lines: Vec<&str> = source.lines().collect();
    findings.extend(assertion_findings(&seen.functions, &lines, settings));
    for &place in &seen.unproven_unreachable {
        if !has_proof_comment(&lines, place.line, settings.proof_words_min) {
            let words = settings.proof_words_min;
            let message =
                format!("`unreachable!` needs a proof: a message or comment of {words}+ words");
            findings.push(Finding {
                place,
                check: Check::R7,
                message,
            });
        }
    }
    findings.extend(loop_findings(&seen.unclear_loops, &lines));
    let spans: Vec<(u32, u32)> = seen
        .functions
        .iter()
        .map(|function| {
            let first = function.place.line;
            (first, first + function.line_count - 1)
        })
        .collect();
    findings
        .into_iter()
        .map(|finding| convert(finding, &spans, lines.len()))
        .collect()
}

/// A finding in guardian's form. A finding about a whole function spans it, so `--changed`
/// counts it when any of the function's lines changed.
fn convert(finding: Finding, spans: &[(u32, u32)], line_count: usize) -> crate::finding::Finding {
    let size = |number: u32| usize::try_from(number).expect("a u32 fits in usize");
    let (line, column) = (size(finding.place.line), size(finding.place.column));
    let mut converted =
        crate::finding::Finding::at(finding.check.id(), line, column, finding.message);
    match finding.check {
        Check::R5File => {
            converted.whole_file = true;
            converted.line_last = line_count.max(1);
        }
        Check::R1 | Check::R4 | Check::S1 | Check::S2 => {
            if let Some(&(_, last)) = spans
                .iter()
                .find(|&&(first, _)| first == finding.place.line)
            {
                converted.line_last = size(last);
            }
        }
        // Findings about a line: they cover that line only.
        Check::R2
        | Check::R10
        | Check::R3
        | Check::R5
        | Check::R6
        | Check::R7
        | Check::R8
        | Check::R9
        | Check::R12
        | Check::S3
        | Check::S4
        | Check::S6
        | Check::S7
        | Check::S8
        | Check::S9
        | Check::S10
        | Check::S16
        | Check::S17
        | Check::S18
        | Check::S26
        | Check::S28
        | Check::S29 => {}
    }
    converted
}

/// Where a span starts. proc-macro2 reports line 0 when it doesn't track locations, as when
/// built with `--cfg fuzzing` (cargo-fuzz): that counts as line 1, so a fuzz run exercises
/// every check instead of stopping at the first finding.
pub fn place_of(span: Span) -> Place {
    let start = span.start();
    let number =
        |at: usize| u32::try_from(at).expect("source has fewer than 2^32 lines or columns");
    Place {
        line: number(start.line).max(1),
        column: number(start.column + 1),
    }
}

/// S26: the loops with no comment, and no assertion on the line above, to say what ends them.
fn loop_findings(loops: &[Place], lines: &[&str]) -> Vec<Finding> {
    let is_asserted = |place: &Place| {
        let above = usize::try_from(place.line).expect("a u32 fits in usize");
        let above = above.checked_sub(2).and_then(|index| lines.get(index));
        above.is_some_and(|line| line.trim_start().starts_with("assert"))
    };
    loops
        .iter()
        .filter(|place| !is_asserted(place) && !has_proof_comment(lines, place.line, 1))
        .map(|&place| Finding {
            place,
            check: Check::S26,
            message: "nothing here says what bounds this `while`".to_owned(),
        })
        .collect()
}

/// R1: a function that can reach itself through calls in this file.
fn recursion_findings(calls: &BTreeMap<String, CallSite>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (name, site) in calls {
        if reaches(calls, name) {
            findings.push(Finding {
                place: site.place,
                check: Check::R1,
                message: format!("`{name}` is recursive, directly or through calls in this file"),
            });
        }
    }
    findings
}

/// Whether `target` can reach itself. Each function is pushed at most once, so the walk takes
/// at most one pass per function, plus one to find the stack empty.
fn reaches(calls: &BTreeMap<String, CallSite>, target: &str) -> bool {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut stack: Vec<&str> = vec![target];
    for _ in 0..=calls.len() {
        let Some(name) = stack.pop() else {
            return false;
        };
        let Some(site) = calls.get(name) else {
            continue;
        };
        for callee in &site.callees {
            if callee == target {
                return true;
            }
            if calls.contains_key(callee) && seen.insert(callee) {
                stack.push(callee);
            }
        }
    }
    unreachable!("each function is pushed at most once");
}

/// Whether a function has more lines than these, without blank lines and comments.
fn is_longer_than(function: &FunctionSummary, lines: &[&str], limit: u32) -> bool {
    let size = |number: u32| usize::try_from(number).expect("a u32 fits in usize");
    let first = size(function.place.line) - 1;
    let last = lines.len().min(first + size(function.line_count));
    assert!(first <= last, "a function is in its file");
    let of_code = lines[first..last].iter().filter(|line| {
        let line = line.trim_start();
        !line.is_empty() && !line.starts_with("//")
    });
    of_code.count() > size(limit)
}

/// R5 per file, and S2 per function. Tests, benchmarks and trivial functions don't count.
fn assertion_findings(
    functions: &[FunctionSummary],
    lines: &[&str],
    settings: &Settings,
) -> Vec<Finding> {
    let trivial = settings.function_lines_trivial;
    let counted: Vec<&FunctionSummary> = functions
        .iter()
        .filter(|function| !function.is_test && is_longer_than(function, lines, trivial))
        .collect();
    let mut findings: Vec<Finding> = counted
        .iter()
        .filter(|function| function.assertion_count == 0)
        .map(|function| Finding {
            place: function.place,
            check: Check::S2,
            message: "function has no assertions".to_owned(),
        })
        .collect();
    let function_count = u32::try_from(counted.len()).expect("fewer than 2^32 functions");
    let assertion_count: u32 = counted
        .iter()
        .map(|function| function.assertion_count)
        .sum();
    let minimum = settings.assertions_per_function_min;
    if assertion_count < function_count * minimum {
        let message = format!(
            "{assertion_count} assertions in {function_count} functions; \
             the minimum is {minimum} per function"
        );
        findings.push(Finding {
            place: Place::FIRST,
            check: Check::R5File,
            message,
        });
    }
    findings
}
