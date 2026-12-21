//! The mutants of a Rust file, for mutation testing: small changes that a test or an assertion
//! should notice, found on `syn`'s tree. Binary operators swap (`<` and `<=`, `==` and `!=`,
//! `&&` and `||`, `+` and `-`), and so do the literals `0` and `1`. A whole function body is
//! replaced too, as cargo-mutants does, which finds functions no test calls: a `bool`
//! function's body becomes `{ true }` and `{ false }`, and a function that returns nothing gets
//! an empty one.
//!
//! The checks themselves aren't mutated: test code (`#[cfg(test)]` modules, `#[test]`
//! functions, test files), compile-time code (`const` and `static` items), and the arguments of
//! macros, which hold `assert!`'s conditions.
//!
//! R1 exception: syn's `Visit` walks the syntax tree by recursion. `lexer::nesting` bounds how
//! deep a file that gets here can nest.
//! R5 exception: most functions are small visitor hooks; the tests pin what each finds.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::visitor::is_test_code;
use crate::mutate::{Kind, Mutant};
use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{BinOp, Block, ReturnType, Signature, Type};

/// The changes to try in the file at `path`; none in a test file, or in one that syn can't read.
pub fn mutants(path: &str, text: &str) -> Vec<Mutant> {
    if super::is_test_file(path) {
        return Vec::new();
    }
    let found = super::on_deep_stack(text, || {
        let file = syn::parse_file(text).ok()?;
        let mut finder = Finder {
            text,
            skip_depth: 0,
            functions: Vec::new(),
            mutants: Vec::new(),
        };
        finder.visit_file(&file);
        Some(finder.mutants)
    });
    let mut mutants = found.ok().flatten().unwrap_or_default();
    mutants.sort_by_key(|mutant| (mutant.start, mutant.end));
    mutants
}

/// The modules in files of their own that only tests use: each `#[cfg(test)] mod name;` at the
/// top of a file, by its `#[path]` if it has one.
pub fn test_modules(text: &str) -> Vec<String> {
    // Most files have none, and then nothing is parsed.
    if !text.contains("cfg(test)") {
        return Vec::new();
    }
    let found = super::on_deep_stack(text, || {
        let file = syn::parse_file(text).ok()?;
        let modules = file.items.iter().filter_map(|item| {
            let syn::Item::Mod(module) = item else {
                return None;
            };
            let is_support = module.content.is_none() && is_test_code(&module.attrs);
            is_support.then(|| path_attribute(module).unwrap_or_else(|| module.ident.to_string()))
        });
        Some(modules.collect())
    });
    found.ok().flatten().unwrap_or_default()
}

fn path_attribute(module: &syn::ItemMod) -> Option<String> {
    module.attrs.iter().find_map(|attribute| {
        let named = attribute.meta.require_name_value().ok()?;
        let syn::Expr::Lit(literal) = &named.value else {
            return None;
        };
        let syn::Lit::Str(path) = &literal.lit else {
            return None;
        };
        named.path.is_ident("path").then(|| path.value())
    })
}

/// A function around the current node: its name, and its first and last line.
struct Function {
    name: String,
    lines: (usize, usize),
}

struct Finder<'a> {
    text: &'a str,
    /// Inside test code or compile-time code, where nothing is mutated.
    skip_depth: u32,
    /// The functions around the current node, innermost last.
    functions: Vec<Function>,
    mutants: Vec<Mutant>,
}

fn is_bool(returned: &Type) -> bool {
    matches!(returned, Type::Path(path) if path.path.is_ident("bool"))
}

/// A body without its spaces, to tell whether it already is its replacement.
fn compact(body: &str) -> String {
    body.split_whitespace().collect()
}

impl Finder<'_> {
    fn skipping(&mut self, skip: bool, visit_inside: impl FnOnce(&mut Self)) {
        self.skip_depth += u32::from(skip);
        visit_inside(self);
        assert!(
            self.skip_depth >= u32::from(skip),
            "each visit undoes its own"
        );
        self.skip_depth -= u32::from(skip);
    }

    /// Visits the function `signature` heads, after the mutants that replace its body.
    fn function(
        &mut self,
        skip: bool,
        (signature, block): (&Signature, &Block),
        visit_inside: impl FnOnce(&mut Self),
    ) {
        assert!(block.span().end().line >= signature.span().start().line);
        self.functions.push(Function {
            name: signature.ident.to_string(),
            // From its `fn`, as an edit of its comments changes nothing a test sees.
            lines: (signature.span().start().line, block.span().end().line),
        });
        self.skipping(skip, |finder| {
            finder.add_bodies(signature, block);
            visit_inside(finder);
        });
        self.functions.pop();
    }

    /// Records a mutant of the token at `span`, if the text there is `original`.
    fn add(&mut self, span: Span, original: &str, replacement: &str, kind: Kind) {
        if self.text.get(span.byte_range()) == Some(original) {
            self.push(span, replacement, kind);
        }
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
        let replacements: &[&str] = match &signature.output {
            ReturnType::Default => &["{}"],
            ReturnType::Type(_, returned) if is_bool(returned) => &["{ true }", "{ false }"],
            ReturnType::Type(..) => &[],
        };
        let body = self.text.get(block.span().byte_range());
        let body = compact(body.unwrap_or_default());
        for replacement in replacements {
            // A body that already is the replacement gives a mutant no test can catch.
            if body != compact(replacement) {
                self.push(block.span(), replacement, Kind::DefaultReturn);
            }
        }
    }

    fn push(&mut self, span: Span, replacement: &str, kind: Kind) {
        let range = span.byte_range();
        if self.skip_depth > 0 || range.is_empty() {
            return; // Not product code, or made by no text of its own.
        }
        let line_start = self.text[..range.start].rfind('\n').map_or(0, |at| at + 1);
        let function = self.functions.last();
        self.mutants.push(Mutant {
            line: span.start().line,
            column: self.text[line_start..range.start].chars().count() + 1,
            start: range.start,
            end: range.end,
            original: self.text[range].to_owned(),
            replacement: replacement.to_owned(),
            kind,
            function: function.map(|function| function.lines),
            owner: function.map_or_else(|| "file".to_owned(), |function| function.name.clone()),
        });
    }
}

/// The operator a binary operator becomes, with its text. Compound assignments (`+=`) and
/// bitwise operators aren't mutated, as in Zig.
fn replacement(op: &BinOp) -> Option<(&'static str, &'static str, Kind)> {
    match op {
        BinOp::Lt(_) => Some(("<", "<=", Kind::Comparison)),
        BinOp::Le(_) => Some(("<=", "<", Kind::Comparison)),
        BinOp::Gt(_) => Some((">", ">=", Kind::Comparison)),
        BinOp::Ge(_) => Some((">=", ">", Kind::Comparison)),
        BinOp::Eq(_) => Some(("==", "!=", Kind::Equality)),
        BinOp::Ne(_) => Some(("!=", "==", Kind::Equality)),
        BinOp::And(_) => Some(("&&", "||", Kind::Logic)),
        BinOp::Or(_) => Some(("||", "&&", Kind::Logic)),
        BinOp::Add(_) => Some(("+", "-", Kind::Arithmetic)),
        BinOp::Sub(_) => Some(("-", "+", Kind::Arithmetic)),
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
        self.function(skip, (&node.sig, &node.block), |finder| {
            visit::visit_item_fn(finder, node);
        });
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        let skip = is_test_code(&node.attrs);
        self.function(skip, (&node.sig, &node.block), |finder| {
            visit::visit_impl_item_fn(finder, node);
        });
    }

    fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
        let skip = is_test_code(&node.attrs);
        match &node.default {
            Some(block) => self.function(skip, (&node.sig, block), |finder| {
                visit::visit_trait_item_fn(finder, node);
            }),
            None => visit::visit_trait_item_fn(self, node),
        }
    }

    // No mutant in what the compiler works out: a change there can fail to compile, or change
    // every use at once.
    fn visit_item_const(&mut self, _: &'ast syn::ItemConst) {}

    fn visit_item_static(&mut self, _: &'ast syn::ItemStatic) {}

    fn visit_impl_item_const(&mut self, _: &'ast syn::ImplItemConst) {}

    fn visit_expr_const(&mut self, _: &'ast syn::ExprConst) {}

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if let Some((original, replaced, kind)) = replacement(&node.op) {
            self.add(node.op.span(), original, replaced, kind);
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_lit_int(&mut self, node: &'ast syn::LitInt) {
        let text = node.to_string();
        match text.as_str() {
            "0" => self.add(node.span(), "0", "1", Kind::Constant),
            "1" => self.add(node.span(), "1", "0", Kind::Constant),
            _ => {}
        }
        visit::visit_lit_int(self, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Code in a module or an `impl` is mutated; what the compiler works out isn't, and neither
    /// is the body of a `const` or an async function.
    #[test]
    fn mutants_are_found_in_modules_and_impls() {
        let count = |source: &str| mutants("src/lib.rs", source).len();
        assert_eq!(count("mod a { fn f(n: u8) -> u8 { n + 2 } }"), 1);
        assert_eq!(count("impl A { fn f(n: u8) -> u8 { n + 2 } }"), 1);
        assert_eq!(count("impl A { const N: u8 = 1; }"), 0);
        assert_eq!(count("static N: u8 = 1 + 1;"), 0);
        assert_eq!(count("fn f() -> u8 { const { 1 + 1 } }"), 0);
        assert_eq!(count("const fn f() -> bool { n() }"), 0);
        assert_eq!(count("async fn f() -> bool { n() }"), 0);
    }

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
        let replacements = found.iter().map(|mutant| mutant.replacement.as_str());
        let replacements: Vec<&str> = replacements.collect();
        assert_eq!(
            replacements,
            ["{ true }", "{ false }", "<=", "||", "!=", "1", "{}"]
        );
        assert_eq!(found[0].owner, "f");
        assert_eq!(found[0].kind, Kind::DefaultReturn);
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
        let found = mutants("src/main.rs", source);
        let replacements: Vec<&str> = found
            .iter()
            .map(|mutant| mutant.replacement.as_str())
            .collect();
        assert_eq!(replacements, ["{ false }"]);
    }

    /// Only a module in a file of its own, which only tests compile, is named; one whose file
    /// has another name is by that.
    #[test]
    fn test_modules_are_found() {
        let source = "mod a;\n#[cfg(test)]\nmod testing;\n#[cfg(test)]\nmod tests { fn f() {} }\n\
                      #[cfg(test)]\n#[path = \"more/extra.rs\"]\nmod b;\n";
        assert_eq!(test_modules(source), ["testing", "more/extra.rs"]);
        assert_eq!(test_modules("mod testing;\n"), Vec::<String>::new());
    }

    /// A trait's default method is a function like any other.
    #[test]
    fn default_methods_are_mutated() {
        let found = mutants(
            "src/lib.rs",
            "trait T { fn f(&self) -> bool { self.n() < 2 } }\n",
        );
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().all(|mutant| mutant.owner == "f"));
    }

    #[test]
    fn test_files_have_no_mutants() {
        assert_eq!(mutants("tests/it.rs", "fn f() -> bool { 1 < 2 }"), []);
    }
}
