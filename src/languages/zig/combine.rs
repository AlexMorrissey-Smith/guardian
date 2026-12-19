//! Many mutants in one program, so the project compiles once rather than once per mutant.
//! Adapted from gui's `tools/fault_copies.py`.
//!
//! A function with mutants becomes a copy of itself for each, `name__<n>`, beside the original
//! as `name__0`, and a function of the old name that calls the copy `GUARDIAN_MUTANT` in the
//! environment asks for:
//!
//! ```zig
//! fn add(a: u32) u32 {
//!     if (@inComptime()) return add__0(a);
//!     return switch (guardian_mutant()) {
//!         7 => add__7(a),
//!         else => add__0(a),
//!     };
//! }
//! ```
//!
//! Code that runs while compiling keeps its original, so a mutant there counts only where it
//! also runs later. A function can't be copied when it returns a type (each copy would return
//! another), is `export` or `extern`, takes `...`, or holds another function; its mutants are
//! compiled one by one, as before.

use std::fmt::Write as _;
use std::path::Path;
use tree_sitter::Node;

/// The environment variable that picks the mutant. 0, or unset, runs the original.
pub const VARIABLE: &str = "GUARDIAN_MUTANT";
/// A value of `VARIABLE` that makes every mutated function panic. A test binary that passes
/// with it never runs mutated code, so its cached pass holds for every mutant.
pub const TRAP: &str = "trap";

/// Reads `VARIABLE` once, from the test runner's environment. Outside a test build it is 0.
const CHOOSER: &str = r#"
const guardian_mutant_unknown: u32 = 0xffff_ffff;
var guardian_mutant_chosen: @import("std").atomic.Value(u32) = .init(guardian_mutant_unknown);
fn guardian_mutant() u32 {
    if (!@import("builtin").is_test) return 0;
    const known = guardian_mutant_chosen.load(.monotonic);
    if (known != guardian_mutant_unknown) return known;
    var number: u32 = 0;
    const block = @import("std").testing.environ.block;
    if (@hasField(@TypeOf(block), "slice")) {
        const prefix = "GUARDIAN_MUTANT=";
        for (block.slice) |entry| {
            const text = @import("std").mem.span(entry orelse break);
            if (!@import("std").mem.startsWith(u8, text, prefix)) continue;
            if (@import("std").mem.eql(u8, text[prefix.len..], "trap")) @panic("guardian: mutated code ran");
            for (text[prefix.len..]) |digit| number = number * 10 + (digit - '0');
        }
    }
    guardian_mutant_chosen.store(number, .monotonic);
    return number;
}
"#;

/// A function that can be copied, by byte offsets into its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copyable {
    pub name: String,
    /// The declaration's first byte: `pub`, `inline` or `fn`.
    pub start: usize,
    pub name_end: usize,
    /// The body's `{`.
    pub body_start: usize,
    /// Just past the body's `}`.
    pub end: usize,
    /// The names to pass on, `_` given a name of its own.
    pub arguments: Vec<String>,
    /// The spaces before the declaration, which its copies and chooser keep.
    indent: String,
    /// Parameters named `_`: where the name is, and what the chooser calls it.
    renames: Vec<(usize, String)>,
}

/// One mutant to compile in: its number, the function it is in, and its change.
#[derive(Debug, Clone, Copy)]
pub struct Choice {
    pub number: u32,
    pub function: usize,
    pub start: usize,
    pub end: usize,
    pub replacement: &'static str,
}

/// What a line of an expanded file is, for reading compile errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Plain,
    /// In the copy for this mutant.
    Copy(u32),
    /// In the chooser or the original copy of this function.
    Chooser(usize),
}

#[derive(Debug)]
pub struct Expanded {
    pub text: String,
    /// By line, from 0.
    pub lines: Vec<Line>,
}

impl Expanded {
    fn push(&mut self, text: &str, kind: Line) {
        for (index, piece) in text.split('\n').enumerate() {
            if index > 0 {
                self.text.push('\n');
                self.lines.push(kind);
            }
            if !piece.is_empty() && kind != Line::Plain {
                *self.lines.last_mut().expect("there is always a line") = kind;
            }
            self.text.push_str(piece);
        }
    }
}

/// The functions of a file that can be copied.
pub fn copyable(text: &str) -> Vec<Copyable> {
    let Some(tree) = super::syntax::parse(text) else {
        return Vec::new();
    };
    let mut declarations = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "function_declaration" && node.child_by_field_name("body").is_some() {
            declarations.push(node);
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    let holds_another = |outer: &Node<'_>| {
        declarations.iter().any(|inner| {
            inner.id() != outer.id() && outer.byte_range().contains(&inner.start_byte())
        })
    };
    declarations
        .iter()
        .filter(|node| !holds_another(node))
        .filter_map(|&node| copy_of(node, text))
        .collect()
}

fn copy_of(node: Node<'_>, text: &str) -> Option<Copyable> {
    if node.has_error() {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    let body = node.child_by_field_name("body")?;
    let prefix = &text[node.start_byte()..name.start_byte()];
    if prefix.contains("export") || prefix.contains("extern") {
        return None;
    }
    let signature = &text[node.start_byte()..body.start_byte()];
    let returns = node
        .child_by_field_name("type")
        .map(|kind| text[kind.byte_range()].trim());
    if matches!(returns, Some("type" | "comptime_int" | "comptime_float"))
        || signature.contains("...")
        || signature.contains(".naked")
    {
        return None;
    }
    let mut cursor = node.walk();
    let list = node
        .children(&mut cursor)
        .find(|child| child.kind() == "parameters")?;
    let mut arguments = Vec::new();
    let mut renames = Vec::new();
    let mut walker = list.walk();
    for (index, parameter) in list
        .children(&mut walker)
        .filter(|child| child.kind() == "parameter")
        .enumerate()
    {
        let given = parameter.child_by_field_name("name")?;
        let mut argument = text[given.byte_range()].to_owned();
        if argument == "_" {
            argument = format!("unnamed_{index}");
            renames.push((given.start_byte(), argument.clone()));
        }
        arguments.push(argument);
    }
    let line_start = text[..node.start_byte()].rfind('\n').map_or(0, |at| at + 1);
    let indent = &text[line_start..node.start_byte()];
    if !indent.chars().all(|letter| letter == ' ') {
        return None; // Something else is on its line: it isn't formatted, or is one line.
    }
    Some(Copyable {
        indent: indent.to_owned(),
        name: text[name.byte_range()].to_owned(),
        start: node.start_byte(),
        name_end: name.end_byte(),
        body_start: body.start_byte(),
        end: body.end_byte(),
        arguments,
        renames,
    })
}

/// The copyable function whose body holds the bytes, if any.
pub fn function_of(copyables: &[Copyable], start: usize, end: usize) -> Option<usize> {
    copyables
        .iter()
        .position(|function| function.body_start < start && end < function.end)
}

/// The file with each chosen mutant in a copy of its function, and the chooser at the end.
pub fn expand(text: &str, copyables: &[Copyable], chosen: &[Choice]) -> Expanded {
    let mut expanded = Expanded {
        text: String::with_capacity(text.len() * 2),
        lines: vec![Line::Plain],
    };
    let mut functions: Vec<usize> = chosen.iter().map(|choice| choice.function).collect();
    functions.sort_by_key(|&function| copyables[function].start);
    functions.dedup();
    let mut at = 0;
    for index in functions {
        let function = &copyables[index];
        expanded.push(&text[at..function.start], Line::Plain);
        let numbers: Vec<&Choice> = chosen.iter().filter(|c| c.function == index).collect();
        expanded.push(&chooser(text, function, &numbers), Line::Chooser(index));
        let original = copy(text, function, 0, None);
        expanded.push(&original, Line::Chooser(index));
        for choice in numbers {
            expanded.push(
                &copy(text, function, choice.number, Some(choice)),
                Line::Copy(choice.number),
            );
        }
        at = function.end;
    }
    expanded.push(&text[at..], Line::Plain);
    if !text.ends_with('\n') {
        expanded.push("\n", Line::Plain);
    }
    expanded.push(CHOOSER, Line::Plain);
    expanded
}

/// The function of the old name, which calls the chosen copy.
fn chooser(text: &str, function: &Copyable, chosen: &[&Choice]) -> String {
    let mut signature = String::new();
    let mut at = function.start;
    for (place, name) in &function.renames {
        signature.push_str(&text[at..*place]);
        signature.push_str(name);
        at = place + 1;
    }
    signature.push_str(&text[at..function.body_start]);
    let name = &function.name;
    let values = function.arguments.join(", ");
    let indent = &function.indent;
    let mut out = format!("{signature}{{\n");
    let lines = [
        format!("    if (@inComptime()) return {name}__0({values});"),
        "    return switch (guardian_mutant()) {".to_owned(),
    ];
    for line in lines {
        writeln!(out, "{indent}{line}").expect("writing to a String doesn't fail");
    }
    for choice in chosen {
        let number = choice.number;
        let case = writeln!(
            out,
            "{indent}        {number} => {name}__{number}({values}),"
        );
        case.expect("writing to a String doesn't fail");
    }
    let end = writeln!(
        out,
        "{indent}        else => {name}__0({values}),\n{indent}    }};"
    );
    end.expect("writing to a String doesn't fail");
    out.push_str(indent);
    out.push('}');
    out
}

/// A private copy named `name__<number>`, with the mutant's change if there is one.
fn copy(text: &str, function: &Copyable, number: u32, choice: Option<&Choice>) -> String {
    let prefix = &text[function.start..function.name_end - function.name.len()];
    let prefix = prefix.strip_prefix("pub").map_or(prefix, str::trim_start);
    let body = match choice {
        Some(choice) => format!(
            "{}{}{}",
            &text[function.name_end..choice.start],
            choice.replacement,
            &text[choice.end..function.end]
        ),
        None => text[function.name_end..function.end].to_owned(),
    };
    format!(
        "\n{}{prefix}{}__{number}{body}",
        function.indent, function.name
    )
}

/// The places a Zig compile error names: `path:line:column: error: ...`.
pub fn error_places(output: &str) -> Vec<(String, usize)> {
    output
        .lines()
        .filter_map(|line| {
            let (place, _) = line.split_once(": error: ")?;
            let mut parts = place.rsplitn(3, ':');
            let _column: usize = parts.next()?.trim().parse().ok()?;
            let number: usize = parts.next()?.trim().parse().ok()?;
            let path = parts.next()?.trim();
            Path::new(path)
                .extension()
                .is_some_and(|end| end == "zig")
                .then(|| (path.to_owned(), number))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "\
const S = struct {
    pub fn add(_: *S, a: u32) u32 {
        return a + 1;
    }
};
fn List(comptime T: type) type {
    return struct {
        fn first(x: T) T {
            return x;
        }
    };
}
fn outer() void {
    const Inner = struct {
        fn f() void {}
    };
    _ = Inner;
}
export fn c() void {}
";

    /// Functions that return a type, are exported or hold another can't be copied; a
    /// function inside a type-returning one can.
    #[test]
    fn copyable_leaves_out_what_one_copy_cannot_be() {
        let found = copyable(SOURCE);
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, ["add", "f", "first"], "{names:?}");
        let add = found
            .iter()
            .find(|f| f.name == "add")
            .expect("add is copyable");
        assert_eq!(add.arguments, ["unnamed_0", "a"]);
    }

    /// The chooser keeps the old name and signature, the copies are private, and each line
    /// knows what it belongs to.
    #[test]
    fn expand_writes_a_copy_per_mutant() {
        let found = copyable(SOURCE);
        let add = found
            .iter()
            .position(|f| f.name == "add")
            .expect("add is copyable");
        let plus = SOURCE.find("+ 1").expect("the source has a +");
        let one = plus + 2;
        let chosen = [
            Choice {
                number: 3,
                function: add,
                start: plus,
                end: plus + 1,
                replacement: "-",
            },
            Choice {
                number: 4,
                function: add,
                start: one,
                end: one + 1,
                replacement: "0",
            },
        ];
        let expanded = expand(SOURCE, &found, &chosen);
        let text = &expanded.text;
        assert!(
            text.contains("pub fn add(unnamed_0: *S, a: u32) u32 {"),
            "{text}"
        );
        assert!(text.contains("3 => add__3(unnamed_0, a),"), "{text}");
        assert!(
            text.contains("fn add__0(_: *S, a: u32) u32 {\n        return a + 1;"),
            "{text}"
        );
        assert!(
            text.contains("fn add__3(_: *S, a: u32) u32 {\n        return a - 1;"),
            "{text}"
        );
        assert!(text.contains("return a + 0;"), "{text}");
        assert!(!text.contains("pub fn add__"), "{text}");
        assert!(text.contains("fn guardian_mutant() u32"));
        assert_eq!(expanded.lines.len(), text.split('\n').count());
        let line_of = |needle: &str| {
            let at = text.find(needle).expect("the text holds it");
            expanded.lines[text[..at].matches('\n').count()]
        };
        assert_eq!(line_of("return a - 1;"), Line::Copy(3));
        assert_eq!(line_of("return a + 0;"), Line::Copy(4));
        assert_eq!(line_of("if (@inComptime())"), Line::Chooser(add));
        assert_eq!(line_of("const S = struct"), Line::Plain);
    }

    /// What `expand` writes is as `zig fmt` would write it, so a project whose tests check
    /// formatting doesn't catch every mutant for that alone.
    #[test]
    fn expanded_files_are_formatted() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let found = copyable(SOURCE);
        let add = found
            .iter()
            .position(|f| f.name == "add")
            .expect("add is copyable");
        let plus = SOURCE.find("+ 1").expect("the source has a +");
        let chosen = [Choice {
            number: 3,
            function: add,
            start: plus,
            end: plus + 1,
            replacement: "-",
        }];
        let expanded = expand(SOURCE, &found, &chosen);
        let Ok(mut zig) = Command::new("zig")
            .args(["fmt", "--check", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        else {
            eprintln!("zig isn't installed; skipping");
            return;
        };
        let mut input = zig.stdin.take().expect("stdin is piped");
        input
            .write_all(expanded.text.as_bytes())
            .expect("zig reads its input");
        drop(input);
        let checked = zig.wait_with_output().expect("zig fmt runs");
        assert!(
            checked.status.success(),
            "not formatted:\n{}",
            expanded.text
        );
    }

    #[test]
    fn error_places_reads_zig_errors() {
        let output = "src/a.zig:12:5: error: local variable is never mutated\n\
                      /x/b.zig:3:1: note: here\nerror: the following command failed\n";
        assert_eq!(error_places(output), [("src/a.zig".to_owned(), 12)]);
    }
}
