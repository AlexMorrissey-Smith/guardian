//! The rule and suggestion checks for Zig, ported from the legacy `tools/tidy.zig`. Most are
//! patterns in the token stream; the rest read the structures `Syntax` gathered.

use super::syntax::{Function, Member, Range, Syntax};
use crate::finding::Finding;
use crate::languages::Comment;
use crate::registry::Limits;
use std::collections::HashMap;

/// S9: words that abbreviate a clearer word.
const ABBREVIATIONS: [&str; 15] = [
    "idx", "cnt", "src", "dst", "dest", "buf", "tmp", "val", "num", "arr", "str", "res", "ret",
    "msg", "ptr",
];
const BUILTINS_POINTER: [&str; 4] = ["@ptrCast", "@intFromPtr", "@ptrFromInt", "@alignCast"];
const BUILTINS_REFLECTION: [&str; 4] = ["@typeInfo", "@Type", "@field", "@cImport"];
/// R3: allocators in globals, which reach memory without being passed in.
const GLOBAL_ALLOCATORS: [&str; 4] = [
    "page_allocator",
    "c_allocator",
    "raw_c_allocator",
    "smp_allocator",
];
/// S6 skips calls whose name contains one of these: their `.{}` is an empty argument list.
const FORMAT_FUNCTIONS: [&str; 6] = ["print", "report", "format", "log", "panic", "warn"];
/// S6 skips these too: their `.{}` is a tuple of arguments for another function.
const ARGUMENT_TUPLE_FUNCTIONS: [&str; 1] = ["checkAllAllocationFailures"];

/// What every check reads: the syntax, the lines, the comments, and the limits.
pub struct Context<'s, 'a> {
    pub syntax: &'s Syntax<'a>,
    pub text: &'a str,
    pub lines: Vec<&'a str>,
    pub line_starts: Vec<usize>,
    pub comments: HashMap<usize, &'a str>,
    pub limits: &'s Limits,
    pub setup_prefixes: &'s [String],
    pub findings: Vec<Finding>,
}

impl<'s, 'a> Context<'s, 'a> {
    pub fn new(
        syntax: &'s Syntax<'a>,
        text: &'a str,
        comments: &[Comment<'a>],
        limits: &'s Limits,
        setup_prefixes: &'s [String],
    ) -> Context<'s, 'a> {
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Context {
            syntax,
            text,
            lines: text.lines().collect(),
            line_starts,
            comments: comments
                .iter()
                .map(|comment| (comment.line, comment.text))
                .collect(),
            limits,
            setup_prefixes,
            findings: Vec::new(),
        }
    }

    /// A finding at a token, with its column.
    pub fn at_token(&mut self, id: &'static str, token: usize, message: String) {
        let start = self.syntax.tokens[token].start;
        let line = self.syntax.tokens[token].line;
        let line_start = self.line_starts.get(line - 1).copied().unwrap_or(0);
        let column = self.text[line_start..start].chars().count() + 1;
        self.findings.push(Finding::at(id, line, column, message));
    }

    pub fn at_line(&mut self, id: &'static str, line: usize, message: String) {
        self.findings.push(Finding::at(id, line, 1, message));
    }

    fn at_function(&mut self, id: &'static str, function: &Function<'_>, message: String) {
        let mut finding = Finding::at(id, function.line_first, 1, message);
        finding.line_last = function.line_last;
        self.findings.push(finding);
    }

    /// A comment on the line, or in the comment block directly above it, of at least
    /// `proof_words_min` words: a reason, not just a word.
    pub fn has_proof(&self, line: usize) -> bool {
        let minimum = limit(self.limits.proof_words_min);
        if self
            .comments
            .get(&line)
            .is_some_and(|comment| word_count(comment) >= minimum)
        {
            return true;
        }
        let above = self.lines[..(line - 1).min(self.lines.len())].iter().rev();
        let block = above
            .map(|text| text.trim_start())
            .take_while(|text| text.starts_with("//"));
        block.map(word_count).sum::<usize>() >= minimum
    }

    /// A comment on the line, or on the line directly above.
    pub fn has_comment(&self, line: usize) -> bool {
        self.comments.contains_key(&line)
            || line >= 2
                && self
                    .lines
                    .get(line - 2)
                    .is_some_and(|above| above.trim_start().starts_with("//"))
    }
}

fn limit(value: u32) -> usize {
    usize::try_from(value).expect("a u32 limit fits in usize on every supported target")
}

/// Words with a letter in them: `//` and `!` don't count, nor do bare numbers.
fn word_count(text: &str) -> usize {
    text.split([' ', '\t', '/', '!'])
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count()
}

pub fn check(context: &mut Context<'_, '_>) {
    let assertions = check_tokens(context);
    check_functions(context, assertions);
    check_members(context);
    let syntax = context.syntax;
    for &(name, line) in &syntax.declarations {
        check_name(context, name, line);
    }
    for &line in &syntax.pointer_to_pointer {
        context.at_line("R9", line, "pointer to pointer; use one level".to_owned());
    }
    for &line in &syntax.function_pointers {
        context.at_line(
            "R9",
            line,
            "function pointer; dispatch with a switch".to_owned(),
        );
    }
    for &(line, branches) in &syntax.if_chains {
        let message = format!("`else if` chain of {branches}; nest the ifs or switch on one value");
        context.at_line("S4", line, message);
    }
}

/// The token-level checks. Returns how many real assertions non-test code makes.
fn check_tokens(context: &mut Context<'_, '_>) -> usize {
    let syntax = context.syntax;
    let mut assertions = 0;
    for (index, token) in syntax.tokens.iter().enumerate() {
        match token.kind {
            "while" => check_while(context, index),
            "catch" => check_catch(context, index),
            "builtin_identifier" => check_builtin(context, index),
            "!" if syntax.is(index + 1, "(") => {
                context.at_token(
                    "S3",
                    index,
                    "negated condition `!(...)`; state it positively".to_owned(),
                );
            }
            "/" | "/=" => check_division(context, index),
            "." => check_default_options(context, index),
            "identifier" => {
                if is_assert_call(syntax, index) {
                    check_compound_assert(context, index);
                    let empty = check_tautology(context, index);
                    if !empty && !syntax.in_test(index) {
                        assertions += 1;
                    }
                }
                check_debug_print(context, index);
            }
            _ => {}
        }
    }
    assertions
}

fn check_while(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    if syntax.is(index + 1, "(") && syntax.text_is(index + 2, "true") && syntax.is(index + 3, ")") {
        context.at_token("R2", index, "`while (true)` has no upper bound".to_owned());
    }
}

fn check_catch(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let line = syntax.tokens[index].line;
    if syntax.is(index + 1, "{") && syntax.is(index + 2, "}") {
        context.at_token(
            "R7",
            index,
            "`catch {}` silently drops the error".to_owned(),
        );
    }
    if syntax.is(index + 1, "unreachable") {
        let unreachable_line = syntax.tokens[index + 1].line;
        if !context.has_proof(line) && !context.has_proof(unreachable_line) {
            let words = context.limits.proof_words_min;
            let message = format!(
                "`catch unreachable` needs a comment proving it: {words}+ words on why the error can't happen"
            );
            context.at_token("R7", index, message);
        }
    }
    // S12: `catch |err| return err` is `try` written the long way.
    let rethrows = syntax.is(index + 1, "|")
        && syntax.is(index + 3, "|")
        && syntax.is(index + 4, "return")
        && syntax.is(index + 5, "identifier")
        && syntax.tokens.get(index + 2).map(|token| token.text)
            == syntax.tokens.get(index + 5).map(|token| token.text)
        && !syntax.is(index + 6, ".");
    if rethrows {
        context.at_token(
            "S12",
            index,
            "`catch |e| return e` is `try`; handle it or use `try`".to_owned(),
        );
    }
}

fn check_builtin(context: &mut Context<'_, '_>, index: usize) {
    let name = context.syntax.tokens[index].text;
    if BUILTINS_POINTER.contains(&name) {
        context.at_token("R9", index, format!("{name} needs a justification"));
    }
    if BUILTINS_REFLECTION.contains(&name) {
        context.at_token("R8", index, format!("{name} is reflection; keep it rare"));
    }
}

/// S5: plain `/` hides how the result rounds. Float division is left alone.
fn check_division(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let before = index
        .checked_sub(1)
        .and_then(|at| syntax.tokens.get(at))
        .map_or("", |token| token.text);
    let after = syntax.tokens.get(index + 1).map_or("", |token| token.text);
    if is_float_literal(before) || is_float_literal(after) {
        return;
    }
    let message = "`/` hides rounding; use @divExact, @divFloor or std.math.divCeil";
    context.at_token("S5", index, message.to_owned());
}

fn is_float_literal(text: &str) -> bool {
    if !text.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    if text.starts_with("0x") {
        return text.contains(['p', 'P']);
    }
    text.contains(['.', 'e', 'E'])
}

/// S6: `f(x, .{})` relies on every default. Format calls (`print(format, .{})`) are fine.
fn check_default_options(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    if index < 2 || !syntax.is(index + 1, "{") || !syntax.is(index + 2, "}") {
        return;
    }
    let before = syntax.tokens[index - 1].kind;
    if before != "(" && before != "," {
        return;
    }
    if before == "," && syntax.is(index - 2, "string") {
        return;
    }
    let Some(callee) = callee_of_argument(syntax, index) else {
        return;
    };
    let lowered = callee.to_ascii_lowercase();
    if FORMAT_FUNCTIONS.iter().any(|name| lowered.contains(name))
        || ARGUMENT_TUPLE_FUNCTIONS.contains(&callee)
    {
        return;
    }
    context.at_token(
        "S6",
        index,
        "call passes `.{}`; spell out the options it relies on".to_owned(),
    );
}

/// The name of the function called with the argument at `index`.
fn callee_of_argument<'a>(syntax: &Syntax<'a>, index: usize) -> Option<&'a str> {
    let mut depth: usize = 0;
    for cursor in (0..index).rev() {
        match syntax.tokens[cursor].kind {
            ")" | "}" | "]" => depth += 1,
            "{" | "[" => depth = depth.saturating_sub(1),
            "(" if depth == 0 => {
                let callee = cursor.checked_sub(1)?;
                return syntax
                    .is(callee, "identifier")
                    .then(|| syntax.tokens[callee].text);
            }
            "(" => depth -= 1,
            _ => {}
        }
    }
    None
}

/// S13: a leftover `std.debug.print` outside tests.
fn check_debug_print(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let is_print = syntax.text_is(index, "std")
        && syntax.is(index + 1, ".")
        && syntax.text_is(index + 2, "debug")
        && syntax.is(index + 3, ".")
        && syntax.text_is(index + 4, "print");
    if is_print && !syntax.in_test(index) {
        let message = "std.debug.print outside a test; remove it or log on purpose";
        context.at_token("S13", index, message.to_owned());
    }
}

fn is_assert_call(syntax: &Syntax<'_>, index: usize) -> bool {
    let is_declaration = index > 0 && syntax.is(index - 1, "fn");
    syntax.text_is(index, "assert") && !is_declaration && syntax.is(index + 1, "(")
}

/// The `)` that closes the `(` at `open`, or the last token if the file ends first.
fn closing_paren(syntax: &Syntax<'_>, open: usize) -> usize {
    let mut depth: usize = 0;
    for (index, token) in syntax.tokens.iter().enumerate().skip(open) {
        match token.kind {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    syntax.tokens.len() - 1
}

/// R12: `assert(a and b)` should be `assert(a); assert(b);` so a failure names its cause.
fn check_compound_assert(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let close = closing_paren(syntax, index + 1);
    let mut depth: usize = 0;
    for token in &syntax.tokens[index + 1..=close] {
        match token.kind {
            "(" => depth += 1,
            ")" => depth -= 1,
            "and" if depth == 1 => {
                let message = "split `assert(a and b)` into `assert(a); assert(b);`";
                return context.at_token("R12", index, message.to_owned());
            }
            _ => {}
        }
    }
}

/// R5: an assertion that can't fail checks nothing, so it is reported and isn't counted.
/// Returns whether the assertion at `index` is one.
fn check_tautology(context: &mut Context<'_, '_>, index: usize) -> bool {
    let syntax = context.syntax;
    let open = index + 1;
    let close = closing_paren(syntax, open);
    if close <= open + 1 {
        return false;
    }
    let Some(reason) = tautology(
        syntax,
        Range {
            first: open + 1,
            last: close - 1,
        },
    ) else {
        return false;
    };
    context.at_token("R5", index, format!("assertion checks nothing: {reason}"));
    true
}

/// Why the expression in `range` can't be false, or None.
fn tautology(syntax: &Syntax<'_>, range: Range) -> Option<&'static str> {
    let text = |index: usize| syntax.tokens[index].text;
    if range.first == range.last && text(range.first) == "true" {
        return Some("it is `true`");
    }
    let mut depth: usize = 0;
    for index in range.first..=range.last {
        match syntax.tokens[index].kind {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "or" if depth == 0
                && (text(index - 1) == "true" || syntax.text_is(index + 1, "true")) =>
            {
                return Some("`or true` is always true");
            }
            kind @ ("==" | "<=" | ">=")
                if depth == 0 && index != range.first && index != range.last =>
            {
                let left = Range {
                    first: range.first,
                    last: index - 1,
                };
                let right = Range {
                    first: index + 1,
                    last: range.last,
                };
                if same_tokens(syntax, left, right) {
                    return Some("both sides are the same expression");
                }
                let at_least_zero =
                    kind == ">=" && index + 1 == range.last && text(range.last) == "0";
                if at_least_zero && text(index - 1) == "len" {
                    return Some("a length is never negative");
                }
            }
            _ => {}
        }
    }
    None
}

fn same_tokens(syntax: &Syntax<'_>, a: Range, b: Range) -> bool {
    a.last - a.first == b.last - b.first
        && (a.first..=a.last)
            .zip(b.first..=b.last)
            .all(|(left, right)| syntax.tokens[left].text == syntax.tokens[right].text)
}

fn check_functions(context: &mut Context<'_, '_>, assertions: usize) {
    let syntax = context.syntax;
    let trivial = limit(context.limits.function_lines_trivial);
    let maximum = limit(context.limits.function_lines_max);
    let near = limit(context.limits.function_lines_near);
    let mut counted = 0;
    for function in &syntax.functions {
        check_signature(context, function);
        let lines = function.lines();
        // Test helpers check with `expect`; R5 is about the code under test.
        if lines > trivial && !syntax.in_test(function.body.first) {
            counted += 1;
            if !(function.body.first..=function.body.last)
                .any(|index| syntax.is(index, "identifier") && is_assert_call(syntax, index))
            {
                let message = format!(
                    "fn {} has no assertions; check its arguments or result",
                    function.name
                );
                context.at_function("S2", function, message);
            }
        }
        if lines > maximum {
            let message = format!(
                "fn {} is {lines} lines; the limit is {maximum}",
                function.name
            );
            context.at_function("R4", function, message);
        } else if lines >= near {
            let message = format!(
                "fn {} is {lines} lines, close to {maximum}; split it soon",
                function.name
            );
            context.at_function("S1", function, message);
        }
    }
    let minimum = limit(context.limits.assertions_per_function_min) * counted;
    if assertions < minimum {
        let mut finding = Finding::at(
            "R5",
            1,
            1,
            format!("{assertions} assertions for {counted} non-trivial functions; need {minimum}"),
        );
        finding.line_last = context.lines.len().max(1);
        finding.whole_file = true;
        context.findings.push(finding);
    }
    check_recursion(context);
    check_global_allocators(context);
}

fn is_setup_function(context: &Context<'_, '_>, name: &str) -> bool {
    name == "main"
        || context
            .setup_prefixes
            .iter()
            .any(|prefix| name.starts_with(prefix.as_str()))
}

/// R3 allocator parameters, R7 inferred error sets, and the S7, S9, S11 parameter advice.
fn check_signature(context: &mut Context<'_, '_>, function: &Function<'_>) {
    let syntax = context.syntax;
    let line = function.line_fn;
    if !is_setup_function(context, function.name) {
        for range in &function.parameter_types {
            if (range.first..=range.last).any(|index| syntax.text_is(index, "Allocator")) {
                let message = format!(
                    "fn {} takes an Allocator but is not a setup function",
                    function.name
                );
                context.at_line("R3", line, message);
            }
        }
    }
    if function.is_pub && function.name != "main" && function.inferred_error_set {
        let message = format!(
            "pub fn {} infers its error set; declare error{{...}}!T",
            function.name
        );
        context.at_line("R7", line, message);
    }
    let mut previous: Option<&str> = None;
    for parameter in &function.parameters {
        if parameter.is_anytype && parameter.name != Some("args") {
            let message = format!(
                "fn {} takes `anytype`; a concrete type shows the interface",
                function.name
            );
            context.at_line("S11", line, message);
        }
        if let Some(name) = parameter.name {
            check_name(context, name, line);
        }
        if let (Some(current), Some(before)) = (parameter.type_text, previous)
            && current == before
            && is_swappable(current)
        {
            let message = format!(
                "fn {}: adjacent `{current}` parameters; use an options struct",
                function.name
            );
            context.at_line("S7", line, message);
        }
        previous = parameter.type_text;
    }
}

/// Numbers and bools: two neighbours of these can be passed in the wrong order unnoticed.
fn is_swappable(type_text: &str) -> bool {
    if type_text == "bool" || type_text == "usize" {
        return true;
    }
    let mut characters = type_text.chars();
    let starts_numeric = characters.next().is_some_and(|first| "uif".contains(first));
    type_text.len() >= 2 && starts_numeric && characters.all(|c| c.is_ascii_digit())
}

/// S9: an abbreviation as one of a name's `_`-separated words.
fn check_name(context: &mut Context<'_, '_>, name: &str, line: usize) {
    let abbreviates = name.split('_').any(|word| {
        ABBREVIATIONS
            .iter()
            .any(|short| word.eq_ignore_ascii_case(short))
    });
    if abbreviates {
        context.at_line(
            "S9",
            line,
            format!("`{name}` abbreviates; write the word out"),
        );
    }
}

/// R1: a call graph of this file's functions; a function in a cycle is recursive. A bare
/// call `f()` reaches functions declared in an enclosing container, and `self.f()` the
/// caller's own container.
fn check_recursion(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    let functions = &syntax.functions;
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, function) in functions.iter().enumerate() {
        by_name.entry(function.name).or_default().push(index);
    }
    let mut calls: Vec<Vec<usize>> = vec![Vec::new(); functions.len()];
    for (i, caller) in functions
        .iter()
        .enumerate()
        .filter(|(_, caller)| !caller.comptime_only)
    {
        for index in caller.body.first..=caller.body.last {
            let Some((name, through_self)) = call_at(syntax, index) else {
                continue;
            };
            for &j in by_name.get(name).map_or(&[][..], Vec::as_slice) {
                if can_reach(caller, name, through_self, &functions[j]) {
                    calls[i].push(j);
                }
            }
        }
        calls[i].sort_unstable();
        calls[i].dedup();
    }
    for (function, recursive) in functions.iter().zip(in_cycles(&calls)) {
        if recursive {
            let message = format!(
                "fn {} is recursive, directly or through other functions in this file",
                function.name
            );
            context.at_function("R1", function, message);
        }
    }
}

/// Which nodes of a directed graph lie on a cycle: Tarjan's strongly connected components,
/// written with an explicit stack so it doesn't recurse itself. Linear in nodes and edges.
fn in_cycles(edges: &[Vec<usize>]) -> Vec<bool> {
    const UNVISITED: usize = usize::MAX;
    let count = edges.len();
    let mut order = vec![UNVISITED; count];
    let mut low = vec![0; count];
    let mut on_stack = vec![false; count];
    let mut stack: Vec<usize> = Vec::with_capacity(count);
    let mut cyclic = vec![false; count];
    let mut next = 0;
    for root in 0..count {
        if order[root] != UNVISITED {
            continue;
        }
        // Each entry is a node and how many of its edges are done.
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        order[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&(node, done)) = work.last() {
            if let Some(&target) = edges[node].get(done) {
                work.last_mut()
                    .expect("the loop just read the last entry")
                    .1 += 1;
                if order[target] == UNVISITED {
                    order[target] = next;
                    low[target] = next;
                    next += 1;
                    stack.push(target);
                    on_stack[target] = true;
                    work.push((target, 0));
                } else if on_stack[target] {
                    low[node] = low[node].min(order[target]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let mut component = Vec::new();
                for _ in 0..count {
                    let member = stack.pop().expect("a component's members are on the stack");
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                if component.len() > 1 || edges[node].contains(&node) {
                    for &member in &component {
                        cyclic[member] = true;
                    }
                }
            }
        }
    }
    cyclic
}

#[expect(
    clippy::similar_names,
    reason = "caller and callee are the two ends of a call"
)]
fn can_reach(caller: &Function<'_>, name: &str, through_self: bool, callee: &Function<'_>) -> bool {
    if callee.comptime_only || callee.name != name {
        return false;
    }
    if through_self {
        return callee.container.first == caller.container.first;
    }
    callee.container.contains(caller.body)
}

/// A call at `index`: the name, and whether it goes through `self` or `Self`.
fn call_at<'a>(syntax: &Syntax<'a>, index: usize) -> Option<(&'a str, bool)> {
    if !syntax.is(index, "identifier") || !syntax.is(index + 1, "(") {
        return None;
    }
    let name = syntax.tokens[index].text;
    if index < 2 {
        return Some((name, false));
    }
    match syntax.tokens[index - 1].kind {
        "fn" => None,
        "." => matches!(syntax.tokens[index - 2].text, "self" | "Self").then_some((name, true)),
        _ => Some((name, false)),
    }
}

/// R3: memory reached without an allocator parameter: a global allocator
/// (`std.heap.page_allocator`), or one made on the spot (`state.allocator()`). Only setup
/// functions, and tests, may do this.
fn check_global_allocators(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    for index in 1..syntax.tokens.len() {
        if !syntax.is(index, "identifier") || !syntax.is(index - 1, ".") {
            continue;
        }
        let name = syntax.tokens[index].text;
        let is_made = name == "allocator" && syntax.is(index + 1, "(") && syntax.is(index + 2, ")");
        if (!is_made && !GLOBAL_ALLOCATORS.contains(&name)) || syntax.in_test(index) {
            continue;
        }
        let enclosing = syntax
            .functions
            .iter()
            .filter(|function| function.body.holds(index))
            .max_by_key(|function| function.body.first);
        if enclosing.is_some_and(|function| is_setup_function(context, function.name)) {
            continue;
        }
        let message = format!("`{name}` gets memory outside setup; reserve it in an init function");
        context.at_token("R3", index, message);
    }
}

/// R6 mutable container state, S8 `usize` fields, S10 limit names.
fn check_members(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    for member in &syntax.members {
        match *member {
            Member::Field {
                type_text: Some("usize"),
                line,
            } => {
                context.at_line(
                    "S8",
                    line,
                    "`usize` field; use a sized integer such as u32 or u64".to_owned(),
                );
            }
            Member::Field { .. } => {}
            Member::Declaration { is_var, name, line } => {
                if is_var {
                    context.at_line(
                        "R6",
                        line,
                        "container-level `var` is mutable global state".to_owned(),
                    );
                }
                for prefix in ["max_", "min_", "MAX_", "MIN_"] {
                    if let Some(rest) = name.strip_prefix(prefix) {
                        let qualifier = &prefix[..3];
                        let message =
                            format!("`{name}`: put the qualifier last, as in `{rest}_{qualifier}`");
                        context.at_line("S10", line, message);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cycles of every shape are found, and nothing else.
    #[test]
    fn in_cycles_finds_exactly_the_cycles() {
        assert_eq!(in_cycles(&[]), Vec::<bool>::new());
        assert_eq!(in_cycles(&[vec![0]]), [true]);
        assert_eq!(in_cycles(&[vec![1], vec![0], vec![]]), [true, true, false]);
        assert_eq!(
            in_cycles(&[vec![1], vec![2], vec![]]),
            [false, false, false]
        );
        // 0 -> 1 -> 2 -> 1, and 3 -> 0.
        assert_eq!(
            in_cycles(&[vec![1], vec![2], vec![1], vec![0]]),
            [false, true, true, false]
        );
    }
}
