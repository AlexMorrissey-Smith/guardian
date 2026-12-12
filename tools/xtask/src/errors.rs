//! Error-handling checks (R7, S16–S18), which `tidy` runs on each file. The Rust counterpart of
//! zig-guardrails' `tools/errors.zig`. Clippy covers the rest of R7: `unwrap_used`,
//! `let_underscore_must_use`, `unused_result_ok` and, for a function that never fails,
//! `unnecessary_wraps`.
//!
//! - R7: an `Err(...)` arm with an empty body, which drops the error.
//! - S16: an `Err(_)` arm, which handles every error alike, including ones added later.
//! - S17: a variant of an `*Error` enum declared here that nothing in this file constructs.
//! - S18: a `?` that can return after the function changed `self`, leaving it half-updated.
//!   Rust's `Drop` already does what Zig's `errdefer` does for resources; what it can't undo
//!   is a change to state that outlives the call.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: small visitor hooks; `errors_tests.rs` pins each check.

use crate::lint::{Check, Finding, line_of};
use std::collections::BTreeSet;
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
    let mut visitor = ErrorVisitor::default();
    visitor.visit_file(file);
    assert!(visitor.scopes.is_empty());
    let mut findings = visitor.findings;
    for (enum_name, variant, line) in &visitor.error_variants {
        if !visitor.constructed.contains(variant) {
            findings.push(Finding {
                line: *line,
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
    self_changed_line: Option<u32>,
    is_reported: bool,
}

#[derive(Debug, Default)]
struct ErrorVisitor {
    findings: Vec<Finding>,
    /// Variants of `*Error` enums declared in this file: enum, variant, line.
    error_variants: Vec<(String, String, u32)>,
    /// The last segment of every path used as an expression, which is how variants are built.
    constructed: BTreeSet<String>,
    scopes: Vec<Scope>,
    /// Inside a pattern, where syn keeps a path like `ParseError::Empty` as an expression path;
    /// matching a variant isn't constructing it.
    pattern_depth: u32,
}

impl ErrorVisitor {
    fn report(&mut self, line: u32, check: Check, message: impl Into<String>) {
        assert!(line > 0);
        let message = message.into();
        self.findings.push(Finding {
            line,
            check,
            message,
        });
    }

    fn note_self_change(&mut self, line: u32) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.self_changed_line.get_or_insert(line);
        }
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

    fn visit_arm(&mut self, node: &'ast syn::Arm) {
        if let Some(is_wild) = err_pattern(&node.pat) {
            let line = line_of(node.pat.span());
            if is_empty_body(&node.body) {
                self.report(
                    line,
                    Check::R7,
                    "`Err(..) => {}` drops the error; handle it",
                );
            } else if is_wild {
                let message = "`Err(_)` handles every error alike, even ones added later";
                self.report(line, Check::S16, message);
            }
        }
        visit::visit_arm(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        let enum_name = node.ident.to_string();
        if enum_name.ends_with("Error") {
            for variant in &node.variants {
                let line = line_of(variant.ident.span());
                let entry = (enum_name.clone(), variant.ident.to_string(), line);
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
            self.note_self_change(line_of(node.left.span()));
        }
        visit::visit_expr_assign(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if is_compound_assignment(&node.op) && is_self_place(&node.left) {
            self.note_self_change(line_of(node.left.span()));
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
            self.note_self_change(line_of(node.method.span()));
        }
    }

    fn visit_expr_try(&mut self, node: &'ast syn::ExprTry) {
        visit::visit_expr_try(self, node);
        let Some(scope) = self.scopes.last_mut() else {
            return;
        };
        let Some(changed_line) = scope.self_changed_line else {
            return;
        };
        if scope.is_reported {
            return;
        }
        scope.is_reported = true;
        let message = format!(
            "`?` can return after `self` changed on line {changed_line}, leaving it \
             half-updated; do the fallible work first"
        );
        self.report(line_of(node.question_token.span), Check::S18, message);
    }
}

#[cfg(test)]
#[path = "errors_tests.rs"]
mod tests;
