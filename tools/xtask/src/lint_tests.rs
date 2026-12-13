//! One test per check: it fires on the pattern, and stays quiet on the fix.
//!
//! R20 exception: the fixtures contain the comment markers that R20 looks for.

use super::{Check, lint_source};

fn checks(source: &str) -> Vec<(u32, Check)> {
    let findings = lint_source(source, false).expect("fixtures parse");
    findings
        .into_iter()
        .map(|finding| (finding.line, finding.check))
        .collect()
}

fn fires(source: &str, check: Check) -> bool {
    checks(source).iter().any(|(_, found)| *found == check)
}

#[test]
fn r1_recursion_direct_and_through_another_function() {
    assert!(fires("fn a() { a(); }", Check::R1));
    assert!(fires("fn a() { b(); }\nfn b() { a(); }", Check::R1));
    assert!(fires(
        "struct S;\nimpl S { fn a(&self) { self.a(); } }",
        Check::R1
    ));
    assert!(!fires("fn a() { b(); }\nfn b() {}", Check::R1));
    assert!(fires(
        "struct S;\nimpl S { fn a() { Self::a(); } }",
        Check::R1
    ));
    assert!(fires("struct S;\nimpl S { fn a() { S::a(); } }", Check::R1));
    // Methods of different types that share a name are different functions.
    let wrapper = "struct Outer { inner: Inner }\nstruct Inner;\n\
                   impl Outer { fn len(&self) -> u8 { self.inner.len() } }\n\
                   impl Inner { fn len(&self) -> u8 { 0 } }";
    assert!(!fires(wrapper, Check::R1));
    let delegate = "struct A;\nstruct B;\n\
                    impl A { fn run(&self) { B::run(); } }\n\
                    impl B { fn run() {} }";
    assert!(!fires(delegate, Check::R1));
    // The old name-only call graph joined these into a cycle: f -> g -> f.
    let crossed = "struct A;\nstruct B;\n\
                   impl A { fn f(&self) { self.g(); } fn g(&self) {} }\n\
                   impl B { fn g(&self) { self.f(); } fn f(&self) {} }";
    assert!(!fires(crossed, Check::R1));
    // So are free functions in different modules.
    assert!(!fires(
        "mod a { pub fn f() { super::b::f(); } }\nmod b { pub fn f() {} }",
        Check::R1
    ));
    assert!(fires(
        "mod a { fn f() { g(); }\n fn g() { f(); } }",
        Check::R1
    ));
    // A call through a path is another module's function, not this one.
    assert!(!fires("fn visit() { syn::visit::visit(); }", Check::R1));
}

#[test]
fn r1_recursive_types() {
    assert!(fires("struct Node { next: Option<Box<Node>> }", Check::R1));
    assert!(fires("enum Tree { Leaf, Branch(Box<Self>) }", Check::R1));
    assert!(!fires("struct Node { next: Option<u16> }", Check::R1));
}

#[test]
fn r2_unbounded_loops_iterators_and_channels() {
    assert!(fires("fn f() { loop {} }", Check::R2));
    assert!(fires("fn f() { while true {} }", Check::R2));
    assert!(fires("fn f() { for i in 0.. { g(i); } }", Check::R2));
    assert!(fires("fn f() { let s = std::iter::repeat(1); }", Check::R2));
    assert!(fires(
        "fn f() { let c = std::sync::mpsc::channel(); }",
        Check::R2
    ));
    assert!(fires(
        "fn f() { let c = tokio::sync::mpsc::unbounded_channel(); }",
        Check::R2
    ));
    assert!(!fires("fn f() { for _ in 0..10 {} }", Check::R2));
    assert!(!fires(
        "fn f() { let s = std::iter::repeat(1).take(3); }",
        Check::R2
    ));
    assert!(!fires(
        "fn f() { let c = tokio::sync::mpsc::channel(8); }",
        Check::R2
    ));
}

#[test]
fn r3_allocation_outside_setup() {
    assert!(fires("fn push(x: u32) { let v = vec![x]; }", Check::R3));
    assert!(fires(
        "fn push(x: u32) { let s = x.to_string(); }",
        Check::R3
    ));
    assert!(fires(
        "fn push() { let v: Vec<u8> = Vec::with_capacity(4); }",
        Check::R3
    ));
    assert!(!fires(
        "fn new() -> Vec<u8> { Vec::with_capacity(4) }",
        Check::R3
    ));
    assert!(!fires("#[test]\nfn push() { let v = vec![1]; }", Check::R3));
    assert!(!fires(
        "#[cfg(test)]\nmod tests { fn helper() { let v = vec![1]; } }",
        Check::R3
    ));
}

#[test]
fn r4_function_length_and_s1_near_miss() {
    let body =
        |line_count: usize| format!("fn f() {{\n{}}}\n", "    g();\n".repeat(line_count - 2));
    assert!(fires(&body(61), Check::R4));
    assert!(!fires(&body(60), Check::R4));
    assert!(fires(&body(48), Check::S1));
    assert!(!fires(&body(47), Check::S1));
}

#[test]
fn r5_assertion_density_and_s2() {
    let bare = "fn f(a: u32) {\n    g(a);\n    g(a);\n    g(a);\n    g(a);\n    g(a);\n}\n";
    assert!(fires(bare, Check::R5));
    assert!(fires(bare, Check::S2));
    let checked = bare.replace(
        "    g(a);\n    g(a);\n",
        "    assert!(a > 0);\n    assert!(a < 9);\n",
    );
    assert!(!fires(&checked, Check::R5));
    assert!(!fires(&checked, Check::S2));
    // Short functions and tests don't count toward density.
    assert!(!fires("fn f() { g(); }", Check::R5));
}

#[test]
fn r6_mutable_globals() {
    assert!(fires("static mut COUNT: u32 = 0;", Check::R6));
    assert!(fires(
        "static COUNT: AtomicU32 = AtomicU32::new(0);",
        Check::R6
    ));
    assert!(fires(
        "static CACHE: Mutex<Vec<u8>> = Mutex::new(Vec::new());",
        Check::R6
    ));
    assert!(fires("thread_local! { static X: u32 = 0; }", Check::R6));
    assert!(!fires("static NAME: &str = \"name\";", Check::R6));
}

#[test]
fn r7_opaque_public_error_types() {
    assert!(fires(
        "pub fn f() -> Result<(), Box<dyn Error>> { g() }",
        Check::R7
    ));
    assert!(fires("pub fn f() -> anyhow::Result<()> { g() }", Check::R7));
    assert!(!fires(
        "pub fn f() -> Result<(), ParseError> { g() }",
        Check::R7
    ));
    assert!(!fires("fn f() -> anyhow::Result<()> { g() }", Check::R7));
}

#[test]
fn r8_macros_reflection_and_features() {
    assert!(fires("macro_rules! m { () => {} }", Check::R8));
    assert!(fires("fn f() { let id = TypeId::of::<u8>(); }", Check::R8));
    assert!(fires("#[cfg(feature = \"fast\")]\nfn f() {}", Check::R8));
    assert!(!fires("#[cfg(test)]\nfn f() {}", Check::R8));
}

#[test]
fn r9_indirection() {
    assert!(fires("fn f(x: &dyn Fn()) {}", Check::R9));
    assert!(fires("fn f(x: fn(u8)) {}", Check::R9));
    assert!(fires("fn f(x: *const u8) {}", Check::R9));
    assert!(fires("fn f(x: &&u8) {}", Check::R9));
    assert!(fires("struct S { node: Rc<RefCell<Node>> }", Check::R9));
    assert!(!fires("fn f(x: impl Fn()) {}", Check::R9));
    assert!(!fires("struct S { node: Rc<Node> }", Check::R9));
}

#[test]
fn r11_long_lines_and_r20_markers() {
    let long = format!("const S: &str = \"{}\";\n", "x".repeat(100));
    assert!(fires(&long, Check::R11));
    assert!(fires("fn f() {} // TODO: later", Check::R20));
    assert!(fires("// FIXME\nfn f() {}", Check::R20));
    assert!(!fires("fn todo_list() {}", Check::R20));
}

#[test]
fn r12_compound_assertions() {
    assert!(fires(
        "fn f(a: bool, b: u8) { assert!(a && b > 0); }",
        Check::R12
    ));
    assert!(fires(
        "fn f(a: bool, b: u8) { assert!((a && b > 0), \"why\"); }",
        Check::R12
    ));
    assert!(!fires(
        "fn f(a: bool, b: u8) { assert!(a || b > 0); }",
        Check::R12
    ));
}

#[test]
fn suggestions_fire_on_their_patterns() {
    assert!(fires("fn f(a: bool) { if !(a) {} }", Check::S3));
    assert!(fires(
        "fn f(a: u8) { if a == 1 {} else if a == 2 {} else {} }",
        Check::S4
    ));
    assert!(!fires("fn f(a: u8) { if a == 1 {} else {} }", Check::S4));
    assert!(fires(
        "fn f() { let o = Options { a: 1, ..Default::default() }; }",
        Check::S6
    ));
    assert!(fires("fn copy(from: u32, to: u32) {}", Check::S7));
    assert!(!fires("fn copy(from: u32, to: u64) {}", Check::S7));
    assert!(fires("struct S { count: usize }", Check::S8));
    assert!(fires("fn f() { let idx = 0; }", Check::S9));
    assert!(!fires(
        "impl Visit for V { fn visit_type_ptr(&mut self) {} }",
        Check::S9
    ));
    assert!(fires("const MAX_EVENTS: u32 = 4;", Check::S10));
    assert!(!fires("const EVENT_COUNT_MAX: u32 = 4;", Check::S10));
}

#[test]
fn exceptions_waive_on_the_line_above_or_file_wide() {
    assert!(!fires(
        "fn f() { loop {} } // R2 exception: event loop.",
        Check::R2
    ));
    assert!(!fires(
        "// R2 exception: event loop.\n#[inline]\nfn f() { loop {} }",
        Check::R2
    ));
    assert!(!fires(
        "//! R2 exception: a server.\nfn f() { loop {} }",
        Check::R2
    ));
    // An exception names exactly one rule: R12 doesn't waive R2.
    assert!(fires("fn f() { loop {} } // R12 exception: no.", Check::R2));
    // A comment that is separated by code doesn't reach down.
    assert!(fires(
        "// R2 exception: no.\nfn g() {}\nfn f() { loop {} }",
        Check::R2
    ));
}

#[test]
fn r5_assertions_that_cannot_fail_are_reported_and_not_counted() {
    for filler in [
        "assert!(true)",
        "assert!(x == x)",
        "assert!((a.len() >= 0))",
        "assert!(ready || true)",
        "assert_eq!(count, count)",
        "debug_assert!(n <= n)",
    ] {
        assert!(
            fires(&format!("fn f() {{ {filler}; }}"), Check::R5),
            "{filler}"
        );
    }
    assert!(!fires("fn f(x: u8) { assert!(x > 0); }", Check::R5));
    assert!(!fires(
        "fn f(a: &[u8]) { assert!(a.len() >= 1); }",
        Check::R5
    ));
    // Six lines, two assertions, but one is filler: below the density floor.
    let padded =
        "fn f(x: u8) {\n    assert!(x > 0);\n    assert!(true);\n    g(x);\n    g(x);\n}\n";
    let findings = lint_source(padded, false).unwrap();
    let r5_count = findings
        .iter()
        .filter(|finding| finding.check == Check::R5)
        .count();
    assert_eq!(
        r5_count, 2,
        "the filler, and the density it no longer meets"
    );
}

#[test]
fn r7_expect_and_unreachable_need_a_proof() {
    assert!(fires("fn f() { g().expect(\"failed\"); }", Check::R7));
    assert!(!fires(
        "fn f() { g().expect(\"new reserved a slot for every event\"); }",
        Check::R7
    ));
    assert!(fires("fn f() { unreachable!(); }", Check::R7));
    assert!(fires(
        "fn f() { unreachable!(\"can't happen\"); }",
        Check::R7
    ));
    assert!(!fires(
        "fn f() { unreachable!(\"the match above covers every kind\"); }",
        Check::R7
    ));
    let commented =
        "fn f() {\n    // The loop above returns for every byte value.\n    unreachable!()\n}";
    assert!(!fires(commented, Check::R7));
    assert!(!fires(
        "fn f() { unreachable!() } // parse rejected every other case",
        Check::R7
    ));
    // Tests may expect and unwrap freely.
    assert!(!fires(
        "#[test]\nfn t() { g().expect(\"x\"); unreachable!(); }",
        Check::R7
    ));
}

#[test]
fn r3_setup_names_that_also_run() {
    assert!(fires("fn setup_and_run() {}", Check::R3));
    assert!(fires("fn new_and_fill() {}", Check::R3));
    assert!(!fires("fn new_with_capacity() {}", Check::R3));
    assert!(!fires("fn run_and_report() {}", Check::R3));
}
