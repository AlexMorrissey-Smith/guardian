//! The checks behind `cargo xtask tidy`: one Rust file in, findings out. Rules (R1, R2, ...)
//! fail the build; suggestions (S1, S2, ...) are advice. Clippy covers the rules it can see with
//! type information (see `[workspace.lints]` in Cargo.toml); this covers the rest.
//!
//! R1 follows calls to `name()`, `Self::name()`, `Type::name()` and `self.name()`, each keyed by
//! module and impl type, so methods of different types that share a name stay apart.
//!
//! What it can't see: calls across files, calls through traits or closures, loops bounded by a
//! variable, and whether an assertion is meaningful. Code review covers those.
//!
//! R1 exception: syn's `Visit` walks the syntax tree recursively. rustc limits how deeply source
//! can nest, and the tool exits after one run.
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: most functions are small visitor hooks; `lint_tests.rs` pins each check.

use proc_macro2::Span;
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, Block, Expr, Signature, Type, Visibility};

pub const FUNCTION_LINES_MAX: u32 = 60;
/// S1 fires at 80% of the R4 limit.
pub const FUNCTION_LINES_NEAR: u32 = 48;
pub const LINE_COLUMNS_MAX: usize = 100;
/// Functions this short don't count toward assertion density: getters, thin wrappers.
pub const FUNCTION_LINES_TRIVIAL: u32 = 5;
pub const ASSERTIONS_PER_FUNCTION_MIN: u32 = 2;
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
/// R3: functions that may allocate. `new` and `with_capacity` are Rust's `init`.
const ALLOCATING_FUNCTION_PREFIXES: [&str; 8] = [
    "new",
    "init",
    "with_capacity",
    "create",
    "setup",
    "build",
    "main",
    "test",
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
/// R7: a reason for `expect` or `unreachable!` needs at least this many words. "Can't happen"
/// proves nothing; this is a floor, not a proof.
const PROOF_WORDS_MIN: usize = 4;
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
const DEBT_MARKERS: [&str; 3] = ["TODO", "FIXME", "XXX"];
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
    R11,
    R12,
    R20,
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
    pub fn is_suggestion(self) -> bool {
        self >= Check::S1
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    /// 1-based, as editors show it.
    pub line: u32,
    pub check: Check,
    pub message: String,
}

/// One file's findings, and the lines each function spans, for `tidy --changed`.
#[derive(Debug)]
pub struct Linted {
    pub findings: Vec<Finding>,
    /// First and last line of each function, so a finding on a function's first line can count
    /// as changed when any of its lines changed.
    pub function_lines: Vec<(u32, u32)>,
}

/// Lints one file. `is_test_file` is true for files under `tests/`, which are all test code.
#[cfg(test)]
pub fn lint_source(source: &str, is_test_file: bool) -> Result<Vec<Finding>, syn::Error> {
    Ok(lint_file_source(source, is_test_file)?.findings)
}

/// Like `lint_source`, with the function spans `tidy --changed` needs.
pub fn lint_file_source(source: &str, is_test_file: bool) -> Result<Linted, syn::Error> {
    let file = syn::parse_file(source)?;
    let mut visitor = Visitor {
        is_test_file,
        ..Visitor::default()
    };
    visitor.visit_file(&file);
    assert!(visitor.frames.is_empty());

    let mut findings = visitor.findings;
    findings.extend(recursion_findings(&visitor.calls));
    findings.extend(assertion_findings(&visitor.functions));
    findings.extend(line_findings(source));
    findings.extend(crate::errors::error_findings(&file));
    let lines: Vec<&str> = source.lines().collect();
    for &line in &visitor.unproven_unreachable_lines {
        if !has_proof_comment(&lines, line) {
            let message = format!(
                "`unreachable!` needs a proof: a message or comment of {PROOF_WORDS_MIN}+ words"
            );
            findings.push(Finding {
                line,
                check: Check::R7,
                message,
            });
        }
    }
    findings.retain(|finding| !is_waived(&lines, finding));
    findings.sort_by_key(|finding| (finding.line, finding.check));
    let function_lines = visitor
        .functions
        .iter()
        .map(|function| (function.line, function.line + function.line_count - 1))
        .collect();
    Ok(Linted {
        findings,
        function_lines,
    })
}

pub fn line_of(span: Span) -> u32 {
    u32::try_from(span.start().line).expect("a source file has fewer than 2^32 lines")
}

fn close_line(block: &Block) -> u32 {
    let line = u32::try_from(block.brace_token.span.close().start().line);
    line.expect("a source file has fewer than 2^32 lines")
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
    let text = tokens.to_token_stream().to_string();
    let parts = text.split(|c: char| !(c.is_alphanumeric() || c == '_'));
    parts
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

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
        let is_setup_name = ALLOCATING_FUNCTION_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix));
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
        if line_count > FUNCTION_LINES_MAX {
            let message = format!("function is {line_count} lines; the limit is 60");
            self.report(frame.line, Check::R4, message);
        } else if line_count >= FUNCTION_LINES_NEAR {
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
        let may_allocate = ALLOCATING_FUNCTION_PREFIXES
            .iter()
            .any(|prefix| frame.name.starts_with(prefix));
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

fn is_proof(text: Option<String>) -> bool {
    text.is_some_and(|text| text.split_whitespace().count() >= PROOF_WORDS_MIN)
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
/// `PROOF_WORDS_MIN` words or more.
fn has_proof_comment(lines: &[&str], line: u32) -> bool {
    let index = usize::try_from(line).expect("u32 fits in usize on supported targets") - 1;
    let comment_words = |text: &str| {
        text.find("//")
            .map_or(0, |start| text[start + 2..].split_whitespace().count())
    };
    if lines
        .get(index)
        .is_some_and(|text| comment_words(text) >= PROOF_WORDS_MIN)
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
    word_count >= PROOF_WORDS_MIN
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

    /// R8: every Cargo feature doubles the configurations that need testing.
    fn visit_attribute(&mut self, node: &'ast Attribute) {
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
            && !is_proof(Some(text.value()))
        {
            let message =
                format!("`.expect` message must prove it can't fail: {PROOF_WORDS_MIN}+ words");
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
        if name == "unreachable" && !self.in_test() && !is_proof(first_string_literal(node)) {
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
fn assertion_findings(functions: &[FunctionSummary]) -> Vec<Finding> {
    let counted: Vec<&FunctionSummary> = functions
        .iter()
        .filter(|function| !function.is_test && function.line_count > FUNCTION_LINES_TRIVIAL)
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
    if assertion_count < function_count * ASSERTIONS_PER_FUNCTION_MIN {
        findings.push(Finding {
            line: 1,
            check: Check::R5,
            message: format!(
                "{assertion_count} assertions in {function_count} functions; \
                 the minimum is {ASSERTIONS_PER_FUNCTION_MIN} per function"
            ),
        });
    }
    findings
}

/// R11 and R20: checks on the raw text, which syn doesn't keep (comments, long strings).
fn line_findings(source: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (index, text) in source.lines().enumerate() {
        let line = u32::try_from(index + 1).expect("a source file has fewer than 2^32 lines");
        let column_count = text.chars().count();
        if column_count > LINE_COLUMNS_MAX {
            let message = format!("line is {column_count} columns; the limit is 100");
            findings.push(Finding {
                line,
                check: Check::R11,
                message,
            });
        }
        let comment = text.find("//").map(|start| &text[start..]);
        let marker = comment
            .and_then(|comment| DEBT_MARKERS.iter().find(|marker| has_word(comment, marker)));
        if let Some(marker) = marker {
            let message = format!("`{marker}` comment; finish the work or report it");
            findings.push(Finding {
                line,
                check: Check::R20,
                message,
            });
        }
    }
    findings
}

/// `needle` in `text`, not as part of a longer identifier: `R2` doesn't match inside `R12`.
pub fn has_word(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(start, _)| {
        let is_identifier = |c: char| c.is_alphanumeric() || c == '_';
        let before = text[..start].chars().next_back();
        let after = text[start + needle.len()..].chars().next();
        before.is_none_or(|c| !is_identifier(c)) && after.is_none_or(|c| !is_identifier(c))
    })
}

/// True when `// <ID> exception:` is on the finding's line, in the comments and attributes
/// directly above it, or in a file-wide `//!` comment.
fn is_waived(lines: &[&str], finding: &Finding) -> bool {
    let id = format!("{:?}", finding.check);
    let has_marker = |text: &str| {
        let comment = text.find("//").map_or("", |start| &text[start..]);
        comment
            .match_indices(" exception:")
            .any(|(end, _)| has_word(&comment[..end], &id))
    };
    if lines
        .iter()
        .any(|line| line.trim_start().starts_with("//!") && has_marker(line))
    {
        return true;
    }
    let index = usize::try_from(finding.line).expect("u32 fits in usize") - 1;
    if lines.get(index).is_some_and(|line| has_marker(line)) {
        return true;
    }
    for line in lines.iter().take(index).rev() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            if has_marker(trimmed) {
                return true;
            }
        } else if !trimmed.starts_with("#[") {
            return false;
        }
    }
    false
}

#[cfg(test)]
#[path = "lint_tests.rs"]
mod tests;
