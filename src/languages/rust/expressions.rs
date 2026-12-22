//! What single expressions, types and attributes say, for the Rust checks.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use quote::ToTokens;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{Attribute, Expr};

/// The identifier words in a type, path or expression: `Box<dyn Error>` gives Box, dyn, Error.
pub fn words(tokens: &impl ToTokens) -> Vec<String> {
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

/// The words in `tokens` that can name a type of this module: the same as [`words`], less
/// each word after `::` in a path that doesn't start at `self`, as the `Program` in
/// `zig::programs::Program`, which is another module's.
pub fn local_words(tokens: &impl ToTokens) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![tokens.to_token_stream()];
    for _ in 0..TOKEN_GROUPS_MAX {
        let Some(stream) = pending.pop() else {
            return found;
        };
        // The path's first word, once `::` follows it; None outside a path.
        let mut path_start: Option<String> = None;
        let mut colons = 0;
        let mut previous: Option<String> = None;
        for tree in stream {
            match tree {
                proc_macro2::TokenTree::Ident(ident) => {
                    let word = ident.to_string();
                    let is_qualified = colons == 2 && path_start.as_deref() != Some("self");
                    if colons != 2 {
                        path_start = None;
                    }
                    if !is_qualified {
                        found.push(word.clone());
                    }
                    colons = 0;
                    previous = Some(word);
                }
                proc_macro2::TokenTree::Punct(punct) if punct.as_char() == ':' => {
                    colons += 1;
                    if colons == 2 && path_start.is_none() {
                        path_start = previous.take();
                    }
                }
                proc_macro2::TokenTree::Group(group) => {
                    pending.push(group.stream());
                    (colons, path_start, previous) = (0, None, None);
                }
                proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => {
                    (colons, path_start, previous) = (0, None, None);
                }
            }
        }
    }
    found
}

/// More nested groups of tokens than any real item has.
const TOKEN_GROUPS_MAX: usize = 1_000_000;

/// True when an `#[expect(lint, reason = "...")]` reason starts `<ID> exception:`.
pub fn expect_names_a_rule(attribute: &Attribute) -> bool {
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

pub fn is_proof(text: Option<String>, words_min: usize) -> bool {
    text.is_some_and(|text| crate::finding::distinct_words(&text) >= words_min)
}

/// The first argument of a macro call, when it is a string literal: `unreachable!("why")`.
pub fn first_string_literal(arguments: &Arguments) -> Option<String> {
    if let Some(Expr::Lit(literal)) = arguments.first()
        && let syn::Lit::Str(text) = &literal.lit
    {
        return Some(text.value());
    }
    None
}

/// Whether line `line` (1-based), or the comment block directly above it, has a comment of
/// `words_min` words or more.
pub fn has_proof_comment(lines: &[&str], line: u32, words_min: usize) -> bool {
    let index = usize::try_from(line).expect("u32 fits in usize on supported targets") - 1;
    let comment = |text: &str| {
        let start = text.find("//");
        start.map(|start| text[start + 2..].to_owned())
    };
    if lines
        .get(index)
        .is_some_and(|text| is_proof(comment(text), words_min))
    {
        return true;
    }
    let mut block = String::new();
    for text in lines.iter().take(index).rev() {
        if !text.trim_start().starts_with("//") {
            break;
        }
        block.push(' ');
        block.push_str(text.trim_start().trim_start_matches('/'));
    }
    is_proof(Some(block), words_min)
}

/// R5: why an assertion can't fail, or `None`. Catches the obvious cases only: `true`,
/// both sides the same, only literals, `|| true`, and a length compared `>= 0`.
pub fn tautology(name: &str, arguments: &Arguments) -> Option<&'static str> {
    if name.ends_with("_eq") || name.ends_with("_ne") {
        let (left, right) = (arguments.first()?, arguments.get(1)?);
        if is_fixed(left) && is_fixed(right) {
            return Some("it compares only literals");
        }
        let is_same = name.ends_with("_eq") && same_tokens(left, right);
        return is_same.then_some("both sides are the same expression");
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
    if is_fixed(&binary.left) && is_fixed(&binary.right) {
        return Some("it compares only literals");
    }
    let is_or = matches!(binary.op, syn::BinOp::Or(_));
    let is_reflexive = matches!(
        binary.op,
        syn::BinOp::Eq(_) | syn::BinOp::Le(_) | syn::BinOp::Ge(_)
    );
    let is_at_least = matches!(binary.op, syn::BinOp::Ge(_));
    if is_or && (is_true_literal(&binary.left) || is_true_literal(&binary.right)) {
        return Some("`|| true` is always true");
    }
    if is_reflexive && same_tokens(&binary.left, &binary.right) {
        return Some("both sides are the same expression");
    }
    let is_length_at_least_zero = is_zero(&binary.right) && is_len_call(&binary.left);
    (is_at_least && is_length_at_least_zero).then_some("a length is never negative")
}

/// Whether an expression is made of literals only, as `1 + 1` is.
fn is_fixed(expr: &Expr) -> bool {
    let mut pending = vec![expr];
    for _ in 0..FIXED_PARTS_MAX {
        let Some(part) = pending.pop() else {
            return true;
        };
        if let Expr::Binary(both) = part {
            pending.extend([both.left.as_ref(), both.right.as_ref()]);
        } else if let Expr::Paren(inner) = part {
            pending.push(&inner.expr);
        } else if let Expr::Unary(inner) = part {
            pending.push(&inner.expr);
        } else if !matches!(part, Expr::Lit(_)) {
            return false;
        }
    }
    assert!(
        pending.len() <= FIXED_PARTS_MAX + 1,
        "each adds one at most"
    );
    false // Longer than any real expression: something in it may vary.
}

/// More parts than any real sum of literals has.
const FIXED_PARTS_MAX: usize = 10_000;

/// A macro's arguments, as an expression list.
pub type Arguments = Punctuated<Expr, syn::Token![,]>;

/// A macro's arguments, parsed once for every check that reads them. None when they aren't an
/// expression list, like `vec![0; n]`.
pub fn macro_arguments(mac: &syn::Macro) -> Option<Arguments> {
    Arguments::parse_terminated.parse2(mac.tokens.clone()).ok()
}

/// Whether two expressions are written with the same tokens, spacing aside. Compares the
/// tokens in place, rather than printing both.
fn same_tokens(first: &Expr, second: &Expr) -> bool {
    use proc_macro2::TokenTree;
    let mut pending = vec![(first.to_token_stream(), second.to_token_stream())];
    for _ in 0..TOKEN_GROUPS_MAX {
        let Some((left, right)) = pending.pop() else {
            return true;
        };
        let (mut lefts, mut rights) = (left.into_iter(), right.into_iter());
        let mut ended = false;
        for _ in 0..TOKENS_IN_GROUP_MAX {
            let same = match (lefts.next(), rights.next()) {
                (None, None) => {
                    ended = true;
                    break;
                }
                (Some(TokenTree::Ident(a)), Some(TokenTree::Ident(b))) => a == b,
                (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) => {
                    a.as_char() == b.as_char() && a.spacing() == b.spacing()
                }
                (Some(TokenTree::Literal(a)), Some(TokenTree::Literal(b))) => {
                    a.to_string() == b.to_string()
                }
                (Some(TokenTree::Group(a)), Some(TokenTree::Group(b))) => {
                    let same = a.delimiter() == b.delimiter();
                    pending.push((a.stream(), b.stream()));
                    same
                }
                _ => false,
            };
            if !same {
                return false;
            }
        }
        if !ended {
            return false; // Longer than any real expression: call them different.
        }
    }
    false
}

/// More tokens in one group than any real expression has.
const TOKENS_IN_GROUP_MAX: usize = 1_000_000;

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
