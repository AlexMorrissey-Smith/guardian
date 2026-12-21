//! What the tests in a file check:
//!
//! - R10: a test that expects nothing, so no wrong result can fail it; and an `#[ignore]` that
//!   doesn't say why.
//! - S29: an encoder and its decoder that no test in the file uses together. Tests in another
//!   file can't be seen from here, so a file with none says nothing.
//!
//! R5 exception: each function reads a syntax tree and gives an answer; the fixtures pin them.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::checks::{Check, Finding, Place, place_of};
use super::expressions::words;
use super::visitor::is_test_code;
use quote::ToTokens;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use syn::spanned::Spanned;
use syn::{Attribute, Item, Visibility};

/// Words in the names of what fails a test: `assert_eq!`, `.unwrap()`, `check_round_trip(...)`,
/// or a `wait_until(...)` that gives up.
const CHECKING_WORDS: [&str; 12] = [
    "assert",
    "expect",
    "unwrap",
    "panic",
    "check",
    "verify",
    "ensure",
    "fuzz",
    "prop",
    "fail",
    "until",
    "unreachable",
];
/// Words in the name of a test that only runs the code on hostile input, to see it survive.
const SURVIVAL_WORDS: [&str; 4] = ["panic", "crash", "fuzz", "surviv"];
/// What a function that undoes another is called.
const ROUND_TRIPS: [(&str, &str); 8] = [
    ("encode", "decode"),
    ("serialize", "deserialize"),
    ("serialize", "parse"),
    ("marshal", "unmarshal"),
    ("compress", "decompress"),
    ("encrypt", "decrypt"),
    ("pack", "unpack"),
    ("to_bytes", "from_bytes"),
];

/// A function anywhere in the file.
struct Function<'a> {
    name: String,
    /// Its module, and its type when it is a method.
    container: String,
    place: Place,
    is_public: bool,
    /// Inside test code, as a test or something for tests.
    is_for_tests: bool,
    attributes: &'a [Attribute],
    signature: &'a syn::Signature,
    body: &'a syn::Block,
    /// The words in its body, read when first asked for: most never are.
    words: OnceCell<BTreeSet<String>>,
}

impl Function<'_> {
    fn words(&self) -> &BTreeSet<String> {
        self.words
            .get_or_init(|| words(self.body).into_iter().collect())
    }

    fn is_test(&self) -> bool {
        self.attribute("test").is_some()
    }

    fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|attribute| {
            let last = attribute.path().segments.last();
            last.is_some_and(|last| last.ident == name)
        })
    }

    /// A helper that only compiles for some types, as `fn is_send<T: Send>() {}`, is itself the
    /// check.
    fn is_bound(&self) -> bool {
        let is_generic = !self.signature.generics.params.is_empty();
        is_generic && self.body.stmts.is_empty() && self.signature.inputs.len() <= 1
    }

    /// Whether anything in it can fail by itself, so not only by what it calls.
    fn can_fail(&self) -> bool {
        let is_checking = |word: &String| {
            let word = word.to_lowercase();
            CHECKING_WORDS.iter().any(|known| word.contains(known))
        };
        self.words().iter().any(is_checking) || has_question_mark(self.body)
    }
}

/// The functions of a file, and the words of each macro its test code calls at item level, such
/// as `proptest! { ... }`.
#[derive(Default)]
struct Functions<'a> {
    all: Vec<Function<'a>>,
    test_macros: Vec<BTreeSet<String>>,
}

pub fn findings(file: &syn::File, is_test_file: bool) -> Vec<Finding> {
    let functions = collect(file, is_test_file);
    let mut found = Vec::new();
    for test in functions.all.iter().filter(|function| function.is_test()) {
        check_test(&functions.all, test, &mut found);
    }
    check_round_trips(&functions, &mut found);
    found
}

fn collect(file: &syn::File, is_test_file: bool) -> Functions<'_> {
    let mut functions = Functions::default();
    let mut pending: Vec<(&[Item], String, bool)> =
        vec![(&file.items, String::new(), is_test_file)];
    // Modules nest, and each is pushed once.
    while let Some((items, module, is_for_tests)) = pending.pop() {
        for item in items {
            if let Item::Fn(item) = item {
                functions.all.push(Function {
                    name: item.sig.ident.to_string(),
                    container: module.clone(),
                    place: place_of(item.sig.fn_token.span),
                    is_public: matches!(item.vis, Visibility::Public(_)),
                    is_for_tests: is_for_tests || is_test_code(&item.attrs),
                    attributes: &item.attrs,
                    signature: &item.sig,
                    body: &item.block,
                    words: OnceCell::new(),
                });
            } else if let Item::Impl(item) = item
                && item.trait_.is_none()
            {
                add_methods(&mut functions.all, item, &module, is_for_tests);
            } else if let Item::Mod(item) = item
                && let Some((_, inside)) = &item.content
            {
                let inner = format!("{module}{}::", item.ident);
                let is_test_module = is_for_tests || is_test_code(&item.attrs);
                pending.push((inside, inner, is_test_module));
            } else if let Item::Macro(item) = item
                && is_for_tests
            {
                let inside = words(&item.mac.tokens);
                functions.test_macros.push(inside.into_iter().collect());
            }
        }
    }
    functions
}

fn add_methods<'a>(
    functions: &mut Vec<Function<'a>>,
    item: &'a syn::ItemImpl,
    module: &str,
    is_for_tests: bool,
) {
    let owner = item.self_ty.to_token_stream().to_string();
    for member in &item.items {
        let syn::ImplItem::Fn(method) = member else {
            continue;
        };
        functions.push(Function {
            name: method.sig.ident.to_string(),
            container: format!("{module}{owner}"),
            place: place_of(method.sig.fn_token.span),
            is_public: matches!(method.vis, Visibility::Public(_)),
            is_for_tests: is_for_tests || is_test_code(&item.attrs) || is_test_code(&method.attrs),
            attributes: &method.attrs,
            signature: &method.sig,
            body: &method.block,
            words: OnceCell::new(),
        });
    }
}

fn check_test(all: &[Function<'_>], test: &Function<'_>, found: &mut Vec<Finding>) {
    let mut add = |place: Place, message: &str| {
        found.push(Finding {
            place,
            check: Check::R10,
            message: message.to_owned(),
        });
    };
    if let Some(ignore) = test.attribute("ignore")
        && matches!(ignore.meta, syn::Meta::Path(_))
    {
        let message = "`#[ignore]` with no reason; say why, as `#[ignore = \"why\"]`";
        add(place_of(ignore.span()), message);
    }
    // One ignored with a reason isn't run with the others: often it is a tool, such as one that
    // draws screenshots. One named for not panicking expects just that.
    let is_exempt = ["should_panic", "ignore"]
        .iter()
        .any(|name| test.attribute(name).is_some())
        || SURVIVAL_WORDS.iter().any(|word| test.name.contains(word));
    if !is_exempt && !expects(all, test) {
        let message = "this test expects nothing, so it can't catch a wrong result";
        add(test.place, message);
    }
}

/// Whether something can fail the test: in its own body, or in a function of this file that it
/// calls, however far down.
fn expects(all: &[Function<'_>], test: &Function<'_>) -> bool {
    let mut seen = vec![false; all.len()];
    let mut pending = vec![test];
    // Each function is pushed once, when it is first seen.
    while let Some(function) = pending.pop() {
        if function.is_bound() || function.can_fail() {
            return true;
        }
        for (index, other) in all.iter().enumerate() {
            // A private function counts whatever the file says: the `#[cfg(test)]` of a file
            // that is all test code is in its parent.
            let is_helper = other.is_for_tests || !other.is_public || other.is_bound();
            let is_called = is_helper && function.words().contains(&other.name);
            if is_called && !seen[index] {
                seen[index] = true;
                pending.push(other);
            }
        }
    }
    false
}

/// A `?` anywhere in the tokens, macros' arguments included.
fn has_question_mark(body: &syn::Block) -> bool {
    let mut pending = vec![body.to_token_stream()];
    // Groups of tokens nest, and each is pushed once.
    while let Some(stream) = pending.pop() {
        for tree in stream {
            match tree {
                proc_macro2::TokenTree::Punct(mark) if mark.as_char() == '?' => return true,
                proc_macro2::TokenTree::Group(group) => pending.push(group.stream()),
                proc_macro2::TokenTree::Punct(_)
                | proc_macro2::TokenTree::Ident(_)
                | proc_macro2::TokenTree::Literal(_) => {}
            }
        }
    }
    false
}

/// S29. A helper for tests counts as a test: it may make the round trip for several.
fn check_round_trips(functions: &Functions<'_>, found: &mut Vec<Finding>) {
    let all = &functions.all;
    let has_tests = !functions.test_macros.is_empty() || all.iter().any(Function::is_test);
    if !has_tests {
        return;
    }
    let shipped: Vec<&Function<'_>> = all
        .iter()
        .filter(|function| function.is_public && !function.is_for_tests)
        // A module for serde's `with` is used, and tested, through the type that names it.
        .filter(|function| {
            let bounds = words(&function.signature.generics);
            !bounds.iter().any(|word| word == "Serializer")
        })
        .collect();
    for there in &shipped {
        for (forward, backward) in ROUND_TRIPS {
            let Some(rest) = there.name.strip_prefix(forward) else {
                continue;
            };
            if !(rest.is_empty() || rest.starts_with('_')) {
                continue; // `encoded_len` encodes nothing.
            }
            let back = shipped.iter().find(|function| {
                function.container == there.container
                    && function.name.strip_prefix(backward) == Some(rest)
            });
            let Some(back) = back else {
                continue;
            };
            let uses_both = |inside: &BTreeSet<String>| {
                inside.contains(&there.name) && inside.contains(&back.name)
            };
            let is_tested = functions.test_macros.iter().any(uses_both)
                || all
                    .iter()
                    .any(|function| function.is_for_tests && uses_both(function.words()));
            if !is_tested {
                let message = format!(
                    "no test here uses `{}` and `{}` together; a round trip needs no expected \
                     value",
                    there.name, back.name
                );
                found.push(Finding {
                    place: there.place,
                    check: Check::S29,
                    message,
                });
            }
        }
    }
}
