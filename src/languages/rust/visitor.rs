//! The walk over a Rust file that most checks are made in.
//!
//! R1 follows calls to `name()`, `Self::name()`, `Type::name()` and `self.name()`, each keyed by
//! module and impl type, so methods of different types that share a name stay apart.
//!
//! R1 exception: syn's `Visit` walks the syntax tree by recursion. `lexer::nesting` bounds how
//! deep a file that gets here can nest.
//! R5 exception: most functions are small visitor hooks; the fixtures pin each check.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::checks::{Check, Finding, Place, Settings, place_of};
use super::expressions::{
    Arguments, expect_names_a_rule, first_string_literal, is_proof, local_words, macro_arguments,
    tautology, words,
};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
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
/// R2: iterators with no end, unless a `.take(LIMIT)` bounds them: std's, from `std::iter`,
/// each with the number of arguments it takes. A `repeat` with two isn't std's.
const ENDLESS_ITERATOR_FUNCTIONS: [(&str, usize); 4] = [
    ("repeat", 1),
    ("repeat_with", 1),
    ("from_fn", 1),
    ("successors", 2),
];
/// R2: channels with no capacity. `std::sync::mpsc::channel()` takes no capacity argument.
const UNBOUNDED_CHANNELS: [&str; 2] = ["unbounded_channel", "unbounded"];
/// More nested groups in one `use` than any real file has.
const USE_TREES_MAX: usize = 100_000;
/// R8: std's reflection, from `std::any`.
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

fn close_of(block: &Block) -> u32 {
    place_of(block.brace_token.span.close()).line
}

/// Whether these attributes make an item test code: `#[test]`, another crate's such as
/// `#[tokio::test]`, or `#[cfg(test)]`.
pub fn is_test_code(attrs: &[Attribute]) -> bool {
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

/// Whether these attributes make a function a benchmark, `#[bench]` or another crate's.
/// Only a harness runs it, so it is no more product code than a test is.
pub fn is_benchmark(attrs: &[Attribute]) -> bool {
    let mut names = attrs.iter().filter_map(|attr| attr.path().segments.last());
    names.any(|last| last.ident == "bench")
}

/// The fields of each struct whose type holds memory of its own, as `(struct, field)`. A clone
/// of one allocates (R3). A clone of an `Rc` or `Arc` only counts.
#[derive(Debug, Default)]
struct Owned {
    fields: BTreeSet<(String, String)>,
}

impl<'ast> Visit<'ast> for Owned {
    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        for field in &node.fields {
            let (Some(name), Type::Path(path)) = (&field.ident, &field.ty) else {
                continue;
            };
            let last = path.path.segments.last().map(|last| last.ident.to_string());
            let last = last.unwrap_or_default();
            if ALLOCATING_TYPES.contains(&last.as_str()) && last != "Rc" && last != "Arc" {
                self.fields
                    .insert((node.ident.to_string(), name.to_string()));
            }
        }
    }
}

/// A function being visited. Functions nest, so the visitor keeps a stack of these.
#[derive(Debug, Default)]
struct Frame {
    name: String,
    place: Place,
    is_test: bool,
    assertion_count: u32,
    /// The function's name qualified by module and impl type, like `queue::Queue::push`.
    key: String,
    /// The names its parameters, `let`s, closures and patterns bind so far. A call to one, such
    /// as a closure in `let run = |x| ...`, isn't a call to a function of that name (R1).
    locals: BTreeSet<String>,
    /// What S28 has said it reaches, such as "the clock": each is said once.
    sources: BTreeSet<&'static str>,
}

#[derive(Debug)]
pub struct FunctionSummary {
    pub place: Place,
    pub line_count: u32,
    pub assertion_count: u32,
    pub is_test: bool,
}

#[derive(Debug, Default)]
pub struct CallSite {
    pub place: Place,
    pub callees: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct Visitor {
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
    /// What this file's structs own, found before the walk: a struct can follow its `impl`.
    owned: Owned,
    /// `unreachable!` calls outside tests whose message is too short to be a proof.
    /// A comment on the line or above may still give the proof; `checks::check` looks.
    unproven_unreachable: Vec<Place>,
    /// `while` loops outside tests whose shape doesn't show their end. A comment or an assertion
    /// above may; `checks::check` looks (S26).
    unclear_loops: Vec<Place>,
    /// Calls between functions, keyed by qualified name (see `Frame::key`), for R1.
    calls: BTreeMap<String, CallSite>,
    /// Each name a `use` brings in, with its whole path: `repeat` from `use app::fuzz::repeat`
    /// is `app`, `fuzz`, `repeat`. A bare `repeat` or `Any` is std's unless this says it is
    /// another module's (R2, R8). S28 follows a call's first name through it.
    imports: BTreeMap<String, Vec<String>>,
    findings: Vec<Finding>,
}

/// What a walk over one file saw.
#[derive(Debug)]
pub struct Seen {
    pub functions: Vec<FunctionSummary>,
    pub unproven_unreachable: Vec<Place>,
    pub unclear_loops: Vec<Place>,
    pub calls: BTreeMap<String, CallSite>,
    pub findings: Vec<Finding>,
}

impl Visitor {
    pub fn new(file: &syn::File, is_test_file: bool, settings: Settings) -> Visitor {
        let mut owned = Owned::default();
        owned.visit_file(file);
        Visitor {
            is_test_file,
            settings,
            owned,
            ..Visitor::default()
        }
    }

    pub fn finish(self) -> Seen {
        assert!(self.frames.is_empty());
        assert_eq!(self.impl_types, Vec::<String>::new());
        Seen {
            functions: self.functions,
            unproven_unreachable: self.unproven_unreachable,
            unclear_loops: self.unclear_loops,
            calls: self.calls,
            findings: self.findings,
        }
    }

    /// A setup function's name: it may allocate (R3).
    fn is_setup_name(&self, name: &str) -> bool {
        crate::languages::is_setup_name(&self.settings.setup_prefixes, name)
    }

    fn report(&mut self, place: Place, check: Check, message: impl Into<String>) {
        assert!(place.line > 0);
        self.findings.push(Finding {
            place,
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
        let place = place_of(signature.fn_token.span);
        let name = signature.ident.to_string();
        let is_test = self.in_test() || is_test_code(attrs) || is_benchmark(attrs);
        for attr in attrs {
            let attr_words = words(attr.path());
            if attr_words.iter().any(|word| word.starts_with("proc_macro")) {
                self.report(place, Check::R8, "procedural macro");
            }
        }
        if matches!(vis, Visibility::Public(_)) && name != "main" {
            self.check_error_type(place, signature);
        }
        self.check_parameters(signature);
        if self.trait_impl_depth == 0 {
            self.check_name(place, &name);
        }
        let is_setup_name = self.is_setup_name(&name);
        if is_setup_name && name.contains("_and_") && !is_test {
            let message = format!("`{name}` is setup that also does other work; split the two");
            self.report(place, Check::R3, message);
        }
        let key = self.qualify(owner, &name);
        self.calls.entry(key.clone()).or_default().place = place;
        self.frames.push(Frame {
            name,
            place,
            is_test,
            assertion_count: 0,
            key,
            locals: BTreeSet::new(),
            sources: BTreeSet::new(),
        });
    }

    fn leave_function(&mut self, close: u32) {
        let frame = self
            .frames
            .pop()
            .expect("every leave_function follows an enter_function");
        assert!(close >= frame.place.line);
        let line_count = close - frame.place.line + 1;
        let maximum = self.settings.function_lines_max;
        if line_count > maximum {
            let message = format!("function is {line_count} lines; the limit is {maximum}");
            self.report(frame.place, Check::R4, message);
        } else if line_count >= self.settings.function_lines_near {
            self.report(
                frame.place,
                Check::S1,
                format!("function is {line_count} lines"),
            );
        }
        self.functions.push(FunctionSummary {
            place: frame.place,
            line_count,
            assertion_count: frame.assertion_count,
            is_test: frame.is_test,
        });
    }

    /// R7: a public function names its errors, so callers can see what they must handle.
    fn check_error_type(&mut self, place: Place, signature: &Signature) {
        let syn::ReturnType::Type(_, output) = &signature.output else {
            return;
        };
        let output_words = words(output);
        let has = |name: &str| output_words.iter().any(|word| word == name);
        let is_boxed_error = has("dyn") && has("Error");
        if is_boxed_error || has("anyhow") || has("eyre") {
            self.report(
                place,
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
                self.report(place_of(parameter.span()), Check::S7, message);
            }
            previous = Some(type_text);
        }
    }

    /// S9 and S10: names carry meaning, units and qualifiers go last.
    fn check_name(&mut self, place: Place, name: &str) {
        let lower = name.to_lowercase();
        for word in lower.split('_') {
            if ABBREVIATIONS.contains(&word) {
                self.report(
                    place,
                    Check::S9,
                    format!("`{name}`: `{word}` is an abbreviation"),
                );
            }
        }
        if lower.starts_with("max_") || lower.starts_with("min_") {
            let message = format!("`{name}`: put `max` or `min` last");
            self.report(place, Check::S10, message);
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
    /// `Self::name()` or `Type::name()`. Longer paths lead to other modules, which `lint` can't
    /// see, so they give `None`.
    fn resolve_call(&self, segments: &[String]) -> Option<String> {
        match segments {
            [name]
                if self
                    .frames
                    .last()
                    .is_some_and(|frame| frame.locals.contains(name)) =>
            {
                None
            }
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

    /// Whether `name`, called as `owner::name` or bare, is the one from std's `module`: its
    /// owner is that module, or it has none and no `use` brings it from another module.
    fn is_std(&self, owner: Option<&str>, name: &str, module: &str) -> bool {
        match owner {
            Some(owner) => owner == module,
            None => self
                .imports
                .get(name)
                .is_none_or(|path| path.iter().rev().nth(1).is_some_and(|from| from == module)),
        }
    }

    /// Records the names a `use` tree brings in, each with its path.
    fn record_use(&mut self, root: &syn::UseTree) {
        let mut pending: Vec<(&syn::UseTree, Vec<String>)> = vec![(root, Vec::new())];
        for _ in 0..USE_TREES_MAX {
            let Some((tree, mut parent)) = pending.pop() else {
                return;
            };
            match tree {
                syn::UseTree::Path(path) => {
                    parent.push(path.ident.to_string());
                    pending.push((&path.tree, parent));
                }
                syn::UseTree::Name(name) => self.record_import(None, &name.ident, parent),
                syn::UseTree::Rename(rename) => {
                    self.record_import(Some(&rename.rename), &rename.ident, parent);
                }
                syn::UseTree::Group(group) => {
                    pending.extend(group.items.iter().map(|item| (item, parent.clone())));
                }
                syn::UseTree::Glob(_) => {}
            }
        }
    }

    /// `use std::fs::{self}` brings in `fs`, the module that `self` is.
    fn record_import(
        &mut self,
        renamed: Option<&syn::Ident>,
        ident: &syn::Ident,
        mut path: Vec<String>,
    ) {
        if ident != "self" {
            path.push(ident.to_string());
        }
        let name = renamed.map(ToString::to_string);
        if let Some(name) = name.or_else(|| path.last().cloned()) {
            self.imports.insert(name, path);
        }
    }

    /// S28, outside tests and `main`, which is where the real ones are made. Each function is
    /// told once of each thing it reaches. `is_fixed` says the first argument is written out: a
    /// path or an address that the caller chose is one that a test can choose.
    fn check_source(&mut self, place: Place, segments: &[String], is_fixed: bool) {
        if self.in_test() || self.frames.iter().any(|frame| frame.name == "main") {
            return;
        }
        let Some((first, rest)) = segments.split_first() else {
            return;
        };
        let start = self
            .imports
            .get(first)
            .map_or(std::slice::from_ref(first), Vec::as_slice);
        let path: Vec<&str> = start.iter().chain(rest).map(String::as_str).collect();
        let Some(source) = super::sources::reached(&path) else {
            return;
        };
        if source.is_by_name && !is_fixed {
            return;
        }
        let what = source.what;
        let is_new = self
            .frames
            .last_mut()
            .is_some_and(|frame| frame.sources.insert(what));
        if is_new {
            let message = format!("reaches {what} directly, so no test can choose what it gives");
            self.report(place, Check::S28, message);
        }
    }

    /// R3: allocation outside setup. Test code may allocate.
    fn check_allocation(&mut self, place: Place, what: &str) {
        let Some(frame) = self.frames.last() else {
            return;
        };
        let may_allocate = self.is_setup_name(&frame.name);
        if may_allocate || self.in_test() {
            return;
        }
        let message = format!("`{what}` allocates outside new/init; reserve it in setup");
        self.report(place, Check::R3, message);
    }

    /// R3 for `self.cells.clone()`, where the struct is in this file and its field a `Vec`, say.
    /// A type's own `clone` is what its callers answer for.
    fn check_clone(&mut self, node: &syn::ExprMethodCall) {
        let Expr::Field(field) = node.receiver.as_ref() else {
            return;
        };
        let syn::Member::Named(name) = &field.member else {
            return;
        };
        let is_self = matches!(field.base.as_ref(), Expr::Path(base) if base.path.is_ident("self"));
        let is_own = self
            .frames
            .last()
            .is_some_and(|frame| frame.name == "clone");
        let Some(impl_type) = self.impl_types.last().filter(|_| is_self && !is_own) else {
            return;
        };
        let key = (impl_type.clone(), name.to_string());
        if node.method == "clone" && self.owned.fields.contains(&key) {
            let what = format!("self.{name}.clone()");
            self.check_allocation(place_of(node.method.span()), &what);
        }
    }

    /// R2 and R3 for a call like `Vec::with_capacity(n)` or `mpsc::channel()`.
    fn check_call_path(&mut self, place: Place, segments: &[String], argument_count: usize) {
        let Some(last) = segments.last().map(String::as_str) else {
            return;
        };
        let owner = segments
            .len()
            .checked_sub(2)
            .map(|index| segments[index].as_str());
        if owner.is_some_and(|owner| ALLOCATING_TYPES.contains(&owner)) {
            self.check_allocation(place, &segments.join("::"));
        }
        let is_std_channel = last == "channel" && owner == Some("mpsc") && argument_count == 0;
        if is_std_channel || UNBOUNDED_CHANNELS.contains(&last) {
            let message = "unbounded channel; use a bounded one, like `mpsc::sync_channel(LIMIT)`";
            self.report(place, Check::R2, message);
        }
        if ENDLESS_ITERATOR_FUNCTIONS.contains(&(last, argument_count))
            && self.is_std(owner, last, "iter")
            && self.take_depth == 0
        {
            let message = format!("`{last}` never ends; add `.take(LIMIT)`");
            self.report(place, Check::R2, message);
        }
    }

    /// R1: a type that contains itself. Its drop, clone, debug and comparison code recurse, and
    /// a long enough chain overflows the stack. Link values by index into an array instead.
    fn check_recursive_type(&mut self, ident: &syn::Ident, body: &impl ToTokens) {
        let name = ident.to_string();
        let contains_itself = local_words(body)
            .iter()
            .any(|word| *word == name || word == "Self");
        if contains_itself {
            let message = format!("`{name}` contains itself; link values by index instead");
            self.report(place_of(ident.span()), Check::R1, message);
        }
    }

    /// Not an expression list, like `vec![0; n]`: its contents go unchecked.
    fn visit_macro_arguments(&mut self, arguments: Option<&Arguments>, is_assert: bool) {
        let Some(arguments) = arguments else {
            return;
        };
        if is_assert {
            check_compound_assertion(self, arguments.first());
        }
        for argument in arguments {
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
            self.report(place_of(head.if_token.span), Check::S4, message);
        }
    }
}

/// A string literal, or a reference to one.
fn is_string(argument: &Expr) -> bool {
    let mut value = argument;
    if let Expr::Reference(reference) = argument {
        value = &reference.expr;
    }
    matches!(value, Expr::Lit(literal) if matches!(literal.lit, syn::Lit::Str(_)))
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
        let place = place_of(binary.op.span());
        visitor.report(
            place,
            Check::R12,
            "compound assertion; split it into one per condition",
        );
    }
}

impl<'ast> Visit<'ast> for Visitor {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        self.enter_function(&node.attrs, &node.vis, &node.sig, None);
        visit::visit_item_fn(self, node);
        self.leave_function(close_of(&node.block));
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        let owner = self.impl_types.last().cloned();
        self.enter_function(&node.attrs, &node.vis, &node.sig, owner.as_deref());
        visit::visit_impl_item_fn(self, node);
        self.leave_function(close_of(&node.block));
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
        let is_test_module = is_test_code(&node.attrs);
        self.test_module_depth += u32::from(is_test_module);
        self.module_path.push(node.ident.to_string());
        visit::visit_item_mod(self, node);
        self.module_path.pop();
        self.test_module_depth -= u32::from(is_test_module);
    }

    fn visit_block(&mut self, node: &'ast Block) {
        self.findings.append(&mut super::tested::just_set(node));
        visit::visit_block(self, node);
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        let place = place_of(node.loop_token.span);
        self.report(
            place,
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
                place_of(node.while_token.span),
                Check::R2,
                "`while true` has no bound",
            );
        } else if !self.in_test() && !super::loops::is_counted(node) {
            self.unclear_loops.push(place_of(node.while_token.span));
        }
        visit::visit_expr_while(self, node);
    }

    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        self.visit_if_chain(node);
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        let mut items = node.expr.as_ref();
        if let Expr::Paren(inner) = items {
            items = &inner.expr;
        }
        let place = place_of(node.for_token.span);
        if let Expr::Range(range) = items
            && let Some(end) = &range.end
            && super::loops::is_out_of_reach(end)
        {
            let message = "this `for` can't get to its end; give it a limit it could reach";
            self.report(place, Check::R2, message);
        }
        if let Expr::Range(range) = items
            && range.end.is_none()
        {
            self.report(
                place,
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
            let place = place_of(rest.span());
            self.report(
                place,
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
            self.report(place_of(node.span()), Check::R10, message);
        }
        let is_cfg = node.path().is_ident("cfg") || node.path().is_ident("cfg_attr");
        if is_cfg && words(&node.meta).iter().any(|word| word == "feature") {
            let place = place_of(node.span());
            self.report(
                place,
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
            let place = place_of(node.span());
            self.report(
                place,
                Check::R9,
                "shared mutable graph; own values in one place, use indices",
            );
        }
        visit::visit_type_path(self, node);
    }

    fn visit_expr_unary(&mut self, node: &'ast syn::ExprUnary) {
        if let (syn::UnOp::Not(token), Expr::Paren(_)) = (&node.op, node.expr.as_ref()) {
            self.report(
                place_of(token.span),
                Check::S3,
                "negated condition `!(...)`",
            );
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
            self.check_call_path(place_of(node.span()), &segments, node.args.len());
            let is_fixed = node.args.first().is_some_and(is_string);
            self.check_source(place_of(node.span()), &segments, is_fixed);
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
            let place = place_of(node.method.span());
            self.report(
                place,
                Check::R2,
                "`.cycle()` never ends; add `.take(LIMIT)`",
            );
        }
        if let Expr::Path(receiver) = node.receiver.as_ref()
            && receiver.path.is_ident("self")
            && let Some(impl_type) = self.impl_types.last()
        {
            let callee = self.qualify(Some(impl_type), &method);
            self.record_callee(callee);
        }
        if ALLOCATING_METHODS.contains(&method.as_str()) {
            self.check_allocation(place_of(node.method.span()), &format!(".{method}()"));
        }
        self.check_clone(node);
        if method == "expect"
            && !self.in_test()
            && let Some(Expr::Lit(literal)) = node.args.first()
            && let syn::Lit::Str(text) = &literal.lit
            && !is_proof(Some(text.value()), self.settings.proof_words_min)
        {
            let words = self.settings.proof_words_min;
            let message = format!("`.expect` message must prove it can't fail: {words}+ words");
            self.report(place_of(node.method.span()), Check::R7, message);
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        let name = node.path.segments.last().map(|last| last.ident.to_string());
        let name = name.unwrap_or_default();
        let place = place_of(node.path.span());
        let arguments = macro_arguments(node);
        let is_assert = ASSERT_MACROS.contains(&name.as_str());
        if is_assert {
            if let Some(reason) = arguments.as_ref().and_then(|found| tautology(&name, found)) {
                self.report(
                    place,
                    Check::R5,
                    format!("assertion checks nothing: {reason}"),
                );
            } else if let Some(frame) = self.frames.last_mut() {
                frame.assertion_count += 1;
            }
        }
        if name == "unreachable" && !self.in_test() {
            let message = arguments.as_ref().and_then(first_string_literal);
            if !is_proof(message, self.settings.proof_words_min) {
                self.unproven_unreachable.push(place);
            }
        }
        if ALLOCATING_MACROS.contains(&name.as_str()) {
            self.check_allocation(place, &format!("{name}!"));
        }
        self.visit_macro_arguments(arguments.as_ref(), is_assert);
        visit::visit_macro(self, node);
    }

    fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
        let place = place_of(node.mac.path.span());
        if node.mac.path.is_ident("macro_rules") {
            self.report(place, Check::R8, "`macro_rules!` definition");
        }
        if node.mac.path.is_ident("thread_local") {
            self.report(place, Check::R6, "`thread_local!` is mutable global state");
        }
        visit::visit_item_macro(self, node);
    }

    fn visit_item_static(&mut self, node: &'ast syn::ItemStatic) {
        let place = place_of(node.static_token.span);
        let type_words = words(&node.ty);
        let is_interior_mutable = type_words.iter().any(|word| {
            INTERIOR_MUTABLE_TYPES.contains(&word.as_str()) || word.starts_with("Atomic")
        });
        if matches!(node.mutability, syn::StaticMutability::Mut(_)) || is_interior_mutable {
            self.report(place, Check::R6, format!("mutable global `{}`", node.ident));
        }
        self.check_name(place, &node.ident.to_string());
        visit::visit_item_static(self, node);
    }

    fn visit_item_const(&mut self, node: &'ast syn::ItemConst) {
        self.check_name(place_of(node.ident.span()), &node.ident.to_string());
        visit::visit_item_const(self, node);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        // `Matching::Any`, a variant, isn't `std::any::Any`. Most paths name no reflection, so
        // the names are compared in place, and only a match is looked at further.
        let mut owner: Option<&syn::Ident> = None;
        let mut reflection = None;
        for segment in &node.segments {
            let is_named = REFLECTION_NAMES.iter().any(|name| segment.ident == name);
            if is_named {
                let owner_name = owner.map(ToString::to_string);
                if self.is_std(owner_name.as_deref(), &segment.ident.to_string(), "any") {
                    reflection = Some(segment);
                    break;
                }
            }
            owner = Some(&segment.ident);
        }
        if let Some(segment) = reflection {
            let message = format!("reflection: `{}`", segment.ident);
            self.report(place_of(segment.ident.span()), Check::R8, message);
        }
        visit::visit_path(self, node);
    }

    fn visit_type_trait_object(&mut self, node: &'ast syn::TypeTraitObject) {
        let place = place_of(node.span());
        self.report(
            place,
            Check::R9,
            "`dyn` trait object; dispatch with an enum and `match`",
        );
        visit::visit_type_trait_object(self, node);
    }

    fn visit_type_fn_ptr(&mut self, node: &'ast syn::TypeFnPtr) {
        self.report(
            place_of(node.fn_token.span),
            Check::R9,
            "function pointer type",
        );
        visit::visit_type_fn_ptr(self, node);
    }

    fn visit_type_ptr(&mut self, node: &'ast syn::TypePtr) {
        self.report(
            place_of(node.star_token.span),
            Check::R9,
            "raw pointer type",
        );
        visit::visit_type_ptr(self, node);
    }

    fn visit_type_reference(&mut self, node: &'ast syn::TypeReference) {
        if let Type::Reference(_) = node.elem.as_ref() {
            self.report(
                place_of(node.and_token.span),
                Check::R9,
                "reference to a reference",
            );
        }
        visit::visit_type_reference(self, node);
    }

    fn visit_field(&mut self, node: &'ast syn::Field) {
        if let Some(ident) = &node.ident {
            let place = place_of(ident.span());
            self.check_name(place, &ident.to_string());
            if node.ty.to_token_stream().to_string() == "usize" {
                self.report(
                    place,
                    Check::S8,
                    format!("`{ident}` is a `usize` field; size it"),
                );
            }
        }
        visit::visit_field(self, node);
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        self.record_use(&node.tree);
        visit::visit_item_use(self, node);
    }

    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        let name = node.ident.to_string();
        if let Some(frame) = self.frames.last_mut() {
            frame.locals.insert(name.clone());
        }
        self.check_name(place_of(node.ident.span()), &name);
        visit::visit_pat_ident(self, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_code_is_told_by_its_attributes() {
        let is_test = |source: &str| {
            let item: syn::ItemFn = syn::parse_str(source).expect("it parses");
            is_test_code(&item.attrs)
        };
        assert!(is_test("#[test] fn f() {}"));
        assert!(is_test("#[tokio::test] fn f() {}"));
        assert!(is_test("#[cfg(test)] fn f() {}"));
        assert!(!is_test("#[cfg(unix)] fn f() {}"));
        assert!(!is_test("#[allow(test)] fn f() {}"));
    }
}
