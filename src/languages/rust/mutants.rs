//! The mutants of a Rust file, for mutation testing: the same one-token changes as Zig's,
//! found on `syn`'s tree. Binary operators flip (`<` to `<=`, `==` to `!=`, `&&` to `||`,
//! `+` to `-`), and the literals `0` and `1` swap. A whole function body is replaced too, as
//! cargo-mutants does, which finds functions no test calls: a `bool` function's body becomes
//! `{ true }` and `{ false }`, and a function returning nothing gets an empty body. The checks themselves aren't mutated: test
//! code (`#[cfg(test)]` modules, `#[test]` functions, test files), compile-time code (`const`
//! and `static` items), and macro arguments, which hold `assert!` conditions.
//!
//! R1 exception: syn's `Visit` walks the syntax tree recursively. rustc limits how deeply source
//! can nest.

use crate::mutate::Mutant;
use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, BinOp, Block, ReturnType, Signature, Type};

pub fn mutants(path: &str, text: &str) -> Vec<Mutant> {
    if super::is_test_file(path) {
        return Vec::new();
    }
    let Ok(file) = syn::parse_file(text) else {
        return Vec::new();
    };
    let mut finder = Finder {
        text,
        ..Finder::default()
    };
    finder.visit_file(&file);
    finder.mutants.sort_by_key(|mutant| mutant.start);
    finder.mutants
}

#[derive(Debug, Default)]
struct Finder<'a> {
    text: &'a str,
    /// Inside test code or compile-time code, where nothing is mutated.
    skip_depth: u32,
    /// The first and last line of each function around the current node, innermost last.
    functions: Vec<(usize, usize)>,
    mutants: Vec<Mutant>,
}

fn is_test_code(attrs: &[Attribute]) -> bool {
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

fn is_bool(returned: &Type) -> bool {
    matches!(returned, Type::Path(path) if path.path.is_ident("bool"))
}

fn lines_of(span: Span) -> (usize, usize) {
    (span.start().line, span.end().line)
}

impl Finder<'_> {
    fn skipping(&mut self, skip: bool, visit_inside: impl FnOnce(&mut Self)) {
        self.skip_depth += u32::from(skip);
        visit_inside(self);
        self.skip_depth -= u32::from(skip);
    }

    fn in_function(&mut self, span: Span, skip: bool, visit_inside: impl FnOnce(&mut Self)) {
        self.functions.push(lines_of(span));
        self.skipping(skip, visit_inside);
        self.functions.pop();
    }

    /// Records a mutant of the token at `span`, if the text there is `original`.
    fn add(&mut self, span: Span, original: &str, replacement: &'static str) {
        if self.text.get(span.byte_range()) != Some(original) {
            return; // Locations aren't tracked (a fuzz build), or the span isn't the token.
        }
        self.push(span, original.to_owned(), replacement);
    }

    /// Records mutants that replace a function's whole body, for the return types whose
    /// replacement is sure to compile.
    fn add_bodies(&mut self, signature: &Signature, block: &Block) {
        // `main` runs outside the tests; an async or const body's replacement may not
        // type-check.
        if signature.ident == "main"
            || signature.asyncness.is_some()
            || signature.constness.is_some()
        {
            return;
        }
        let replacements: &[&'static str] = match &signature.output {
            ReturnType::Default => &["{}"],
            ReturnType::Type(_, returned) if is_bool(returned) => &["{ true }", "{ false }"],
            ReturnType::Type(..) => &[],
        };
        let Some(body) = self.text.get(block.span().byte_range()) else {
            return;
        };
        if body.is_empty() {
            return; // Locations aren't tracked (a fuzz build).
        }
        let compact: String = body.split_whitespace().collect();
        for &replacement in replacements {
            // A body that already is the replacement gives a mutant no test can catch.
            if compact != replacement.split_whitespace().collect::<String>() {
                let label = format!("fn {} {{ … }}", signature.ident);
                self.push(block.span(), label, replacement);
            }
        }
    }

    fn push(&mut self, span: Span, original: String, replacement: &'static str) {
        if self.skip_depth > 0 {
            return;
        }
        let range = span.byte_range();
        let line_start = self.text[..range.start].rfind('\n').map_or(0, |at| at + 1);
        self.mutants.push(Mutant {
            line: span.start().line.max(1),
            column: self.text[line_start..range.start].chars().count() + 1,
            start: range.start,
            end: range.end,
            original,
            replacement,
            function: self.functions.last().copied(),
        });
    }
}

/// The operator a binary operator becomes, with its text. Compound assignments (`+=`) and
/// bitwise operators aren't mutated, as in Zig.
fn replacement(op: &BinOp) -> Option<(&'static str, &'static str)> {
    match op {
        BinOp::Lt(_) => Some(("<", "<=")),
        BinOp::Le(_) => Some(("<=", "<")),
        BinOp::Gt(_) => Some((">", ">=")),
        BinOp::Ge(_) => Some((">=", ">")),
        BinOp::Eq(_) => Some(("==", "!=")),
        BinOp::Ne(_) => Some(("!=", "==")),
        BinOp::And(_) => Some(("&&", "||")),
        BinOp::Or(_) => Some(("||", "&&")),
        BinOp::Add(_) => Some(("+", "-")),
        BinOp::Sub(_) => Some(("-", "+")),
        // `BinOp` is non-exhaustive: an operator syn adds later isn't mutated.
        BinOp::Mul(_)
        | BinOp::Div(_)
        | BinOp::Rem(_)
        | BinOp::BitXor(_)
        | BinOp::BitAnd(_)
        | BinOp::BitOr(_)
        | BinOp::Shl(_)
        | BinOp::Shr(_)
        | BinOp::AddAssign(_)
        | BinOp::SubAssign(_)
        | BinOp::MulAssign(_)
        | BinOp::DivAssign(_)
        | BinOp::RemAssign(_)
        | BinOp::BitXorAssign(_)
        | BinOp::BitAndAssign(_)
        | BinOp::BitOrAssign(_)
        | BinOp::ShlAssign(_)
        | BinOp::ShrAssign(_)
        | _ => None,
    }
}

impl<'ast> Visit<'ast> for Finder<'_> {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        self.skipping(is_test_code(&node.attrs), |finder| {
            visit::visit_item_mod(finder, node);
        });
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        let skip = is_test_code(&node.attrs);
        self.in_function(node.span(), skip, |finder| {
            finder.add_bodies(&node.sig, &node.block);
            visit::visit_item_fn(finder, node);
        });
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        let skip = is_test_code(&node.attrs);
        self.in_function(node.span(), skip, |finder| {
            finder.add_bodies(&node.sig, &node.block);
            visit::visit_impl_item_fn(finder, node);
        });
    }

    fn visit_item_const(&mut self, node: &'ast syn::ItemConst) {
        self.skipping(true, |finder| visit::visit_item_const(finder, node));
    }

    fn visit_item_static(&mut self, node: &'ast syn::ItemStatic) {
        self.skipping(true, |finder| visit::visit_item_static(finder, node));
    }

    fn visit_impl_item_const(&mut self, node: &'ast syn::ImplItemConst) {
        self.skipping(true, |finder| visit::visit_impl_item_const(finder, node));
    }

    fn visit_expr_const(&mut self, node: &'ast syn::ExprConst) {
        self.skipping(true, |finder| visit::visit_expr_const(finder, node));
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if let Some((original, replaced)) = replacement(&node.op) {
            self.add(node.op.span(), original, replaced);
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_lit_int(&mut self, node: &'ast syn::LitInt) {
        let text = node.to_string();
        match text.as_str() {
            "0" => self.add(node.span(), "0", "1"),
            "1" => self.add(node.span(), "1", "0"),
            _ => {}
        }
        visit::visit_lit_int(self, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checks aren't mutated (tests, `const`, `assert!` arguments), nor a unary minus.
    /// `f`'s body is replaced whole, and line 2's four tokens change; `g` keeps only the
    /// mutant that empties its body.
    #[test]
    fn mutants_skip_checks() {
        let source = "\
fn f(a: i32, b: i32) -> bool {
    a < b && -a == 0
}
fn g(a: i32) { assert!(a > 0); }
const LIMIT: u32 = 1 + 1;
#[test]
fn helper() { assert!(1 < 2); }
#[cfg(test)]
mod tests { fn t() -> bool { 1 == 0 } }
";
        let found = mutants("src/lib.rs", source);
        let replacements: Vec<&str> = found.iter().map(|mutant| mutant.replacement).collect();
        assert_eq!(
            replacements,
            ["{ true }", "{ false }", "<=", "||", "!=", "1", "{}"]
        );
        assert_eq!(found[0].original, "fn f { … }");
        assert_eq!((found[0].line, found[0].column), (1, 30));
        assert!(
            found[..6]
                .iter()
                .all(|mutant| mutant.function == Some((1, 3)))
        );
        assert_eq!(&source[found[2].start..found[2].end], "<");
        assert_eq!(found[2].column, 7);
        assert_eq!(found[6].line, 4);
    }

    /// Bodies that already are the replacement, `main`, and other return types keep their
    /// bodies.
    #[test]
    fn bodies_replaced_only_where_they_compile() {
        let source =
            "fn main() { run(); }\nfn yes() -> bool { true }\nfn n() -> u8 { 2 }\nfn e() {}\n";
        let replacements: Vec<&str> = mutants("src/main.rs", source)
            .iter()
            .map(|mutant| mutant.replacement)
            .collect();
        assert_eq!(replacements, ["{ false }"]);
    }

    #[test]
    fn test_files_have_no_mutants() {
        assert_eq!(mutants("tests/it.rs", "fn f() -> bool { 1 < 2 }"), []);
    }
}
