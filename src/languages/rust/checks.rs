//! The Rust checks guardian makes from syntax, on `syn`'s tree: one file in, findings out.
//! Ported from rust-guardrails' `tools/xtask/src/lint.rs`. Clippy covers what needs types.
//! R11, R20 and exception comments are the checks every language shares, in `languages`.
//!
//! R1 follows calls to `name()`, `Self::name()`, `Type::name()` and `self.name()`, each keyed by
//! module and impl type, so methods of different types that share a name stay apart.
//!
//! What it can't see: calls across files, calls through traits or closures, loops bounded by a
//! variable, and whether an assertion is meaningful. Code review covers those.
//!
//! R1 exception: syn's `Visit` walks the syntax tree recursively. rustc limits how deeply source
//! can nest.
//! R3 exception: a linter allocates per file, by design.
//! R5 exception: most functions are small visitor hooks; the fixtures pin each check.

use proc_macro2::Span;
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, Block, Expr, Signature, Type, Visibility};

/// S4 fires on an `if` chain with this many branches or more.
const IF_CHAIN_BRANCHES_NEAR: u32 = 3;
/// More `else if` links than any real file has; bounds the chain walk (R2).
const IF_CHAIN_LINKS_MAX: u32 = 10_000;

const ASSERT_MACROS: [&str; 6] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
];
/// R3: types whose constructors allocate, or start a container that will.
const ALLOCATING_TYPES: [&str; 11] = [
    "Vec",
    "String",
    "Box",
    "Rc",
    "Arc",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "VecDeque",
    "BinaryHeap",
];
const ALLOCATING_METHODS: [&str; 5] = ["to_string", "to_owned", "to_vec", "collect", "repeat"];
const ALLOCATING_MACROS: [&str; 2] = ["vec", "format"];
/// R6: a `static` holding one of these is a mutable global.
const INTERIOR_MUTABLE_TYPES: [&str; 9] = [
    "Cell",
    "RefCell",
    "UnsafeCell",
    "OnceCell",
    "OnceLock",
    "LazyLock",
    "LazyCell",
    "Mutex",
    "RwLock",
];
/// R2: iterators with no end, unless a `.take(LIMIT)` bounds them.
const ENDLESS_ITERATOR_FUNCTIONS: [&str; 4] = ["repeat", "repeat_with", "from_fn", "successors"];
/// R2: channels with no capacity. `std::sync::mpsc::channel()` takes no capacity argument.
const UNBOUNDED_CHANNELS: [&str; 2] = ["unbounded_channel", "unbounded"];
const REFLECTION_NAMES: [&str; 4] = ["Any", "TypeId", "type_name", "type_name_of_val"];
/// S7: adjacent parameters of one of these types are easy to swap at the call site.
const SWAPPABLE_TYPES: [&str; 13] = [
    "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "bool",
];
/// S9: words that are abbreviations of a clearer word.
const ABBREVIATIONS: [&str; 16] = [
    "idx", "cnt", "src", "dst", "dest", "buf", "tmp", "val", "num", "arr", "res", "ret", "msg",
    "ptr", "ctx", "cfg",
];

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
    /// An `#[expect]` whose reason doesn't name the rule it waives.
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
        }
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    /// 1-based, as editors show it.
    pub line: u32,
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

/// Every finding in one file from its syntax, or None when syn can't parse it (unstable
/// syntax, or code that doesn't compile): then only the shared checks apply.
pub fn check(
    source: &str,
    is_test_file: bool,
    settings: &Settings,
) -> Option<Vec<crate::finding::Finding>> {
    let file = syn::parse_file(source).ok()?;
    let mut visitor = Visitor {
        is_test_file,
        settings: settings.clone(),
        ..Visitor::default()
    };
    visitor.visit_file(&file);
    assert!(visitor.frames.is_empty());

    let mut findings = visitor.findings;
    findings.extend(recursion_findings(&visitor.calls));
    findings.extend(assertion_findings(&visitor.functions, settings));
    findings.extend(super::errors::error_findings(&file));
    let lines: Vec<&str> = source.lines().collect();
    for &line in &visitor.unproven_unreachable_lines {
        if !has_proof_comment(&lines, line, settings.proof_words_min) {
            let words = settings.proof_words_min;
            let message =
                format!("`unreachable!` needs a proof: a message or comment of {words}+ words");
            findings.push(Finding {
                line,
                check: Check::R7,
                message,
            });
        }
    }
    let spans: Vec<(u32, u32)> = visitor
        .functions
        .iter()
        .map(|function| (function.line, function.line + function.line_count - 1))
        .collect();
    let converted = findings
        .into_iter()
        .map(|finding| convert(finding, &spans, lines.len()));
    Some(converted.collect())
}

/// A finding in guardian's form. A finding about a whole function spans it, so `--changed`
/// counts it when any of the function's lines changed.
fn convert(finding: Finding, spans: &[(u32, u32)], line_count: usize) -> crate::finding::Finding {
    let line = usize::try_from(finding.line).expect("a u32 line fits in usize");
    let mut converted = crate::finding::Finding::at(finding.check.id(), line, 1, finding.message);
    match finding.check {
        Check::R5File => {
            converted.whole_file = true;
            converted.line_last = line_count.max(1);
        }
        Check::R1 | Check::R4 | Check::S1 | Check::S2 => {
            if let Some(&(_, last)) = spans.iter().find(|&&(first, _)| first == finding.line) {
                converted.line_last = usize::try_from(last).expect("a u32 line fits in usize");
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
        | Check::S18 => {}
    }
    converted
}

/// The 1-based line a span starts on. proc-macro2 reports 0 when it doesn't track locations,
/// as when built with `--cfg fuzzing` (cargo-fuzz): that counts as line 1, so a fuzz run
/// exercises every check instead of stopping at the first finding.
pub fn line_of(span: Span) -> u32 {
    let line = u32::try_from(span.start().line).expect("a source file has fewer than 2^32 lines");
    line.max(1)
}

fn close_line(block: &Block) -> u32 {
    line_of(block.brace_token.span.close())
}

fn has_test_attribute(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let is_test = attr
            .path()
            .segments
            .last()
            .is_some_and(|last| last.ident == "test");
        let is_cfg_test = attr.path().is_ident("cfg")
            && attr
                .meta
                .require_list()
                .is_ok_and(|list| list.tokens.to_string() == "test");
        is_test || is_cfg_test
    })
}

/// The identifier words in a type, path or expression: `Box<dyn Error>` gives Box, dyn, Error.
fn words(tokens: &impl ToTokens) -> Vec<String> {
    // Identifiers only: a doc comment is a `#[doc = "…"]` string, and the words in it, or in
    // any string, aren't code.
    let mut found = Vec::new();
    let mut pending = vec![tokens.to_token_stream()];
    for _ in 0..TOKEN_GROUPS_MAX {
        let Some(stream) = pending.pop() else {
            return found;
        };
        for tree in stream {
            match tree {
                proc_macro2::TokenTree::Ident(ident) => found.push(ident.to_string()),
                proc_macro2::TokenTree::Group(group) => pending.push(group.stream()),
                proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => {}
            }
        }
    }
    found
}

/// More nested groups of tokens than any real item has.
const TOKEN_GROUPS_MAX: usize = 1_000_000;

/// A function being visited. Functions nest, so the visitor keeps a stack of these.
#[derive(Debug, Default)]
struct Frame {
    name: String,
    line: u32,
    is_test: bool,
    assertion_count: u32,
    /// The function's name qualified by module and impl type, like `queue::Queue::push`.
    key: String,
}

#[derive(Debug)]
struct FunctionSummary {
    line: u32,
    line_count: u32,
    assertion_count: u32,
    is_test: bool,
}

#[derive(Debug, Default)]
struct CallSite {
    line: u32,
    callees: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Visitor {
    is_test_file: bool,
    settings: Settings,
    test_module_depth: u32,
    /// Inside the receiver of a `.take(...)`, where an endless iterator is bounded (R2).
    take_depth: u32,
    /// Inside `impl Trait for Type`, whose method names the trait chose (S9, S10).
    trait_impl_depth: u32,
    frames: Vec<Frame>,
    functions: Vec<FunctionSummary>,
    /// Inline modules around the current item, outermost first.
    module_path: Vec<String>,
    /// The types of the `impl` blocks around the current item, innermost last.
    impl_types: Vec<String>,
    /// Lines of `unreachable!` calls outside tests whose message is too short to be a proof.
    /// A comment on the line or above may still give the proof; `lint_file_source` checks.
    unproven_unreachable_lines: Vec<u32>,
    /// Calls between functions, keyed by qualified name (see `Frame::key`), for R1.
    calls: BTreeMap<String, CallSite>,
    findings: Vec<Finding>,
}

impl Visitor {
    /// A setup function's name: it may allocate (R3).
    fn is_setup_name(&self, name: &str) -> bool {
        let prefixes = &self.settings.setup_prefixes;
        name == "main"
            || prefixes
                .iter()
                .any(|prefix| name.starts_with(prefix.as_str()))
    }

    fn report(&mut self, line: u32, check: Check, message: impl Into<String>) {
        assert!(line > 0);
        self.findings.push(Finding {
            line,
            check,
            message: message.into(),
        });
    }

    fn in_test(&self) -> bool {
        let frame_is_test = self.frames.last().is_some_and(|frame| frame.is_test);
        self.is_test_file || self.test_module_depth > 0 || frame_is_test
    }

    /// The qualified name of `name`, a free function when `owner` is `None` or else a method of
    /// the type `owner`, in the current module.
    fn qualify(&self, owner: Option<&str>, name: &str) -> String {
        let mut parts: Vec<&str> = self.module_path.iter().map(String::as_str).collect();
        parts.extend(owner);
        parts.push(name);
        parts.join("::")
    }

    /// `owner` is the `impl` type for a method, `None` for a free function.
    fn enter_function(
        &mut self,
        attrs: &[Attribute],
        vis: &Visibility,
        signature: &Signature,
        owner: Option<&str>,
    ) {
        let line = line_of(signature.fn_token.span);
        let name = signature.ident.to_string();
        let is_test = self.in_test() || has_test_attribute(attrs);
        for attr in attrs {
            let attr_words = words(attr.path());
            if attr_words.iter().any(|word| word.starts_with("proc_macro")) {
                self.report(line, Check::R8, "procedural macro");
            }
        }
        if matches!(vis, Visibility::Public(_)) && name != "main" {
            self.check_error_type(line, signature);
        }
        self.check_parameters(signature);
        if self.trait_impl_depth == 0 {
            self.check_name(line, &name);
        }
        let is_setup_name = self.is_setup_name(&name);
        if is_setup_name && name.contains("_and_") && !is_test {
            let message = format!("`{name}` is setup that also does other work; split the two");
            self.report(line, Check::R3, message);
        }
        let key = self.qualify(owner, &name);
        self.calls.entry(key.clone()).or_default().line = line;
        self.frames.push(Frame {
            name,
            line,
            is_test,
            assertion_count: 0,
            key,
        });
    }

    fn leave_function(&mut self, close: u32) {
        let frame = self
            .frames
            .pop()
            .expect("every leave_function follows an enter_function");
        assert!(close >= frame.line);
        let line_count = close - frame.line + 1;
        let maximum = self.settings.function_lines_max;
        if line_count > maximum {
            let message = format!("function is {line_count} lines; the limit is {maximum}");
            self.report(frame.line, Check::R4, message);
        } else if line_count >= self.settings.function_lines_near {
            self.report(
                frame.line,
                Check::S1,
                format!("function is {line_count} lines"),
            );
        }
        self.functions.push(FunctionSummary {
            line: frame.line,
            line_count,
            assertion_count: frame.assertion_count,
            is_test: frame.is_test,
        });
    }

    /// R7: a public function names its errors, so callers can see what they must handle.
    fn check_error_type(&mut self, line: u32, signature: &Signature) {
        let syn::ReturnType::Type(_, output) = &signature.output else {
            return;
        };
        let output_words = words(output);
        let has = |name: &str| output_words.iter().any(|word| word == name);
        let is_boxed_error = has("dyn") && has("Error");
        if is_boxed_error || has("anyhow") || has("eyre") {
            self.report(
                line,
                Check::R7,
                "public function returns an opaque error type",
            );
        }
    }

    /// S7: two adjacent parameters of the same number or bool type.
    fn check_parameters(&mut self, signature: &Signature) {
        let mut previous: Option<String> = None;
        for input in &signature.inputs {
            let syn::FnArg::Typed(parameter) = input else {
                previous = None;
                continue;
            };
            let type_text = parameter.ty.to_token_stream().to_string();
            let is_swappable = SWAPPABLE_TYPES.contains(&type_text.as_str());
            if is_swappable && previous.as_deref() == Some(type_text.as_str()) {
                let message = format!("adjacent `{type_text}` parameters; use an options struct");
                self.report(line_of(parameter.span()), Check::S7, message);
            }
            previous = Some(type_text);
        }
    }

    /// S9 and S10: names carry meaning, units and qualifiers go last.
    fn check_name(&mut self, line: u32, name: &str) {
        let lower = name.to_lowercase();
        for word in lower.split('_') {
            if ABBREVIATIONS.contains(&word) {
                self.report(
                    line,
                    Check::S9,
                    format!("`{name}`: `{word}` is an abbreviation"),
                );
            }
        }
        if lower.starts_with("max_") || lower.starts_with("min_") {
            let message = format!("`{name}`: put `max` or `min` last");
            self.report(line, Check::S10, message);
        }
    }

    fn record_callee(&mut self, callee: String) {
        let Some(frame) = self.frames.last() else {
            return;
        };
        let caller_key = frame.key.clone();
        self.calls
            .entry(caller_key)
            .or_default()
            .callees
            .insert(callee);
    }

    /// The qualified name a call path names, when it is a function in this file: `name()`,
    /// `Self::name()` or `Type::name()`. Longer paths lead to other modules, which `tidy` can't
    /// see, so they give `None`.
    fn resolve_call(&self, segments: &[String]) -> Option<String> {
        match segments {
            [name] => Some(self.qualify(None, name)),
            [owner, name] if owner == "Self" => {
                let impl_type = self.impl_types.last()?;
                Some(self.qualify(Some(impl_type), name))
            }
            [owner, name] if owner.starts_with(char::is_uppercase) => {
                Some(self.qualify(Some(owner), name))
            }
            _ => None,
        }
    }

    /// R3: allocation outside setup. Test code may allocate.
    fn check_allocation(&mut self, line: u32, what: &str) {
        let Some(frame) = self.frames.last() else {
            return;
        };
        let may_allocate = self.is_setup_name(&frame.name);
        if may_allocate || self.in_test() {
            return;
        }
        let message = format!("`{what}` allocates outside new/init; reserve it in setup");
        self.report(line, Check::R3, message);
    }

    /// R2 and R3 for a call like `Vec::with_capacity(n)` or `mpsc::channel()`.
    fn check_call_path(&mut self, line: u32, segments: &[String], argument_count: usize) {
        let Some(last) = segments.last().map(String::as_str) else {
            return;
        };
        let owner = segments
            .len()
            .checked_sub(2)
            .map(|index| segments[index].as_str());
        if owner.is_some_and(|owner| ALLOCATING_TYPES.contains(&owner)) {
            self.check_allocation(line, &segments.join("::"));
        }
        let is_std_channel = last == "channel" && owner == Some("mpsc") && argument_count == 0;
        if is_std_channel || UNBOUNDED_CHANNELS.contains(&last) {
            let message = "unbounded channel; use a bounded one, like `mpsc::sync_channel(LIMIT)`";
            self.report(line, Check::R2, message);
        }
        if ENDLESS_ITERATOR_FUNCTIONS.contains(&last) && self.take_depth == 0 {
            let message = format!("`{last}` never ends; add `.take(LIMIT)`");
            self.report(line, Check::R2, message);
        }
    }

    /// R1: a type that contains itself. Its drop, clone, debug and comparison code recurse, and
    /// a long enough chain overflows the stack. Link values by index into an array instead.
    fn check_recursive_type(&mut self, ident: &syn::Ident, body: &impl ToTokens) {
        let name = ident.to_string();
        let contains_itself = words(body)
            .iter()
            .any(|word| *word == name || word == "Self");
        if contains_itself {
            let message = format!("`{name}` contains itself; link values by index instead");
            self.report(line_of(ident.span()), Check::R1, message);
        }
    }

    fn visit_macro_arguments(&mut self, mac: &syn::Macro) {
        let parser = Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        let Ok(arguments) = parser.parse2(mac.tokens.clone()) else {
            return; // Not an expression list, like `vec![0; n]`: its contents go unchecked.
        };
        let name = mac.path.segments.last().map(|last| last.ident.to_string());
        let is_assert = name.is_some_and(|name| ASSERT_MACROS.contains(&name.as_str()));
        if is_assert {
            check_compound_assertion(self, arguments.first());
        }
        for argument in &arguments {
            self.visit_expr(argument);
        }
    }

    /// Visits an `if` chain without re-reporting S4 for each `else if` inside it.
    fn visit_if_chain(&mut self, head: &syn::ExprIf) {
        let mut link = head;
        let mut branch_count: u32 = 1;
        for _ in 0..IF_CHAIN_LINKS_MAX {
            self.visit_expr(&link.cond);
            self.visit_block(&link.then_branch);
            let Some((_, otherwise)) = &link.else_branch else {
                break;
            };
            branch_count += 1;
            if let Expr::If(next) = otherwise.as_ref() {
                link = next;
            } else {
                self.visit_expr(otherwise);
                break;
            }
        }
        if branch_count >= IF_CHAIN_BRANCHES_NEAR {
            let message = format!("if chain of {branch_count} branches; consider a match");
            self.report(line_of(head.if_token.span), Check::S4, message);
        }
    }
}

/// True when an `#[expect(lint, reason = "...")]` reason starts `<ID> exception:`.
fn expect_names_a_rule(attribute: &Attribute) -> bool {
    let parser = Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated;
    let Ok(items) = attribute.parse_args_with(parser) else {
        return false;
    };
    items.iter().any(|item| {
        let syn::Meta::NameValue(pair) = item else {
            return false;
        };
        let Expr::Lit(literal) = &pair.value else {
            return false;
        };
        let syn::Lit::Str(reason) = &literal.lit else {
            return false;
        };
        let text = reason.value();
        let Some((id, _)) = text.trim_start().split_once(" exception:") else {
            return false;
        };
        pair.path.is_ident("reason") && crate::registry::id_kind(id).is_some()
    })
}

fn is_proof(text: Option<String>, words_min: usize) -> bool {
    text.is_some_and(|text| text.split_whitespace().count() >= words_min)
}

/// The first argument of a macro call, when it is a string literal: `unreachable!("why")`.
fn first_string_literal(mac: &syn::Macro) -> Option<String> {
    let parser = Punctuated::<Expr, syn::Token![,]>::parse_terminated;
    let arguments = parser.parse2(mac.tokens.clone()).ok()?;
    if let Some(Expr::Lit(literal)) = arguments.first()
        && let syn::Lit::Str(text) = &literal.lit
    {
        return Some(text.value());
    }
    None
}

/// Whether line `line` (1-based), or the comment block directly above it, has a comment of
/// `words_min` words or more.
fn has_proof_comment(lines: &[&str], line: u32, words_min: usize) -> bool {
    let index = usize::try_from(line).expect("u32 fits in usize on supported targets") - 1;
    let comment_words = |text: &str| {
        text.find("//")
            .map_or(0, |start| text[start + 2..].split_whitespace().count())
    };
    if lines
        .get(index)
        .is_some_and(|text| comment_words(text) >= words_min)
    {
        return true;
    }
    let mut word_count = 0;
    for text in lines.iter().take(index).rev() {
        if !text.trim_start().starts_with("//") {
            break;
        }
        word_count += comment_words(text);
    }
    word_count >= words_min
}

/// R5: why an assertion can't fail, or `None`. Catches the obvious cases only: `true`,
/// both sides the same, `|| true`, and a length compared `>= 0`.
fn tautology(name: &str, tokens: &proc_macro2::TokenStream) -> Option<&'static str> {
    let parser = Punctuated::<Expr, syn::Token![,]>::parse_terminated;
    let arguments = parser.parse2(tokens.clone()).ok()?;
    let text = |expr: &Expr| expr.to_token_stream().to_string();
    if name.ends_with("_eq") {
        let (left, right) = (arguments.first()?, arguments.get(1)?);
        return (text(left) == text(right)).then_some("both sides are the same expression");
    }
    let mut condition = arguments.first()?;
    if let Expr::Paren(inner) = condition {
        condition = &inner.expr;
    }
    if is_true_literal(condition) {
        return Some("it is `true`");
    }
    let Expr::Binary(binary) = condition else {
        return None;
    };
    let is_or = matches!(binary.op, syn::BinOp::Or(_));
    let is_reflexive = matches!(
        binary.op,
        syn::BinOp::Eq(_) | syn::BinOp::Le(_) | syn::BinOp::Ge(_)
    );
    let is_at_least = matches!(binary.op, syn::BinOp::Ge(_));
    if is_or && (is_true_literal(&binary.left) || is_true_literal(&binary.right)) {
        return Some("`|| true` is always true");
    }
    if is_reflexive && text(&binary.left) == text(&binary.right) {
        return Some("both sides are the same expression");
    }
    let is_length_at_least_zero = is_zero(&binary.right) && is_len_call(&binary.left);
    (is_at_least && is_length_at_least_zero).then_some("a length is never negative")
}

fn is_true_literal(expr: &Expr) -> bool {
    let Expr::Lit(literal) = expr else {
        return false;
    };
    matches!(&literal.lit, syn::Lit::Bool(value) if value.value)
}

fn is_zero(expr: &Expr) -> bool {
    matches!(expr, Expr::Lit(l) if matches!(&l.lit, syn::Lit::Int(i) if i.base10_digits() == "0"))
}

fn is_len_call(expr: &Expr) -> bool {
    matches!(expr, Expr::MethodCall(call) if call.method == "len")
}

fn check_compound_assertion(visitor: &mut Visitor, condition: Option<&Expr>) {
    let Some(mut condition) = condition else {
        return;
    };
    if let Expr::Paren(inner) = condition {
        condition = &inner.expr;
    }
    if let Expr::Binary(binary) = condition
        && matches!(binary.op, syn::BinOp::And(_))
    {
        let line = line_of(binary.op.span());
        visitor.report(
            line,
            Check::R12,
            "compound assertion; split it into one per condition",
        );
    }
}

impl<'ast> Visit<'ast> for Visitor {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        self.enter_function(&node.attrs, &node.vis, &node.sig, None);
        visit::visit_item_fn(self, node);
        self.leave_function(close_line(&node.block));
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        let owner = self.impl_types.last().cloned();
        self.enter_function(&node.attrs, &node.vis, &node.sig, owner.as_deref());
        visit::visit_impl_item_fn(self, node);
        self.leave_function(close_line(&node.block));
    }

    fn visit_item_impl(&mut self, node: &'ast syn::ItemImpl) {
        let is_trait_impl = node.trait_.is_some();
        // `impl<T> Queue<T>` is keyed as `Queue`. A type that isn't a path gets a placeholder.
        let impl_type = if let Type::Path(path) = node.self_ty.as_ref() {
            path.path.segments.last().map(|last| last.ident.to_string())
        } else {
            None
        };
        self.impl_types
            .push(impl_type.unwrap_or_else(|| "<impl>".to_owned()));
        self.trait_impl_depth += u32::from(is_trait_impl);
        visit::visit_item_impl(self, node);
        self.trait_impl_depth -= u32::from(is_trait_impl);
        self.impl_types.pop();
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let is_test_module = has_test_attribute(&node.attrs);
        self.test_module_depth += u32::from(is_test_module);
        self.module_path.push(node.ident.to_string());
        visit::visit_item_mod(self, node);
        self.module_path.pop();
        self.test_module_depth -= u32::from(is_test_module);
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        let line = line_of(node.loop_token.span);
        self.report(
            line,
            Check::R2,
            "`loop` has no bound; use `for _ in 0..LIMIT`",
        );
        visit::visit_expr_loop(self, node);
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        if let Expr::Lit(literal) = node.cond.as_ref()
            && matches!(literal.lit, syn::Lit::Bool(ref value) if value.value)
        {
            self.report(
                line_of(node.while_token.span),
                Check::R2,
                "`while true` has no bound",
            );
        }
        visit::visit_expr_while(self, node);
    }

    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        self.visit_if_chain(node);
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        if let Expr::Range(range) = node.expr.as_ref()
            && range.end.is_none()
        {
            let line = line_of(node.for_token.span);
            self.report(
                line,
                Check::R2,
                "`for` over an endless range; give it an end",
            );
        }
        visit::visit_expr_for_loop(self, node);
    }

    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
        if let Some(rest) = &node.rest
            && words(rest).iter().any(|word| word == "default")
        {
            let line = line_of(rest.span());
            self.report(
                line,
                Check::S6,
                "`..Default::default()`; set each option explicitly",
            );
        }
        visit::visit_expr_struct(self, node);
    }

    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        self.check_recursive_type(&node.ident, &node.fields);
        visit::visit_item_struct(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        self.check_recursive_type(&node.ident, &node.variants);
        visit::visit_item_enum(self, node);
    }

    /// R8: every Cargo feature doubles the configurations that need testing. R10: an
    /// `#[expect]` waives a Clippy or rustc lint, so its reason names the rule it waives.
    fn visit_attribute(&mut self, node: &'ast Attribute) {
        if node.path().is_ident("expect") && !expect_names_a_rule(node) {
            let message = "`#[expect]` needs `reason = \"<ID> exception: why\"`";
            self.report(line_of(node.span()), Check::R10, message);
        }
        let is_cfg = node.path().is_ident("cfg") || node.path().is_ident("cfg_attr");
        if is_cfg && words(&node.meta).iter().any(|word| word == "feature") {
            let line = line_of(node.span());
            self.report(
                line,
                Check::R8,
                "conditional compilation on a Cargo feature",
            );
        }
        visit::visit_attribute(self, node);
    }

    /// R9: shared, mutable object graphs. Own the values in one place and link them by index.
    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        let type_words = words(node);
        let first = type_words.first().map(String::as_str);
        let is_shared_cell =
            matches!(first, Some("Rc" | "Arc")) && type_words.iter().any(|word| word == "RefCell");
        if is_shared_cell || first == Some("Weak") {
            let line = line_of(node.span());
            self.report(
                line,
                Check::R9,
                "shared mutable graph; own values in one place, use indices",
            );
        }
        visit::visit_type_path(self, node);
    }

    fn visit_expr_unary(&mut self, node: &'ast syn::ExprUnary) {
        if let (syn::UnOp::Not(token), Expr::Paren(_)) = (&node.op, node.expr.as_ref()) {
            self.report(line_of(token.span), Check::S3, "negated condition `!(...)`");
        }
        visit::visit_expr_unary(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let Expr::Path(path) = node.func.as_ref() {
            let segments: Vec<String> = path
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect();
            if let Some(callee) = self.resolve_call(&segments) {
                self.record_callee(callee);
            }
            self.check_call_path(line_of(node.span()), &segments, node.args.len());
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        let method = node.method.to_string();
        if method == "take" {
            self.take_depth += 1;
            visit::visit_expr_method_call(self, node);
            self.take_depth -= 1;
            return;
        }
        if method == "cycle" && self.take_depth == 0 {
            let line = line_of(node.method.span());
            self.report(line, Check::R2, "`.cycle()` never ends; add `.take(LIMIT)`");
        }
        if let Expr::Path(receiver) = node.receiver.as_ref()
            && receiver.path.is_ident("self")
            && let Some(impl_type) = self.impl_types.last()
        {
            let callee = self.qualify(Some(impl_type), &method);
            self.record_callee(callee);
        }
        if ALLOCATING_METHODS.contains(&method.as_str()) {
            self.check_allocation(line_of(node.method.span()), &format!(".{method}()"));
        }
        if method == "expect"
            && !self.in_test()
            && let Some(Expr::Lit(literal)) = node.args.first()
            && let syn::Lit::Str(text) = &literal.lit
            && !is_proof(Some(text.value()), self.settings.proof_words_min)
        {
            let words = self.settings.proof_words_min;
            let message = format!("`.expect` message must prove it can't fail: {words}+ words");
            self.report(line_of(node.method.span()), Check::R7, message);
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        let name = node.path.segments.last().map(|last| last.ident.to_string());
        let name = name.unwrap_or_default();
        let line = line_of(node.path.span());
        if ASSERT_MACROS.contains(&name.as_str()) {
            if let Some(reason) = tautology(&name, &node.tokens) {
                self.report(
                    line,
                    Check::R5,
                    format!("assertion checks nothing: {reason}"),
                );
            } else if let Some(frame) = self.frames.last_mut() {
                frame.assertion_count += 1;
            }
        }
        let proven = is_proof(first_string_literal(node), self.settings.proof_words_min);
        if name == "unreachable" && !self.in_test() && !proven {
            self.unproven_unreachable_lines.push(line);
        }
        if ALLOCATING_MACROS.contains(&name.as_str()) {
            self.check_allocation(line, &format!("{name}!"));
        }
        self.visit_macro_arguments(node);
        visit::visit_macro(self, node);
    }

    fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
        let line = line_of(node.mac.path.span());
        if node.mac.path.is_ident("macro_rules") {
            self.report(line, Check::R8, "`macro_rules!` definition");
        }
        if node.mac.path.is_ident("thread_local") {
            self.report(line, Check::R6, "`thread_local!` is mutable global state");
        }
        visit::visit_item_macro(self, node);
    }

    fn visit_item_static(&mut self, node: &'ast syn::ItemStatic) {
        let line = line_of(node.static_token.span);
        let type_words = words(&node.ty);
        let is_interior_mutable = type_words.iter().any(|word| {
            INTERIOR_MUTABLE_TYPES.contains(&word.as_str()) || word.starts_with("Atomic")
        });
        if matches!(node.mutability, syn::StaticMutability::Mut(_)) || is_interior_mutable {
            self.report(line, Check::R6, format!("mutable global `{}`", node.ident));
        }
        self.check_name(line, &node.ident.to_string());
        visit::visit_item_static(self, node);
    }

    fn visit_item_const(&mut self, node: &'ast syn::ItemConst) {
        self.check_name(line_of(node.ident.span()), &node.ident.to_string());
        visit::visit_item_const(self, node);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        let reflection = node
            .segments
            .iter()
            .find(|segment| REFLECTION_NAMES.iter().any(|name| segment.ident == name));
        if let Some(segment) = reflection {
            let message = format!("reflection: `{}`", segment.ident);
            self.report(line_of(segment.ident.span()), Check::R8, message);
        }
        visit::visit_path(self, node);
    }

    fn visit_type_trait_object(&mut self, node: &'ast syn::TypeTraitObject) {
        let line = line_of(node.span());
        self.report(
            line,
            Check::R9,
            "`dyn` trait object; dispatch with an enum and `match`",
        );
        visit::visit_type_trait_object(self, node);
    }

    fn visit_type_fn_ptr(&mut self, node: &'ast syn::TypeFnPtr) {
        self.report(
            line_of(node.fn_token.span),
            Check::R9,
            "function pointer type",
        );
        visit::visit_type_fn_ptr(self, node);
    }

    fn visit_type_ptr(&mut self, node: &'ast syn::TypePtr) {
        self.report(line_of(node.star_token.span), Check::R9, "raw pointer type");
        visit::visit_type_ptr(self, node);
    }

    fn visit_type_reference(&mut self, node: &'ast syn::TypeReference) {
        if let Type::Reference(_) = node.elem.as_ref() {
            self.report(
                line_of(node.and_token.span),
                Check::R9,
                "reference to a reference",
            );
        }
        visit::visit_type_reference(self, node);
    }

    fn visit_field(&mut self, node: &'ast syn::Field) {
        if let Some(ident) = &node.ident {
            let line = line_of(ident.span());
            self.check_name(line, &ident.to_string());
            if node.ty.to_token_stream().to_string() == "usize" {
                self.report(
                    line,
                    Check::S8,
                    format!("`{ident}` is a `usize` field; size it"),
                );
            }
        }
        visit::visit_field(self, node);
    }

    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        self.check_name(line_of(node.ident.span()), &node.ident.to_string());
        visit::visit_pat_ident(self, node);
    }
}

/// R1: a function that can reach itself through calls in this file.
fn recursion_findings(calls: &BTreeMap<String, CallSite>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (name, site) in calls {
        if reaches(calls, name) {
            findings.push(Finding {
                line: site.line,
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

/// R5 per file, and S2 per function. Tests and trivial functions don't count.
fn assertion_findings(functions: &[FunctionSummary], settings: &Settings) -> Vec<Finding> {
    let counted: Vec<&FunctionSummary> = functions
        .iter()
        .filter(|function| {
            !function.is_test && function.line_count > settings.function_lines_trivial
        })
        .collect();
    let mut findings: Vec<Finding> = counted
        .iter()
        .filter(|function| function.assertion_count == 0)
        .map(|function| Finding {
            line: function.line,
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
            line: 1,
            check: Check::R5File,
            message,
        });
    }
    findings
}
