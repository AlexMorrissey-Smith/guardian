//! One test per error-handling check: it fires on the pattern, and stays quiet on the fix.

use crate::lint::{Check, lint_source};

fn fires(source: &str, check: Check) -> bool {
    let findings = lint_source(source, false).expect("fixtures parse");
    findings.iter().any(|finding| finding.check == check)
}

#[test]
fn r7_an_empty_err_arm_drops_the_error() {
    assert!(fires(
        "fn f() { match g() { Ok(x) => h(x), Err(_) => {} } }",
        Check::R7
    ));
    assert!(fires(
        "fn f() { match g() { Ok(x) => h(x), Err(e) => () } }",
        Check::R7
    ));
    assert!(!fires(
        "fn f() { match g() { Ok(x) => h(x), Err(e) => log(e) } }",
        Check::R7
    ));
}

#[test]
fn s16_err_wildcard_handles_every_error_alike() {
    assert!(fires(
        "fn f() { match g() { Ok(x) => h(x), Err(_) => retry() } }",
        Check::S16
    ));
    assert!(!fires(
        "fn f() { match g() { Ok(x) => h(x), Err(e) => report(e) } }",
        Check::S16
    ));
    let named = "fn f() { match g() { Ok(x) => h(x), Err(E::Busy) => retry(), \
                 Err(E::Gone) => stop() } }";
    assert!(!fires(named, Check::S16));
}

#[test]
fn s17_an_error_variant_nothing_constructs() {
    let unused = "enum ParseError { Empty, TooLong }\n\
                  fn parse(s: &str) -> Result<(), ParseError> { Err(ParseError::Empty) }";
    assert!(fires(unused, Check::S17));
    let used = "enum ParseError { Empty, TooLong { length: u32 } }\n\
                fn parse(n: u32) -> Result<(), ParseError> {\n\
                if n == 0 { return Err(ParseError::Empty); }\n\
                Err(ParseError::TooLong { length: n }) }";
    assert!(!fires(used, Check::S17));
    // Matching a variant isn't constructing it.
    let matched_only = "enum ParseError { Empty }\n\
                        fn f(e: ParseError) { match e { ParseError::Empty => {} } }";
    assert!(fires(matched_only, Check::S17));
    // Only enums named `*Error` count.
    assert!(!fires("enum Mode { Fast }", Check::S17));
}

#[test]
fn s18_a_question_mark_after_self_changed() {
    let after = "impl Q { fn f(&mut self, s: &str) -> Result<(), E> {\n\
                 self.count += 1;\n let x = parse(s)?;\n Ok(()) } }";
    assert!(fires(after, Check::S18));
    let pushed = "impl Q { fn f(&mut self, s: &str) -> Result<(), E> {\n\
                  self.items.push(1);\n parse(s)?;\n Ok(()) } }";
    assert!(fires(pushed, Check::S18));
    let before = "impl Q { fn f(&mut self, s: &str) -> Result<(), E> {\n\
                  let x = parse(s)?;\n self.count += x;\n Ok(()) } }";
    assert!(!fires(before, Check::S18));
    // The argument fails before the push happens.
    let inside = "impl Q { fn f(&mut self, s: &str) -> Result<(), E> {\n\
                  self.items.push(parse(s)?);\n Ok(()) } }";
    assert!(!fires(inside, Check::S18));
    // A local changing isn't `self` changing.
    let local = "fn f(s: &str) -> Result<(), E> { let mut n = 0; n += 1; parse(s)?; Ok(()) }";
    assert!(!fires(local, Check::S18));
}
