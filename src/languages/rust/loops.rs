//! S26: whether the shape of a `while` shows its end. One that reads a variable it steps, goes
//! through an iterator, empties a collection that nothing in it fills, or watches the clock
//! does. Any other needs a comment or an assertion above it.
//!
//! R5 exception: each function only reads what it is given; the tests below pin the answers.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::expressions::words;
use quote::ToTokens;
use syn::{BinOp, Block, Expr};

/// Methods that take one item out of a collection, or give None when it is empty.
const TAKING_METHODS: [&str; 5] = ["pop", "pop_front", "pop_back", "pop_first", "pop_last"];
/// Methods that put items in one.
const FILLING_METHODS: [&str; 6] = [
    "push",
    "push_front",
    "push_back",
    "insert",
    "extend",
    "append",
];
const NEXT_METHODS: [&str; 2] = ["next", "next_back"];
/// Words in a comparison that read a clock, so that time ends the loop.
const CLOCK_WORDS: [&str; 2] = ["now", "elapsed"];
const STEPS: [&str; 8] = ["+=", "-=", "*=", "/=", ">>=", "<<=", "%=", "&="];
/// More conditions joined by `&&`, or links in `a.b.c`, than any real loop has.
const LINKS_MAX: usize = 1_000;

/// A loop this long takes over a second even if each turn takes one instruction.
const TURNS_MAX: u64 = 1 << 32;
/// The integer types whose `MAX` is about that large, or larger.
const LARGE_TYPES: [&str; 8] = ["u32", "u64", "u128", "usize", "i32", "i64", "i128", "isize"];

/// Whether a `for` up to this never gets there.
pub fn is_out_of_reach(end: &Expr) -> bool {
    if let Expr::Lit(literal) = end
        && let syn::Lit::Int(number) = &literal.lit
    {
        return number
            .base10_parse()
            .is_ok_and(|turns: u64| turns >= TURNS_MAX);
    }
    let mut largest = end;
    if let Expr::Binary(binary) = end {
        largest = &binary.left;
    }
    let Expr::Path(path) = largest else {
        return false;
    };
    let names = path.path.segments.iter().map(|part| part.ident.to_string());
    let names: Vec<String> = names.collect();
    matches!(names.as_slice(), [.., owner, last]
        if last == "MAX" && LARGE_TYPES.contains(&owner.as_str()))
}

/// Whether any one of the conditions joined by `&&` ends the loop: all must hold to go on.
pub fn is_counted(node: &syn::ExprWhile) -> bool {
    let mut condition = node.cond.as_ref();
    for _ in 0..LINKS_MAX {
        let Expr::Binary(binary) = condition else {
            return ends(condition, &node.body);
        };
        if !matches!(binary.op, BinOp::And(_)) {
            return ends(condition, &node.body);
        }
        if ends(&binary.right, &node.body) {
            return true;
        }
        condition = &binary.left;
    }
    false
}

fn ends(condition: &Expr, body: &Block) -> bool {
    if let Expr::Let(found) = condition {
        return takes_items(&found.expr, body);
    }
    if let Expr::Paren(inner) = condition {
        return steps(&inner.expr, body);
    }
    steps(condition, body)
}

/// `items.next()`; `items.peek()` with an `items.next()` in the body; or `stack.pop()` where the
/// body never names `stack`, so can't push to it.
fn takes_items(value: &Expr, body: &Block) -> bool {
    let Expr::MethodCall(call) = value else {
        return false;
    };
    let is_one_of = |names: &[&str]| names.iter().any(|name| call.method == name);
    if is_one_of(&NEXT_METHODS) {
        return true;
    }
    let Some(owner) = root(&call.receiver) else {
        return false;
    };
    let inside = words(body);
    if is_one_of(&TAKING_METHODS) {
        return !inside.contains(&owner);
    }
    let goes_on = NEXT_METHODS
        .iter()
        .any(|name| inside.iter().any(|word| word == name));
    call.method == "peek" && goes_on && inside.contains(&owner)
}

/// The variable at the start of `a.b.c`: `a`.
fn root(place: &Expr) -> Option<String> {
    let mut at = place;
    for _ in 0..LINKS_MAX {
        if let Expr::Field(field) = at {
            at = &field.base;
        } else if let Expr::Reference(reference) = at {
            at = &reference.expr;
        } else if let Expr::Path(path) = at {
            return path.path.get_ident().map(ToString::to_string);
        } else {
            return None;
        }
    }
    None
}

/// A variable that the condition reads and the body steps, as `at` in `at < end` or
/// `bytes.get(at)` with an `at += 1` or `at = at + 1`; a comparison with the clock; or a `len()`
/// that the body only brings down.
fn steps(condition: &Expr, body: &Block) -> bool {
    if matches!(condition, Expr::Binary(binary) if matches!(binary.op, BinOp::Or(_))) {
        return false;
    }
    let read = words(condition);
    let reads = |names: &[&str]| read.iter().any(|word| names.contains(&word.as_str()));
    let is_comparison = matches!(condition, Expr::Binary(_));
    if is_comparison && reads(&CLOCK_WORDS) {
        return true;
    }
    if is_comparison && reads(&["len"]) {
        let inside = words(body);
        let does = |names: &[&str]| inside.iter().any(|word| names.contains(&word.as_str()));
        if does(&TAKING_METHODS) && !does(&FILLING_METHODS) {
            return true;
        }
    }
    // Printed tokens have one space between them, whatever the source has.
    let printed = body.to_token_stream().to_string();
    let text = format!(
        " {} ",
        printed.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    read.iter().any(|name| {
        let does_step = |step: &str| {
            let stepped = text.replace(&format!(" {name} {step} 0 "), " ");
            stepped.contains(&format!(" {name} {step} "))
        };
        // Up and then down again gets nowhere.
        if does_step("+=") && does_step("-=") {
            return false;
        }
        let is_stepped = STEPS.iter().any(|step| does_step(step));
        is_stepped || text.contains(&format!(" {name} = {name} "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counted(source: &str) -> bool {
        let parsed: syn::ExprWhile = syn::parse_str(source).expect("it parses");
        is_counted(&parsed)
    }

    #[test]
    fn a_for_loop_needs_an_end_it_can_reach() {
        let is_far = |end: &str| {
            let end: Expr = syn::parse_str(end).expect("it parses");
            is_out_of_reach(&end)
        };
        for end in [
            "u64::MAX",
            "std::usize::MAX",
            "4_294_967_296",
            "u64::MAX - 1",
        ] {
            assert!(is_far(end), "{end}");
        }
        for end in ["u8::MAX", "Self::MAX", "4_294_967_295", "items.len()"] {
            assert!(!is_far(end), "{end}");
        }
    }

    /// Each shape that shows its end, and beside it one that differs only in what ends it.
    #[test]
    fn shapes_that_end_are_told_from_those_that_do_not() {
        for source in [
            "while at < end { at += 1; }",
            "while (self.at) < end { self.at += 2; }",
            "while left != 0 { left >>= 1; }",
            "while at < end { at = at + step; }",
            "while is_open && at < end { at += 1; }",
            "while bytes.get(at).is_some_and(is_space) { at += 1; }",
            "while !text.is_char_boundary(end) { end -= 1; }",
            "while self.queue.len() > KEPT { self.queue.pop_front(); }",
            "while start.elapsed() < limit { poll(); }",
            "while let Some(item) = items.next() { use_it(item); }",
            "while at < end && let Some(item) = find(at) { at += 1; }",
            "while let Some(c) = text.peek() { text.next(); }",
            "while let Some(item) = stack.pop() { use_it(item); }",
        ] {
            assert!(counted(source), "{source}");
        }
        for source in [
            "while at < end { step(); }",
            "while at < end { other_at += 1; }",
            "while is_open { at += 1; }",
            "while at < end { at += 0; }",
            "while at < end { at += 1; at -= 1; }",
            "while is_open || at < end { at += 1; }",
            "while queue.len() > KEPT { queue.pop_front(); queue.push(1); }",
            "while let Some(item) = stream.next().await { use_it(item); }",
            "while let Some(c) = text.peek() { look(c); }",
            "while let Some(c) = text.peek() { other.next(); }",
            "while let Some(c) = text.last() { text.next(); }",
            "while queue.len().is_even() { queue.pop(); }",
            "while let Some(item) = stack.pop() { stack.push(item); }",
            "while let Some(item) = self.stack.pop() { self.visit(item); }",
            "while let Ok(item) = receiver.recv() { use_it(item); }",
        ] {
            assert!(!counted(source), "{source}");
        }
    }
}
