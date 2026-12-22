//! The rule and suggestion checks for Zig, ported from the legacy `tools/tidy.zig`. Most are
//! patterns in the token stream; the rest read the structures `Syntax` gathered.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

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
const BUILTINS_POINTER: [&str; 6] = [
    "@ptrCast",
    "@intFromPtr",
    "@ptrFromInt",
    "@alignCast",
    "@constCast",
    "@fieldParentPtr",
];
const BUILTINS_REFLECTION: [&str; 7] = [
    "@typeInfo",
    "@Type",
    "@field",
    "@hasField",
    "@hasDecl",
    "@typeName",
    "@cImport",
];
/// R10: a test that calls nothing whose name holds one of these, and has no `try`, can't fail
/// for a wrong result.
const CHECKING_WORDS: [&str; 5] = ["expect", "check", "fuzz", "assert", "verify"];
/// R3: allocators in globals, which reach memory without being passed in.
pub const GLOBAL_ALLOCATORS: [&str; 4] = [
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
        word_count(&block.collect::<Vec<_>>().join(" ")) >= minimum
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

/// A loop this long takes over a second even if each turn takes one instruction.
const TURNS_MAX: u64 = 1 << 32;
/// The integer types whose largest number is that large.
const HUGE_TYPES: [&str; 6] = ["u32", "u64", "u128", "usize", "i64", "i128"];
/// What `catch` can put in an error's place without saying there was one.
const PLAIN_VALUES: [&str; 7] = [
    "integer",
    "float",
    "string",
    "true",
    "false",
    "null",
    "undefined",
];

pub fn limit(value: u32) -> usize {
    usize::try_from(value).expect("a u32 limit fits in usize on every supported target")
}

/// Different words with a letter in them: `//` and `!` don't count, nor do bare numbers.
fn word_count(text: &str) -> usize {
    let words = text.split([' ', '\t', '/', '!']);
    let words = words.filter(|word| word.chars().any(char::is_alphabetic));
    let words: std::collections::BTreeSet<&str> = words.collect();
    words.len()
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
    check_arrays(context);
    check_tests(context);
}

/// R3: big arrays in a function's `var`s. `callgraph` sees the sizes this can't. Test code and
/// container-level `var`s, which are R6's, are left out.
fn check_arrays(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    let maximum = u64::from(context.limits.stack_array_bytes_max);
    for &(name, line, bytes) in &syntax.arrays {
        let is_member = syntax.members.iter().any(|member| {
            let Member::Declaration {
                line: at, name: of, ..
            } = member
            else {
                return false;
            };
            *at == line && *of == name
        });
        let in_test = syntax
            .tokens
            .iter()
            .position(|token| token.line == line)
            .is_some_and(|token| syntax.in_test(token));
        if bytes >= maximum && !is_member && !in_test {
            let message = format!("`{name}` puts {bytes} bytes or more on the stack");
            context.at_line("R3", line, message);
        }
    }
}

/// R10: a named test that can't fail for a wrong result.
fn check_tests(context: &mut Context<'_, '_>) {
    let syntax = context.syntax;
    for range in &syntax.named_tests {
        let checks = (range.first + 2..=range.last).any(|index| {
            let token = syntax.tokens[index];
            token.kind == "try"
                || token.kind == "identifier"
                    && (token.text == "SkipZigTest"
                        || (token.text.starts_with("test") && token.text != "testing")
                        || CHECKING_WORDS
                            .iter()
                            .any(|word| token.text.to_lowercase().contains(word)))
        });
        if !checks {
            let message = "this test expects nothing, so it can't catch a wrong result";
            context.at_token("R10", range.first, message.to_owned());
        }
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
            "else" => check_empty_else(context, index),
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
            "[" => check_many_pointer(context, index),
            "anyopaque" if !in_c_signature(syntax, index) => {
                let message = "untyped pointer; name the type it points to";
                context.at_token("R9", index, message.to_owned());
            }
            ".?" | "unreachable" => check_assumption(context, index),
            "identifier" => {
                check_banned_name(context, index);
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
        return;
    }
    if !syntax.is(index + 1, "(") || syntax.in_test(index) || in_comptime(syntax, index) {
        return;
    }
    if has_huge_bound(syntax, index) {
        let message = "this `while` can't get to its bound; give it one it could reach";
        context.at_token("R2", index, message.to_owned());
        return;
    }
    let line = syntax.tokens[index].line;
    let is_asserted = line
        .checked_sub(2)
        .and_then(|above| context.lines.get(above))
        .is_some_and(|above| above.contains("assert("));
    if !is_counted(syntax, index) && !is_asserted && !context.has_comment(line) {
        let message = "nothing here says what bounds this `while`";
        context.at_token("S26", index, message.to_owned());
    }
}

/// A `while` whose shape shows its end: one that compares, and steps in its continue
/// expression, as in `while (i < n) : (i += 1)`, or goes through an iterator. An `inline` one
/// runs in the compiler.
fn is_counted(syntax: &Syntax<'_>, index: usize) -> bool {
    if index > 0 && syntax.is(index - 1, "inline") {
        return true;
    }
    let close = closing_paren(syntax, index + 1);
    // `while (items.next()) |item|`: an iterator ends with what it goes over.
    if close >= index + 5
        && syntax.text_is(close - 3, "next")
        && syntax.is(close - 2, "(")
        && syntax.is(close + 1, "|")
    {
        return true;
    }
    let compares = (index + 2..close)
        .any(|at| matches!(syntax.tokens[at].kind, "<" | "<=" | ">" | ">=" | "!="));
    if !compares || !syntax.is(close + 1, ":") || !syntax.is(close + 2, "(") {
        return false;
    }
    (close + 3..closing_paren(syntax, close + 2))
        .any(|at| matches!(syntax.tokens[at].kind, "+=" | "-=") && !syntax.text_is(at + 1, "0"))
}

/// Whether the `while` goes on up to a number too large to count to: one written out, or
/// `std.math.maxInt(u64)`.
fn has_huge_bound(syntax: &Syntax<'_>, index: usize) -> bool {
    let close = closing_paren(syntax, index + 1);
    assert!(close > index, "a condition has its parentheses");
    let mut after = (index + 2..close).filter(|&at| matches!(syntax.tokens[at].kind, "<" | "<="));
    after.any(|at| {
        let next = &syntax.tokens[at + 1..close];
        let written = next.first().and_then(|token| {
            let digits = token.text.replace('_', "");
            digits.parse::<u64>().ok()
        });
        let is_max = next.iter().take(6).any(|token| token.text == "maxInt")
            && next.iter().any(|token| HUGE_TYPES.contains(&token.text));
        is_max || written.is_some_and(|number| number >= TURNS_MAX)
    })
}

fn in_comptime(syntax: &Syntax<'_>, index: usize) -> bool {
    syntax
        .comptime_blocks
        .iter()
        .any(|range| range.holds(index))
}

fn in_c_signature(syntax: &Syntax<'_>, index: usize) -> bool {
    syntax.c_signatures.iter().any(|range| range.holds(index))
}

/// R9: `[*]T`, `[*c]T` and `[*:0]T`, whose length the type doesn't hold. C's own signatures
/// are left out.
fn check_many_pointer(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let is_many = syntax.is(index + 1, "*")
        && (syntax.is(index + 2, "]")
            || syntax.is(index + 2, ":")
            || syntax.text_is(index + 2, "c") && syntax.is(index + 3, "]"));
    if is_many && !in_c_signature(syntax, index) {
        let message = "a pointer to many items without their count; use a slice";
        context.at_token("R9", index, message.to_owned());
    }
}

/// S27: `.?` and `unreachable` stop the program when they are wrong. After
/// `catch` or `orelse`, and in an error switch's `else`, `unreachable` is R7's.
fn check_assumption(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let token = syntax.tokens[index];
    let is_handled = index > 0
        && (syntax.is(index - 1, "catch")
            || token.kind == "unreachable" && syntax.is(index - 1, "orelse"))
        || syntax.switches.iter().any(|switch| {
            super::errors::is_error_switch(syntax, switch.token)
                && switch
                    .cases
                    .iter()
                    .any(|case| case.is_else && case.line == token.line)
        });
    if is_handled || syntax.in_test(index) || in_comptime(syntax, index) {
        return;
    }
    // `a != null and a.?`, or an assertion of it on the line above, shows it.
    let shows_null = |line: usize| {
        line.checked_sub(1)
            .and_then(|at| context.lines.get(at))
            .is_some_and(|text| text.contains(" null"))
    };
    let is_shown = token.kind == ".?" && (shows_null(token.line) || shows_null(token.line - 1));
    if !is_shown && !context.has_proof(token.line) {
        let message = format!("nothing says why `{}` can't fail here", token.text);
        context.at_token("S27", index, message);
    }
}

/// R1 `always_tail`, and R10 `SkipZigTest`.
fn check_banned_name(context: &mut Context<'_, '_>, index: usize) {
    match context.syntax.tokens[index].text {
        "always_tail" => context.at_token(
            "R1",
            index,
            "`always_tail` is recursion by another name; use a loop".to_owned(),
        ),
        "SkipZigTest" => context.at_token(
            "R10",
            index,
            "a skipped test checks nothing; say in an exception where it does run".to_owned(),
        ),
        _ => {}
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
    let is_plain = syntax
        .tokens
        .get(index + 1)
        .is_some_and(|value| PLAIN_VALUES.contains(&value.kind));
    if is_plain && !syntax.in_test(index) && !context.has_comment(line) {
        let message = "this `catch` puts a plain value in the error's place; handle it, or say \
                       why the value is right";
        context.at_token("R7", index, message.to_owned());
    }
    if syntax.is(index + 1, "unreachable") {
        let unreachable_line = syntax.tokens[index + 1].line;
        if !context.has_proof(line) && !context.has_proof(unreachable_line) {
            let words = context.limits.proof_words_min;
            let message = format!(
                "`catch unreachable` needs a comment proving it: {words}+ words on why the error \
                 can't happen"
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

/// R7: `if (f()) |_| {} else |_| {}`, with no comment saying why. Where the value is what isn't
/// wanted, as in `if (f()) |_| return error.TooEasy else |_| {}`, the error is no loss.
fn check_empty_else(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let shape = ["|", "identifier", "|", "{", "}"];
    let mut pairs = shape.iter().zip(index + 1..);
    let is_empty = pairs.all(|(kind, at)| syntax.is(at, kind));
    if !is_empty || !syntax.text_is(index + 2, "_") {
        return;
    }
    let bar = (0..index).rev().find(|&at| syntax.is(at, "|"));
    let wants_error = bar.is_some_and(|bar| syntax.is(bar + 1, "return"));
    if !wants_error && !context.has_comment(syntax.tokens[index].line) {
        assert_eq!(syntax.tokens[index].kind, "else");
        let message = "`else |_| {}` silently drops the error";
        context.at_token("R7", index, message.to_owned());
    }
}

fn check_builtin(context: &mut Context<'_, '_>, index: usize) {
    let syntax = context.syntax;
    let name = syntax.tokens[index].text;
    if name == "@setRuntimeSafety" && syntax.is(index + 2, "false") {
        let message = "@setRuntimeSafety(false) turns the safety checks off";
        context.at_token("R10", index, message.to_owned());
    }
    if name == "@typeName" && syntax.in_test(index) {
        return; // Only names what failed.
    }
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
pub fn closing_paren(syntax: &Syntax<'_>, open: usize) -> usize {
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

/// Whether the token before `>= 0` is all of its side and an unsigned parameter of the function
/// it is in.
fn is_unsigned(syntax: &Syntax<'_>, range: Range) -> bool {
    if range.first != range.last {
        return false;
    }
    let holding = syntax.functions.iter();
    let holding = holding.filter(|function| function.body.holds(range.first));
    let Some(function) = holding.max_by_key(|function| function.body.first) else {
        return false;
    };
    let name = syntax.tokens[range.first].text;
    let mut parameters = function.parameters.iter();
    let parameter = parameters.find(|parameter| parameter.name == Some(name));
    parameter
        .and_then(|parameter| parameter.type_text)
        .and_then(|text| text.strip_prefix('u'))
        .is_some_and(|bits| bits == "size" || bits.parse::<u16>().is_ok())
}

/// Whether `a < b or a >= b`: one side is always true.
fn is_either_way(syntax: &Syntax<'_>, range: Range, or: usize) -> bool {
    assert!(range.holds(or), "it joins the two sides");
    let compared = |side: Range| {
        let mut found = (side.first..=side.last).filter(|&at| {
            matches!(
                syntax.tokens[at].kind,
                "<" | "<=" | ">" | ">=" | "==" | "!="
            )
        });
        let at = found
            .next()
            .filter(|&at| at > side.first && at < side.last)?;
        let parts = (side.first, at - 1, at + 1, side.last);
        found
            .next()
            .is_none()
            .then_some((syntax.tokens[at].kind, parts))
    };
    let sides = [(range.first, or - 1), (or + 1, range.last)];
    let [left, right] = sides.map(|(first, last)| compared(Range { first, last }));
    let (Some((one, a)), Some((other, b))) = (left, right) else {
        return false;
    };
    let opposite = match one {
        "<" => ">=",
        ">=" => "<",
        ">" => "<=",
        "<=" => ">",
        "==" => "!=",
        _ => "==",
    };
    let side = |first, last| Range { first, last };
    other == opposite
        && same_tokens(syntax, side(a.0, a.1), side(b.0, b.1))
        && same_tokens(syntax, side(a.2, a.3), side(b.2, b.3))
}

/// Why two sides of a comparison can't differ from what was meant to be checked, or None.
fn comparison_says(syntax: &Syntax<'_>, kind: &str, sides: [Range; 2]) -> Option<&'static str> {
    let [left, right] = sides;
    let text = |index: usize| syntax.tokens[index].text;
    // `1 + 1` is as fixed as `2`.
    let is_part = |index: usize| {
        let token = syntax.tokens[index].kind;
        matches!(token, "integer" | "+" | "-" | "*" | "/" | "(" | ")")
    };
    let is_number = |side: Range| (side.first..=side.last).all(is_part);
    if is_number(left) && is_number(right) {
        return Some("it compares only literals");
    }
    if matches!(kind, "==" | "<=" | ">=") && same_tokens(syntax, left, right) {
        return Some("both sides are the same expression");
    }
    let is_at_least_zero = kind == ">=" && right.first == right.last && text(right.first) == "0";
    if is_at_least_zero && text(left.last) == "len" {
        return Some("a length is never negative");
    }
    assert!(left.last < right.first, "the operator is between them");
    (is_at_least_zero && is_unsigned(syntax, left)).then_some("an unsigned value is never negative")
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
            "or" if depth == 0 && is_either_way(syntax, range, index) => {
                return Some("one side or the other is always true");
            }
            kind @ ("==" | "<=" | ">=" | "<" | ">" | "!=")
                if depth == 0 && index != range.first && index != range.last =>
            {
                let side = |first, last| Range { first, last };
                let sides = [side(range.first, index - 1), side(index + 1, range.last)];
                if let Some(reason) = comparison_says(syntax, kind, sides) {
                    return Some(reason);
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
        let lines = own_lines(syntax, function);
        let lines_of_code = lines.min(lines_with_code(syntax, function));
        // Test helpers check with `expect`; R5 is about the code under test.
        if lines_of_code > trivial && !syntax.in_test(function.body.first) {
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

/// The lines a function counts for. One that returns a type is how Zig writes a generic type:
/// the functions of that type count on their own, so their lines are left out.
fn own_lines(syntax: &Syntax<'_>, function: &Function<'_>) -> usize {
    if function.return_text != Some("type") {
        return function.lines();
    }
    let within = |outer: &Function<'_>, inner: &Function<'_>| {
        outer.body.first < inner.body.first && inner.body.last < outer.body.last
    };
    let inside: Vec<&Function<'_>> = syntax
        .functions
        .iter()
        .filter(|inner| within(function, inner))
        .collect();
    let theirs: usize = inside
        .iter()
        .filter(|inner| !inside.iter().any(|other| within(other, inner)))
        .map(|inner| inner.lines())
        .sum();
    // Functions that share a line would count it twice.
    function.lines().saturating_sub(theirs).max(1)
}

/// The lines of a function that aren't blank or only a comment: those don't make it long enough
/// to need an assertion (R5).
fn lines_with_code(syntax: &Syntax<'_>, function: &Function<'_>) -> usize {
    let tokens = &syntax.tokens;
    let start = tokens.partition_point(|token| token.line < function.line_first);
    let end = tokens.partition_point(|token| token.line <= function.line_last);
    assert!(start <= end, "the tokens are in order");
    let lines = tokens[start..end].chunk_by(|a, b| a.line == b.line);
    let count = lines.count();
    assert!(count <= function.lines());
    count
}

pub fn has_setup_name(context: &Context<'_, '_>, name: &str) -> bool {
    crate::languages::is_setup_name(context.setup_prefixes, name)
}

/// R3 allocator parameters, R7 inferred error sets, and the S7, S9, S11 parameter advice.
fn check_signature(context: &mut Context<'_, '_>, function: &Function<'_>) {
    let syntax = context.syntax;
    let line = function.line_fn;
    if !has_setup_name(context, function.name) {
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
    for (function, recursive) in functions.iter().zip(crate::graph::in_cycles(&calls)) {
        if recursive {
            let message = format!(
                "fn {} is recursive, directly or through other functions in this file",
                function.name
            );
            context.at_function("R1", function, message);
        }
    }
}

#[expect(
    clippy::similar_names,
    reason = "R10 exception: caller and callee are the two ends of a call"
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
        if enclosing.is_some_and(|function| has_setup_name(context, function.name)) {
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
