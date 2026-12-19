//! Checks taken from other Zig linters (zlinter and zwanzig), and two suggestions about how
//! testable the code is. All of them read the token stream:
//!
//! - R3: an allocating call outside setup, in a function whose signature doesn't show it.
//! - R7: `orelse unreachable` with no proof, and `catch |e| { _ = e; }`.
//! - R24: a pointer to, or slice of, a local `var` returned; a sentinel slice freed without its
//!   sentinel.
//! - S7: more parameters than a call can be read with.
//! - S16: `else` over enum values. The error switches are in `errors`.
//! - S28: the clock, randomness or I/O reached without an interface that a test can replace.
//! - S29: an encoder and its decoder that no test in the file uses together.
//!
//! There are no types here, so each check keeps to shapes that the tokens alone settle.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::checks::{Context, GLOBAL_ALLOCATORS, closing_paren, has_setup_name, limit};
use super::syntax::{Function, Range, Syntax};

/// Methods of `std.mem.Allocator` that get memory.
const ALLOCATING: [&str; 9] = [
    "alloc",
    "allocSentinel",
    "alignedAlloc",
    "allocWithOptions",
    "create",
    "dupe",
    "dupeZ",
    "dupeSentinel",
    "realloc",
];
/// Calls whose result has a sentinel, which counts toward the size to free.
const SENTINEL_CALLS: [&str; 3] = ["allocSentinel", "dupeZ", "dupeSentinel"];
/// S28: names under `std` that read a clock or a random source, up to Zig 0.15.
const DIRECT_SOURCES: [&[&str]; 8] = [
    &["time", "timestamp"],
    &["time", "milliTimestamp"],
    &["time", "microTimestamp"],
    &["time", "nanoTimestamp"],
    &["time", "Instant", "now"],
    &["time", "Timer", "start"],
    &["crypto", "random"],
    &["fs", "cwd"],
];
/// S28: the system's own interfaces, which go around `std.Io` in any Zig.
const SYSTEM_MODULES: [&[&str]; 3] = [&["posix"], &["c"], &["os", "linux"]];
/// S28: the calls there that read a clock or a random source, or do I/O. Their types and
/// constants are harmless.
const SYSTEM_CALLS: [&str; 18] = [
    "accept",
    "arc4random_buf",
    "clock_gettime",
    "connect",
    "getrandom",
    "nanosleep",
    "open",
    "openat",
    "poll",
    "read",
    "recv",
    "recvfrom",
    "recvmsg",
    "send",
    "sendmsg",
    "sendto",
    "socket",
    "write",
];
/// S29: what a function that undoes another is called.
const ROUND_TRIPS: [(&str, &str); 7] = [
    ("encode", "decode"),
    ("serialize", "deserialize"),
    ("serialize", "parse"),
    ("marshal", "unmarshal"),
    ("compress", "decompress"),
    ("encrypt", "decrypt"),
    ("pack", "unpack"),
];

pub fn check(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    let enums = enums(syntax);
    for (index, token) in syntax.tokens.iter().enumerate() {
        match token.kind {
            "orelse" => check_orelse(context, index),
            "catch" => check_swallowed(context, index),
            "return" => check_returned_local(context, index),
            "switch" => check_enum_switch(context, index, &enums),
            "identifier" if token.text == "std" => check_direct_source(context, index),
            "identifier" if ALLOCATING.contains(&token.text) => check_allocation(context, index),
            _ => {}
        }
    }
    for function in &syntax.functions {
        check_parameter_count(context, function);
        check_sentinels(context, function);
    }
    check_round_trips(context);
}

/// The innermost function whose body holds the token.
fn enclosing<'s, 'a>(syntax: &'s Syntax<'a>, index: usize) -> Option<&'s Function<'a>> {
    let holding = syntax.functions.iter().filter(|f| f.body.holds(index));
    holding.max_by_key(|function| function.body.first)
}

/// R3: `self.allocator.alloc(...)`. A function that takes an allocator is already reported, at
/// its signature.
fn check_allocation(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    if index < 2 || !syntax.is(index - 1, ".") || !syntax.is(index + 1, "(") {
        return;
    }
    let receiver = syntax.tokens[index - 2].text;
    let is_allocator = receiver == "gpa" || receiver.to_lowercase().ends_with("allocator");
    // `page_allocator` and the like are reported by name.
    if !is_allocator || GLOBAL_ALLOCATORS.contains(&receiver) || syntax.in_test(index) {
        return;
    }
    let Some(function) = enclosing(syntax, index) else {
        return;
    };
    let is_shown = function
        .parameter_types
        .iter()
        .any(|range| (range.first..=range.last).any(|at| syntax.text_is(at, "Allocator")));
    if is_shown || function.comptime_only || has_setup_name(context, function.name) {
        return;
    }
    let message = format!(
        "fn {} allocates after setup, and its signature doesn't say so; reserve it in an init \
         function",
        function.name
    );
    context.at_token("R3", index, message);
}

fn check_orelse(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    if !syntax.is(index + 1, "unreachable")
        || syntax.in_test(index)
        || syntax.comptime_blocks.iter().any(|r| r.holds(index))
    {
        return;
    }
    let (line, line_last) = (syntax.tokens[index].line, syntax.tokens[index + 1].line);
    if !context.has_proof(line) && !context.has_proof(line_last) {
        let words = context.limits.proof_words_min;
        let message = format!(
            "`orelse unreachable` needs a comment proving it: {words}+ words on why it can't be \
             null"
        );
        context.at_token("R7", index, message);
    }
}

/// R7: `catch |e| { _ = e; }`, which is `catch {}` with more steps.
fn check_swallowed(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let shape = [
        "|",
        "identifier",
        "|",
        "{",
        "identifier",
        "=",
        "identifier",
        ";",
        "}",
    ];
    let matches = shape
        .iter()
        .zip(index + 1..)
        .all(|(kind, at)| syntax.is(at, kind));
    if matches
        && syntax.text_is(index + 5, "_")
        && syntax.tokens[index + 2].text == syntax.tokens[index + 7].text
    {
        let message = "`catch |e| { _ = e; }` silently drops the error";
        context.at_token("R7", index, message.to_owned());
    }
}

/// R24: `return &local;` and `return local[a..b];`, for a `var` of this function. A `const`
/// can be static memory, so it is left alone, as is a slice of what isn't written as an array.
fn check_returned_local(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let is_address = syntax.is(index + 1, "&") && syntax.is(index + 3, ";");
    let name_at = if is_address { index + 2 } else { index + 1 };
    let is_slice = !is_address && syntax.is(index + 2, "[") && is_whole_slice(syntax, index + 2);
    if !syntax.is(name_at, "identifier") || !(is_address || is_slice) {
        return;
    }
    let Some(function) = enclosing(syntax, index) else {
        return;
    };
    let name = syntax.tokens[name_at].text;
    let is_local = (function.body.first + 1..index).any(|at| {
        let is_static = syntax.is(at - 1, "threadlocal") || syntax.is(at - 1, "comptime");
        let is_array = syntax.is(at + 2, ":")
            && syntax.is(at + 3, "[")
            && !matches!(syntax.tokens[at + 4].kind, "]" | "*" | ":");
        syntax.is(at, "var")
            && syntax.text_is(at + 1, name)
            && !is_static
            && (is_address || is_array)
            && is_directly_in(syntax, function, at)
            && is_in_scope(syntax, at, index)
    });
    if is_local {
        let message = format!("returns memory of `{name}`, which ends with this function");
        context.at_token("R24", index, message);
    }
}

/// Whether the block that holds `from` is still open at `to`.
fn is_in_scope(syntax: &Syntax<'_>, from: usize, to: usize) -> bool {
    let mut depth: usize = 0;
    for token in &syntax.tokens[from..to] {
        match token.kind {
            "{" => depth += 1,
            "}" if depth == 0 => return false,
            "}" => depth -= 1,
            _ => {}
        }
    }
    true
}

/// Whether a token is in the function itself, not in a function or container inside it.
fn is_directly_in(syntax: &Syntax<'_>, function: &Function<'_>, index: usize) -> bool {
    let is_outermost = enclosing(syntax, index).is_some_and(|f| f.body == function.body);
    let line = syntax.tokens[index].line;
    let is_member = syntax.members.iter().any(|member| {
        matches!(member, super::syntax::Member::Declaration { name, line: at, .. }
            if *at == line && syntax.text_is(index + 1, name))
    });
    is_outermost && !is_member
}

/// `[a..b];`: one slicing that ends the statement.
fn is_whole_slice(syntax: &Syntax<'_>, open: usize) -> bool {
    let mut depth: usize = 0;
    let mut has_range = false;
    for at in open..syntax.tokens.len() {
        match syntax.tokens[at].kind {
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return has_range && syntax.is(at + 1, ";");
                }
            }
            ".." if depth == 1 => has_range = true,
            _ => {}
        }
    }
    false
}

/// The values of each enum and tagged union that the file declares.
fn enums<'a>(syntax: &Syntax<'a>) -> Vec<Vec<&'a str>> {
    let mut enums = Vec::new();
    for index in 0..syntax.tokens.len() {
        let is_union = syntax.is(index, "union") && syntax.is(index + 1, "(");
        if !syntax.is(index, "enum") && !is_union {
            continue;
        }
        let open = if syntax.is(index + 1, "(") {
            closing_paren(syntax, index + 1) + 1
        } else {
            index + 1
        };
        if !syntax.is(open, "{") {
            continue; // The `enum` in `union(enum)`.
        }
        let mut depth: usize = 0;
        let mut values = Vec::new();
        for at in open..syntax.tokens.len() {
            let token = syntax.tokens[at];
            match token.kind {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                // A value comes first in the list, or after a comma or a declaration.
                "identifier"
                    if depth == 1
                        && matches!(syntax.tokens[at - 1].kind, "{" | "," | "}" | ";")
                        && [",", "}", "=", ":"]
                            .iter()
                            .any(|next| syntax.is(at + 1, next)) =>
                {
                    values.push(token.text);
                }
                _ => {}
            }
        }
        enums.push(values);
    }
    enums
}

/// S16: every other prong names values (`.a, .b =>`) of an enum that this file declares, and `else`
/// takes the rest. Without types, those of other files can't be told from enums with too many
/// values to name, such as `builtin.os.tag` and the compiler's token tags. One that stops the
/// program or the build doesn't hide a new value.
fn check_enum_switch(context: &mut Context<'_, '_>, index: usize, enums: &[Vec<&str>]) {
    let syntax = context.syntax;
    if !syntax.is(index + 1, "(") || syntax.in_test(index) {
        return;
    }
    let open = closing_paren(syntax, index + 1) + 1;
    if !syntax.is(open, "{") || syntax.text_is(index + 2, "builtin") {
        return;
    }
    let mut depth: usize = 0;
    let mut in_label = true;
    let mut names: Vec<&str> = Vec::new();
    let mut other = None;
    for at in open..syntax.tokens.len() {
        let kind = syntax.tokens[at].kind;
        if depth == 1 && in_label && kind != "}" {
            match kind {
                "." if syntax.is(at + 1, "identifier") => {
                    names.push(syntax.tokens[at + 1].text);
                }
                "identifier" if syntax.is(at - 1, ".") => {}
                "," => {}
                "else" => other = Some(at),
                "=>" => in_label = false,
                _ => return, // A number, a range or a type: not only enum values.
            }
            continue;
        }
        match kind {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            "," if depth == 1 => in_label = true,
            _ => {}
        }
    }
    let is_known = |tags: &Vec<&str>| !names.is_empty() && names.iter().all(|n| tags.contains(n));
    let Some(at) = other.filter(|_| enums.iter().any(is_known)) else {
        return;
    };
    // `else => unreachable`, `else => |tag| @panic(...)`.
    let first = if syntax.is(at + 2, "|") {
        at + 5
    } else {
        at + 2
    };
    let stops = syntax.is(first, "unreachable")
        || ["@panic", "@compileError"]
            .iter()
            .any(|name| syntax.text_is(first, name));
    if !stops {
        let message = "`else` takes enum values that no prong names; name each one";
        context.at_token("S16", at, message.to_owned());
    }
}

/// S28, outside tests and `main`, which is where the real ones are made.
fn check_direct_source(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let follows = |from: usize, path: &[&str]| {
        path.iter().enumerate().all(|(step, name)| {
            syntax.is(from + step * 2, ".") && syntax.text_is(from + step * 2 + 1, name)
        })
    };
    let is_source = DIRECT_SOURCES.iter().any(|path| follows(index + 1, path));
    let is_system = SYSTEM_MODULES.iter().any(|path| {
        let after = index + 1 + path.len() * 2;
        follows(index + 1, path)
            && syntax.is(after, ".")
            && syntax.is(after + 2, "(")
            && SYSTEM_CALLS
                .iter()
                .any(|name| syntax.text_is(after + 1, name))
    });
    if !(is_source || is_system) || syntax.in_test(index) {
        return;
    }
    if enclosing(syntax, index).is_some_and(|function| function.name == "main") {
        return;
    }
    let message = "goes around `std.Io`, so no test can choose what it returns";
    context.at_token("S28", index, message.to_owned());
}

/// S7: `self` and C's own signatures don't count.
fn check_parameter_count(context: &mut Context<'_, '_>, function: &Function<'_>) {
    let is_c = function.parameter_types.first().is_some_and(|range| {
        let signatures = &context.syntax.c_signatures;
        signatures.iter().any(|c| c.holds(range.first))
    });
    let names = function.parameters.iter().map(|parameter| parameter.name);
    let count = names.filter(|name| *name != Some("self")).count();
    let maximum = limit(context.limits.parameters_max);
    if count > maximum && !is_c {
        let message = format!(
            "fn {} takes {count} parameters, over {maximum}; use an options struct",
            function.name
        );
        context.at_line("S7", function.line_fn, message);
    }
}

/// R24: memory with a sentinel is one item longer than its slice says. Freed through a slice
/// that forgot the sentinel, it is given back with the wrong size.
fn check_sentinels(context: &mut Context<'_, '_>, function: &Function<'_>) {
    let syntax = context.syntax;
    let Range { first, last } = function.body;
    let calls = (first..=last).filter(|&at| {
        syntax.is(at + 1, "(") && SENTINEL_CALLS.iter().any(|name| syntax.text_is(at, name))
    });
    for call in calls {
        // Back to the `=` of `const name = try allocator.dupeZ(...)`.
        let is_path = |at: &usize| matches!(syntax.tokens[*at].kind, "identifier" | "." | "try");
        let Some(equals) = (first..call).rev().find(|at| !is_path(at)) else {
            continue;
        };
        if !syntax.is(equals, "=") {
            continue;
        }
        let Some(keyword) = (first..equals)
            .rev()
            .take_while(|&at| !matches!(syntax.tokens[at].kind, ";" | "{" | "}"))
            .find(|&at| {
                matches!(syntax.tokens[at].kind, "const" | "var") && syntax.is(at + 1, "identifier")
            })
        else {
            continue;
        };
        let name = syntax.tokens[keyword + 1].text;
        let drops_sentinel = syntax.is(keyword + 2, ":")
            && syntax.is(keyword + 3, "[")
            && syntax.is(keyword + 4, "]");
        let freed = (call..last).find(|&at| {
            syntax.text_is(at, "free")
                && syntax.is(at + 1, "(")
                && syntax.text_is(at + 2, name)
                && (syntax.is(at + 3, "[") || drops_sentinel && syntax.is(at + 3, ")"))
        });
        if let Some(at) = freed {
            let message = format!("frees `{name}` without its sentinel, so with the wrong size");
            context.at_token("R24", at, message);
        }
    }
}

/// S29, only in a file with tests of its own: those in another file can't be seen from here.
fn check_round_trips(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    if syntax.named_tests.is_empty() {
        return;
    }
    let is_used = |test: &Range, name: &str| {
        (test.first..=test.last).any(|at| syntax.is(at, "identifier") && syntax.text_is(at, name))
    };
    let mut found = Vec::new();
    for there in syntax.functions.iter().filter(|function| function.is_pub) {
        for (forward, backward) in ROUND_TRIPS {
            let Some(rest) = there.name.strip_prefix(forward) else {
                continue;
            };
            if rest.starts_with(char::is_lowercase) {
                continue; // `encodedLen` encodes nothing.
            }
            let back = syntax.functions.iter().find(|function| {
                function.is_pub
                    && function.container == there.container
                    && function.name.strip_prefix(backward) == Some(rest)
            });
            let Some(back) = back else {
                continue;
            };
            let is_tested = syntax
                .named_tests
                .iter()
                .any(|test| is_used(test, there.name) && is_used(test, back.name));
            if !is_tested {
                found.push((there.line_fn, there.name, back.name));
            }
        }
    }
    for (line, there, back) in found {
        let message = format!(
            "no test here uses `{there}` and `{back}` together; a round trip needs no expected \
             value"
        );
        context.at_line("S29", line, message);
    }
}
