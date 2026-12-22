//! Error-handling checks (R7, S16–S18) for Rust. Clippy covers the rest of R7: `unwrap_used`,
//! `disallowed_methods` (`unwrap_or` and `unwrap_or_default` on a `Result`),
//! `let_underscore_must_use`, `unused_result_ok` and, for a function that never fails,
//! `unnecessary_wraps`.
//!
//! - R7: an `Err(...)` arm with an empty body, which drops the error.
//! - R7: `if let Ok(..) = f() {}`, and, where `f` is in this file and returns a `Result`,
//!   `drop(f())` and `let _unused = f();`. Without types, a variable's `drop`
//!   can't be told from one that drops no error.
//! - S16: an `Err(_)` arm, which handles every error alike, including ones added later.
//! - S17: a variant of an `*Error` enum declared here that nothing in this file constructs.
//! - S18: a `?` that can return after the function changed `self`, leaving it half-updated.
//!   Rust's `Drop` already does what Zig's `errdefer` does for resources; what it can't undo
//!   is a change to state that outlives the call.
//!
//! R1 exception: syn's `Visit` walks the syntax tree by recursion. `lexer::nesting` bounds how
//! deep a file that gets here can nest.
//! R5 exception: small visitor hooks; the fixtures pin each check.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::checks::{Check, Finding, Place, place_of};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, Pat};

/// Methods that change a collection in place, for S18.
const MUTATING_METHODS: [&str; 15] = [
    "push",
    "push_back",
    "push_front",
    "insert",
    "remove",
    "clear",
    "extend",
    "truncate",
    "pop",
    "pop_back",
    "pop_front",
    "swap_remove",
    "drain",
    "retain",
    "append",
];
/// Deeper field chains than real code has (`self.a.b.c`); bounds the walk (R2).
const PLACE_DEPTH_MAX: u32 = 64;

pub fn error_findings(file: &syn::File) -> Vec<Finding> {
    let mut returns = Returns::default();
    returns.visit_file(file);
    let mut visitor = ErrorVisitor {
        fallible: returns.fallible,
        ..ErrorVisitor::default()
    };
    visitor.visit_file(file);
    assert!(visitor.scopes.is_empty());
    let mut findings = visitor.findings;
    for (enum_name, variant, place) in &visitor.error_variants {
        if !visitor.constructed.contains(variant) {
            findings.push(Finding {
                place: *place,
                check: Check::S17,
                message: format!("`{enum_name}::{variant}` is never returned in this file"),
            });
        }
    }
    findings
}

/// A function or closure body, for S18: where `self` first changed, and whether S18 fired.
#[derive(Debug, Default)]
struct Scope {
    self_changed: Option<Place>,
    is_reported: bool,
}

/// The functions in a file, by name, and whether every one of that name returns a `Result`.
#[derive(Debug, Default)]
struct Returns {
    fallible: BTreeMap<String, bool>,
}

impl<'ast> Visit<'ast> for Returns {
    fn visit_signature(&mut self, node: &'ast syn::Signature) {
        let is_result = matches!(&node.output, syn::ReturnType::Type(_, output)
            if matches!(output.as_ref(), syn::Type::Path(path)
                if path.path.segments.last().is_some_and(|last| last.ident == "Result")));
        let known = self.fallible.entry(node.ident.to_string());
        *known.or_insert(true) &= is_result;
    }
}

#[derive(Debug, Default)]
struct ErrorVisitor {
    /// The functions of this file that return a `Result` (see `Returns`).
    fallible: BTreeMap<String, bool>,
    findings: Vec<Finding>,
    /// Variants of `*Error` enums declared in this file: enum, variant, line.
    error_variants: Vec<(String, String, Place)>,
    /// The last segment of every path used as an expression, which is how variants are built.
    constructed: BTreeSet<String>,
    scopes: Vec<Scope>,
    /// Inside a pattern, where syn keeps a path like `ParseError::Empty` as an expression path;
    /// matching a variant isn't constructing it.
    pattern_depth: u32,
}

impl ErrorVisitor {
    fn report(&mut self, place: Place, check: Check, message: impl Into<String>) {
        assert!(place.line > 0);
        let message = message.into();
        self.findings.push(Finding {
            place,
            check,
            message,
        });
    }

    fn note_self_change(&mut self, place: Place) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.self_changed.get_or_insert(place);
        }
    }

    /// The function of this file that the expression calls, if it returns a `Result`.
    fn fallible_call(&self, value: &Expr) -> Option<String> {
        let name = if let Expr::MethodCall(call) = value {
            let is_own = call.receiver.to_token_stream().to_string() == "self";
            is_own.then(|| call.method.to_string())?
        } else if let Expr::Call(call) = value
            && let Expr::Path(path) = call.func.as_ref()
        {
            let segments = &path.path.segments;
            let is_own = segments.len() == 1 || segments.first()?.ident == "Self";
            is_own.then(|| segments.last().map(|last| last.ident.to_string()))??
        } else {
            return None;
        };
        let is_fallible = self.fallible.get(&name).copied().unwrap_or(false);
        is_fallible.then_some(name)
    }

    fn in_scope(&mut self, visit_body: impl FnOnce(&mut Self)) {
        self.scopes.push(Scope::default());
        visit_body(self);
        self.scopes.pop();
    }
}

/// True for a place rooted at `self` through fields or indexing: `self.count`, `self.a[i].b`.
fn is_self_place(expr: &Expr) -> bool {
    let mut place = expr;
    for _ in 0..PLACE_DEPTH_MAX {
        if let Expr::Field(field) = place {
            place = &field.base;
        } else if let Expr::Index(index) = place {
            place = &index.expr;
        } else {
            return matches!(place, Expr::Path(path) if path.path.is_ident("self"));
        }
    }
    false
}

/// For a pattern `Err(...)`: `Some(true)` when everything inside is `_` or `..`.
fn err_pattern(pattern: &Pat) -> Option<bool> {
    let Pat::TupleStruct(tuple) = pattern else {
        return None;
    };
    let is_err = tuple
        .path
        .segments
        .last()
        .is_some_and(|last| last.ident == "Err");
    let is_wild = |element: &Pat| matches!(element, Pat::Wild(_) | Pat::Rest(_));
    is_err.then(|| tuple.elems.iter().all(is_wild))
}

/// Whether an `Err(...)` pattern takes any error: `_`, `..` or a name, not one kind, as
/// `Err(RecvTimeoutError::Timeout)`, which an empty arm may well mean to pass over.
fn takes_any_error(pattern: &Pat) -> bool {
    let Pat::TupleStruct(tuple) = pattern else {
        return false;
    };
    let is_any = |element: &Pat| {
        let is_name = matches!(element, Pat::Ident(name) if name.subpat.is_none());
        is_name || matches!(element, Pat::Wild(_) | Pat::Rest(_))
    };
    tuple.elems.iter().all(is_any)
}

fn is_empty_body(body: &Expr) -> bool {
    if let Expr::Block(block) = body {
        return block.block.stmts.is_empty();
    }
    matches!(body, Expr::Tuple(tuple) if tuple.elems.is_empty())
}

const fn is_compound_assignment(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::AddAssign(_)
            | BinOp::SubAssign(_)
            | BinOp::MulAssign(_)
            | BinOp::DivAssign(_)
            | BinOp::RemAssign(_)
            | BinOp::BitXorAssign(_)
            | BinOp::BitAndAssign(_)
            | BinOp::BitOrAssign(_)
            | BinOp::ShlAssign(_)
            | BinOp::ShrAssign(_)
    )
}

impl<'ast> Visit<'ast> for ErrorVisitor {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        self.in_scope(|visitor| visit::visit_item_fn(visitor, node));
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        self.in_scope(|visitor| visit::visit_impl_item_fn(visitor, node));
    }

    fn visit_expr_closure(&mut self, node: &'ast syn::ExprClosure) {
        self.in_scope(|visitor| visit::visit_expr_closure(visitor, node));
    }

    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        if let Expr::Let(condition) = node.cond.as_ref()
            && let Pat::TupleStruct(pattern) = condition.pat.as_ref()
            && pattern.path.is_ident("Ok")
            && node.then_branch.stmts.is_empty()
            && node.else_branch.is_none()
        {
            let message = "`if let Ok(..) = .. {}` drops the error; handle it";
            self.report(place_of(node.if_token.span), Check::R7, message);
        }
        visit::visit_expr_if(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        let function = node.func.to_token_stream().to_string();
        let is_drop = matches!(
            function.as_str(),
            "drop" | "mem :: drop" | "std :: mem :: drop"
        );
        if let (true, Some(argument)) = (is_drop, node.args.first())
            && let Some(name) = self.fallible_call(argument)
        {
            let message = format!("`drop({name}(..))` drops its error; handle it");
            self.report(place_of(node.span()), Check::R7, message);
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_local(&mut self, node: &'ast syn::Local) {
        if let (Pat::Ident(unused), Some(value)) = (&node.pat, &node.init)
            && unused.ident.to_string().starts_with('_')
            && let Some(name) = self.fallible_call(&value.expr)
        {
            let message = format!("`{}` hides the error of `{name}`; handle it", unused.ident);
            self.report(place_of(node.let_token.span), Check::R7, message);
        }
        visit::visit_local(self, node);
    }

    fn visit_arm(&mut self, node: &'ast syn::Arm) {
        if let Some(is_wild) = err_pattern(&node.pat) {
            let place = place_of(node.pat.span());
            if is_empty_body(&node.body) && takes_any_error(&node.pat) {
                self.report(
                    place,
                    Check::R7,
                    "`Err(..) => {}` drops the error; handle it",
                );
            } else if is_wild {
                let message = "`Err(_)` handles every error alike, even ones added later";
                self.report(place, Check::S16, message);
            }
        }
        visit::visit_arm(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        let enum_name = node.ident.to_string();
        if enum_name.ends_with("Error") {
            for variant in &node.variants {
                let place = place_of(variant.ident.span());
                let entry = (enum_name.clone(), variant.ident.to_string(), place);
                self.error_variants.push(entry);
            }
        }
        visit::visit_item_enum(self, node);
    }

    fn visit_pat(&mut self, node: &'ast Pat) {
        self.pattern_depth += 1;
        visit::visit_pat(self, node);
        self.pattern_depth -= 1;
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if let (0, Some(last)) = (self.pattern_depth, node.path.segments.last()) {
            self.constructed.insert(last.ident.to_string());
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
        if let Some(last) = node.path.segments.last() {
            self.constructed.insert(last.ident.to_string());
        }
        visit::visit_expr_struct(self, node);
    }

    fn visit_expr_assign(&mut self, node: &'ast syn::ExprAssign) {
        if is_self_place(&node.left) {
            self.note_self_change(place_of(node.left.span()));
        }
        visit::visit_expr_assign(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if is_compound_assignment(&node.op) && is_self_place(&node.left) {
            self.note_self_change(place_of(node.left.span()));
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        // Visit the receiver and arguments first: `self.items.push(parse(x)?)` fails before
        // the push happens.
        visit::visit_expr_method_call(self, node);
        let is_mutating = MUTATING_METHODS.iter().any(|method| node.method == method);
        let is_field = matches!(node.receiver.as_ref(), Expr::Field(_));
        if is_mutating && is_field && is_self_place(&node.receiver) {
            self.note_self_change(place_of(node.method.span()));
        }
    }

    fn visit_expr_try(&mut self, node: &'ast syn::ExprTry) {
        visit::visit_expr_try(self, node);
        let Some(scope) = self.scopes.last_mut() else {
            return;
        };
        let Some(changed) = scope.self_changed else {
            return;
        };
        if scope.is_reported {
            return;
        }
        scope.is_reported = true;
        let message = format!(
            "`?` can return after `self` changed on line {}, leaving it half-updated; do the \
             fallible work first",
            changed.line
        );
        self.report(place_of(node.question_token.span), Check::S18, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(body: &str) -> Vec<&'static str> {
        let source = format!(
            "fn fails() -> Result<(), String> {{ g() }}\nfn works() -> u8 {{ 1 }}\n\
             fn f(a: u8) {{ {body} }}"
        );
        let file = syn::parse_file(&source).expect("it parses");
        let findings = error_findings(&file);
        findings.iter().map(|found| found.check.id()).collect()
    }

    /// Each way of dropping an error by another name, and beside it one that doesn't.
    #[test]
    fn dropped_errors_are_told_from_handled_ones() {
        for body in [
            "if let Ok(()) = fails() {}",
            "drop(fails());",
            "std::mem::drop(fails());",
            "let _unused = fails();",
        ] {
            assert_eq!(found(body), ["R7"], "{body}");
        }
        for body in [
            "if let Ok(b) = fails() { use_it(b); }",
            "if let Ok(()) = fails() {} else { warn(); }",
            "drop(works());",
            "drop(a);",
            "let _unused = works();",
        ] {
            assert_eq!(found(body), Vec::<&str>::new(), "{body}");
        }
    }
}
