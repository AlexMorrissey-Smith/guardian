//! Error-handling checks for R7 ("handle every error"), ported from the legacy
//! `tools/errors.zig`:
//!
//! - R7: an error switch's `else => {}`; an unproven `else => unreachable`; and `_ = f()`
//!   where `f`, in this file, returns an error union, with no comment saying why.
//! - R7: a named error's `=> {}`, with no comment saying why.
//! - S16: an `else` prong in an error switch, where a new error is handled silently.
//! - S17: a declared error the function never returns.
//! - S18: a `try` that can fail after an earlier `try` acquired something, with no
//!   `errdefer` or `defer` between.
//!
//! Each check sees one file. A call into another file is opaque, so S17 skips any function
//! whose errors might come from a call.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::checks::Context;
use super::syntax::{Function, Range, Switch, Syntax};

/// Callee names that acquire something a later failure must release.
const ACQUIRING_PREFIXES: [&str; 4] = ["alloc", "create", "dupe", "open"];
/// `init*` calls acquire only when given an allocator named like one of these.
const ALLOCATOR_NAMES: [&str; 2] = ["gpa", "allocator"];

pub fn check(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    for switch in &syntax.switches {
        check_error_switch(context, switch);
    }
    for function in syntax
        .functions
        .iter()
        .filter(|function| !function.name.starts_with("test"))
    {
        check_dead_errors(context, function);
        check_errdefer(context, function);
    }
    check_discarded(context);
}

/// An error switch is `catch |e| switch (e)` or `else |e| switch (e)`: its condition is the
/// error just captured.
pub fn is_error_switch(syntax: &Syntax<'_>, token: usize) -> bool {
    if token < 4 || !syntax.is(token + 1, "(") || !syntax.is(token + 3, ")") {
        return false;
    }
    let captured = syntax.tokens[token - 2].text;
    syntax.is(token - 1, "|")
        && syntax.is(token - 3, "|")
        && matches!(syntax.tokens[token - 4].kind, "catch" | "else")
        && syntax.text_is(token + 2, captured)
}

fn check_error_switch(context: &mut Context<'_, '_>, switch: &Switch<'_>) {
    if !is_error_switch(context.syntax, switch.token) {
        return;
    }
    for case in switch.cases.iter().filter(|case| !case.is_else) {
        let body = case.body.trim_end_matches(',').trim();
        if body == "{}" && !context.has_comment(case.line) {
            context.at_line(
                "R7",
                case.line,
                "this error is dropped; handle it, or say why it doesn't matter".to_owned(),
            );
        }
    }
    for case in switch.cases.iter().filter(|case| case.is_else) {
        let body = case.body.trim_end_matches(',').trim();
        let propagates = case.payload.is_some_and(|payload| {
            body.strip_prefix("return ")
                .is_some_and(|rest| rest.trim() == payload)
        });
        if body == "{}" {
            context.at_line(
                "R7",
                case.line,
                "error switch `else => {}` drops every other error".to_owned(),
            );
        } else if body == "unreachable" {
            if !context.has_proof(case.line) {
                let message = "error switch `else => unreachable` needs a proof comment";
                context.at_line("R7", case.line, message.to_owned());
            }
        } else if !propagates {
            let message =
                "`else` in an error switch; name each error, so new ones can't be handled silently";
            context.at_line("S16", case.line, message.to_owned());
        }
    }
}

/// S17: errors in `error{...}!T` that the body never names. Skipped when a call's error
/// could pass through: a `try`, a `catch` or a `return` of a call.
fn check_dead_errors(context: &mut Context<'_, '_>, function: &Function<'_>) {
    let syntax = context.syntax;
    let Some(set) = &function.error_set else {
        return;
    };
    let body = function.body;
    for index in body.first..=body.last {
        match syntax.tokens[index].kind {
            "try" | "catch" => return,
            "return" if returns_call(syntax, index) => return,
            _ => {}
        }
    }
    for &(name, line) in set {
        if !names_error(syntax, body, name) {
            context.at_line(
                "S17",
                line,
                format!("error.{name} is declared but never returned"),
            );
        }
    }
}

/// True when the `return` at `index` returns something containing a call, `f(...)`.
fn returns_call(syntax: &Syntax<'_>, index: usize) -> bool {
    for (at, token) in syntax.tokens.iter().enumerate().skip(index + 1) {
        match token.kind {
            ";" | "}" => return false,
            "(" => return syntax.is(at - 1, "identifier"),
            _ => {}
        }
    }
    false
}

fn names_error(syntax: &Syntax<'_>, body: Range, name: &str) -> bool {
    (body.first..body.last.saturating_sub(1)).any(|index| {
        syntax.is(index, "error") && syntax.is(index + 1, ".") && syntax.text_is(index + 2, name)
    })
}

/// S18: after a `try` that acquires something, a later `try` or `return error.X` needs an
/// `errdefer` (or a `defer`) in between, or the acquisition leaks when that later `try` fails.
fn check_errdefer(context: &mut Context<'_, '_>, function: &Function<'_>) {
    let syntax = context.syntax;
    let mut acquired: Option<&str> = None;
    // An acquisition stops mattering when the block it happened in closes.
    let mut depth: usize = 0;
    let mut acquired_depth: usize = 0;
    for index in function.body.first..=function.body.last {
        match syntax.tokens[index].kind {
            "{" => depth += 1,
            "}" => {
                if acquired.is_some() && depth == acquired_depth {
                    acquired = None;
                }
                depth = depth.saturating_sub(1);
            }
            "errdefer" | "defer" => acquired = None,
            "return" if syntax.is(index + 1, "error") && syntax.is(index + 2, ".") => {
                if let Some(name) = acquired {
                    let message =
                        format!("this error leaves what `{name}` acquired; add an errdefer");
                    context.at_token("S18", index, message);
                }
            }
            "try" => {
                if let Some(name) = acquired {
                    let message =
                        format!("this `try` can fail after `{name}` succeeded; add an errdefer");
                    context.at_token("S18", index, message);
                }
                // A function in this file that returns `void` gives nothing back to
                // release, whatever its name (`createLog` makes a file and closes it).
                acquired = acquiring_call(syntax, index)
                    .filter(|name| !returns_void(&syntax.functions, name));
                acquired_depth = depth;
            }
            _ => {}
        }
    }
}

fn returns_void(functions: &[Function<'_>], name: &str) -> bool {
    functions
        .iter()
        .find(|function| function.name == name)
        .is_some_and(|function| {
            function.return_text.is_some_and(|text| {
                text.rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()
                    == Some("void")
            })
        })
}

/// The callee of `try x.alloc(...)`-like expressions that acquire a resource, or None. Arena
/// allocations don't count: the arena frees them all at once.
fn acquiring_call<'a>(syntax: &Syntax<'a>, try_index: usize) -> Option<&'a str> {
    for index in try_index + 1..syntax.tokens.len() {
        let token = syntax.tokens[index];
        match token.kind {
            "identifier" if token.text.contains("arena") => return None,
            "identifier" | "." => {}
            "(" => {
                if arguments_mention(syntax, index, &["arena"]) {
                    return None;
                }
                let callee = syntax.tokens[index - 1].text;
                // `allocator()` hands out an allocator; it acquires nothing.
                if callee == "allocator" {
                    return None;
                }
                if ACQUIRING_PREFIXES
                    .iter()
                    .any(|prefix| callee.starts_with(prefix))
                {
                    return Some(callee);
                }
                let takes_allocator = arguments_mention(syntax, index, &ALLOCATOR_NAMES);
                return (callee.starts_with("init") && takes_allocator).then_some(callee);
            }
            _ => return None,
        }
    }
    None
}

/// True when an identifier in the arguments of the call whose `(` is at `open` contains one
/// of `names`.
fn arguments_mention(syntax: &Syntax<'_>, open: usize, names: &[&str]) -> bool {
    let mut depth: usize = 0;
    for token in &syntax.tokens[open..] {
        match token.kind {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return false;
                }
            }
            "identifier" if names.iter().any(|name| token.text.contains(name)) => return true,
            _ => {}
        }
    }
    false
}

/// R7: `_ = f(...)` where `f` is a function in this file that can return an error.
fn check_discarded(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    for index in 0..syntax.tokens.len().saturating_sub(3) {
        if !syntax.text_is(index, "_")
            || !syntax.is(index, "identifier")
            || !syntax.is(index + 1, "=")
        {
            continue;
        }
        let Some(callee) = discarded_callee(syntax, index + 2) else {
            continue;
        };
        let fallible = syntax
            .functions
            .iter()
            .any(|function| function.returns_error && function.name == callee);
        let line = syntax.tokens[index].line;
        if fallible && !context.has_comment(line) {
            let message =
                format!("`_ = {callee}(...)` discards an error; handle it or say why not");
            context.at_token("R7", index, message);
        }
    }
}

/// The function called by `f(...)` or `a.b.f(...)` starting at `start`, or None.
fn discarded_callee<'a>(syntax: &Syntax<'a>, start: usize) -> Option<&'a str> {
    for index in start..syntax.tokens.len() {
        match syntax.tokens[index].kind {
            "identifier" | "." => {}
            "(" if index > start => return Some(syntax.tokens[index - 1].text),
            _ => return None,
        }
    }
    None
}
