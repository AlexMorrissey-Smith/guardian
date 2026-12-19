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
//!     return switch (guardian_mutant(0, 7)) {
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
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::fmt::Write as _;
use std::path::Path;
use tree_sitter::Node;

/// The environment variable that picks the mutant. 0, or unset, runs the original.
pub const VARIABLE: &str = "GUARDIAN_MUTANT";
/// A value of `VARIABLE` that ends the test as soon as a mutated function is called. A test
/// binary that passes with it never runs mutated code, so its cached pass holds for every mutant.
pub const TRAP: &str = "trap";
/// A value of `VARIABLE` that runs the original, and prints `REACHED` and the number of the
/// function's first mutant when a function with mutants is first called.
pub const REACH: &str = "reach";
const REACHED: &str = "guardian-reach:";

/// Reads `VARIABLE` once, from the test runner's environment. Outside a test build it is 0.
/// Every name starts with `guardian_`: a local can't share one with the file's declarations.
/// `COUNT` stands for the number of functions with mutants in the file.
const CHOOSER: &str = r#"
const guardian_mutant_unknown: u32 = 0xffff_ffff;
const guardian_mutant_reach: u32 = 0xffff_fffe;
var guardian_mutant_chosen: @import("std").atomic.Value(u32) = .init(guardian_mutant_unknown);
var guardian_mutant_seen: [COUNT]@import("std").atomic.Value(bool) = @splat(.init(false));
fn guardian_mutant(guardian_place: u32, guardian_first: u32) u32 {
    if (!@import("builtin").is_test) return 0;
    const guardian_known = guardian_mutant_chosen.load(.monotonic);
    if (guardian_known < guardian_mutant_reach) return guardian_known;
    return guardian_mutant_ask(guardian_place, guardian_first, guardian_known);
}
fn guardian_mutant_ask(guardian_place: u32, guardian_first: u32, guardian_known: u32) u32 {
    var guardian_number: u32 = guardian_known;
    if (guardian_known == guardian_mutant_unknown) {
        guardian_number = 0;
        const guardian_block = @import("std").testing.environ.block;
        if (@hasField(@TypeOf(guardian_block), "slice")) {
            const guardian_prefix = "GUARDIAN_MUTANT=";
            for (guardian_block.slice) |guardian_entry| {
                const guardian_text = @import("std").mem.span(guardian_entry orelse break);
                if (!@import("std").mem.startsWith(u8, guardian_text, guardian_prefix)) continue;
                const guardian_value = guardian_text[guardian_prefix.len..];
                if (@import("std").mem.eql(u8, guardian_value, "trap"))
                    @import("std").process.exit(99);
                if (@import("std").mem.eql(u8, guardian_value, "reach")) {
                    guardian_number = guardian_mutant_reach;
                } else for (guardian_value) |guardian_digit| {
                    guardian_number = guardian_number * 10 + (guardian_digit - '0');
                }
            }
        }
        guardian_mutant_chosen.store(guardian_number, .monotonic);
    }
    if (guardian_number != guardian_mutant_reach) return guardian_number;
    if (!guardian_mutant_seen[guardian_place].swap(true, .monotonic)) {
        @import("std").debug.print("guardian-reach:{d};", .{guardian_first});
    }
    return 0;
}
"#;

/// The numbers that a run with [`REACH`] printed: the first mutant of each function it called.
pub fn reached(output: &str) -> std::collections::BTreeSet<u32> {
    output
        .split(REACHED)
        .skip(1)
        .filter_map(|rest| rest.split_once(';')?.0.parse().ok())
        .collect()
}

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
#[derive(Debug, Clone)]
pub struct Choice {
    pub number: u32,
    pub function: usize,
    pub start: usize,
    pub end: usize,
    pub replacement: String,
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
            argument = format!("guardian_unnamed_{index}");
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
    let count = functions.len();
    for (place, index) in functions.into_iter().enumerate() {
        let function = &copyables[index];
        expanded.push(&text[at..function.start], Line::Plain);
        let numbers: Vec<&Choice> = chosen.iter().filter(|c| c.function == index).collect();
        expanded.push(
            &chooser(text, function, &numbers, place),
            Line::Chooser(index),
        );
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
    expanded.push(&CHOOSER.replace("COUNT", &count.to_string()), Line::Plain);
    expanded
}

/// What [`REACH`] prints for the function that holds these mutants.
fn first_number(chosen: &[&Choice]) -> u32 {
    let numbers = chosen.iter().map(|choice| choice.number);
    numbers.min().expect("the function has a mutant")
}

/// What the copy for a mutant is called: `add__3`, and `@"type__3"` for `@"type"`.
fn copy_name(name: &str, number: u32) -> String {
    match name.strip_suffix('"') {
        Some(open) => format!("{open}__{number}\""),
        None => format!("{name}__{number}"),
    }
}

/// The function of the old name, which calls the chosen copy.
fn chooser(text: &str, function: &Copyable, chosen: &[&Choice], ordinal: usize) -> String {
    let first = first_number(chosen);
    let mut signature = String::new();
    let mut at = function.start;
    for (place, name) in &function.renames {
        signature.push_str(&text[at..*place]);
        signature.push_str(name);
        at = place + 1;
    }
    signature.push_str(&text[at..function.body_start]);
    let original = copy_name(&function.name, 0);
    let values = function.arguments.join(", ");
    let indent = &function.indent;
    let mut out = format!("{signature}{{\n");
    let lines = [
        format!("    if (@inComptime()) return {original}({values});"),
        format!("    return switch (guardian_mutant({ordinal}, {first})) {{"),
    ];
    for line in lines {
        writeln!(out, "{indent}{line}").expect("writing to a String doesn't fail");
    }
    for choice in chosen {
        let number = choice.number;
        let copied = copy_name(&function.name, number);
        let case = writeln!(out, "{indent}        {number} => {copied}({values}),");
        case.expect("writing to a String doesn't fail");
    }
    let end = writeln!(
        out,
        "{indent}        else => {original}({values}),\n{indent}    }};"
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
        "\n{}{prefix}{}{body}",
        function.indent,
        copy_name(&function.name, number)
    )
}

/// Where each compile error in Zig's output could come from, nearest first. For an error in the
/// project's files that is its own place: what its notes name may be innocent. For one that
/// `in_library` says is inside Zig's library, it is the project's lines that led there, from
/// its notes of calls, and from the references that Zig gives when nothing ran at compile time.
pub fn error_places(output: &str, in_library: impl Fn(&str) -> bool) -> Vec<Vec<(String, usize)>> {
    const NOTES: [&str; 2] = ["called ", "generic function instantiated here"];
    let mut errors: Vec<Vec<(String, usize)>> = Vec::new();
    // Whether the lines being read belong to an error inside the library, and to its references.
    let mut is_traced = false;
    let mut is_reference = false;
    for line in output.lines() {
        if line.starts_with("error: ") {
            is_traced = false;
        } else if let Some(found) = line
            .split_once(": error: ")
            .and_then(|(place, _)| zig_place(place))
        {
            is_reference = false;
            is_traced = in_library(&found.0);
            errors.push(if is_traced { Vec::new() } else { vec![found] });
        } else if line.starts_with("referenced by:") {
            is_reference = true;
        } else if is_traced {
            let place = match line.split_once(": note: ") {
                Some((place, note)) => NOTES
                    .iter()
                    .any(|start| note.starts_with(start))
                    .then_some(place),
                None if is_reference => line.split_once(": ").map(|(_, place)| place),
                None => None,
            };
            if let Some(found) = place
                .and_then(zig_place)
                .filter(|found| !in_library(&found.0))
            {
                let error = errors.last_mut().expect("an error started this trace");
                error.push(found);
            }
        }
    }
    errors
}

/// `path.zig:line:column`, as the path and the line.
fn zig_place(text: &str) -> Option<(String, usize)> {
    let mut parts = text.rsplitn(3, ':');
    let _column: usize = parts.next()?.trim().parse().ok()?;
    let number: usize = parts.next()?.trim().parse().ok()?;
    let path = parts.next()?.trim();
    Path::new(path)
        .extension()
        .is_some_and(|end| end == "zig")
        .then(|| (path.to_owned(), number))
}

/// `lib_dir` in what `zig env` prints: the folder that holds `std`.
pub fn library_of(environment: &str) -> Option<&str> {
    let (_, rest) = environment.split_once(".lib_dir = \"")?;
    rest.split_once('"').map(|(folder, _)| folder)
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

    /// A quoted name keeps its quotes around the number.
    #[test]
    fn quoted_names_are_copied() {
        assert_eq!(copy_name("add", 3), "add__3");
        assert_eq!(copy_name("@\"type\"", 3), "@\"type__3\"");
    }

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
        assert_eq!(add.arguments, ["guardian_unnamed_0", "a"]);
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
                replacement: "-".to_owned(),
            },
            Choice {
                number: 4,
                function: add,
                start: one,
                end: one + 1,
                replacement: "0".to_owned(),
            },
        ];
        let expanded = expand(SOURCE, &found, &chosen);
        let text = &expanded.text;
        assert!(
            text.contains("pub fn add(guardian_unnamed_0: *S, a: u32) u32 {"),
            "{text}"
        );
        assert!(
            text.contains("3 => add__3(guardian_unnamed_0, a),"),
            "{text}"
        );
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
        assert!(text.contains("fn guardian_mutant("));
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
            replacement: "-".to_owned(),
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

    /// The names the generated code gives its locals, declared by the file itself, don't
    /// clash: the result compiles and its test runs.
    #[test]
    fn generated_names_clash_with_nothing() {
        const NAMES: [&str; 9] = [
            "known",
            "number",
            "block",
            "prefix",
            "entry",
            "text",
            "digit",
            "slice",
            "unnamed_0",
        ];
        let mut source = String::new();
        for name in NAMES {
            writeln!(source, "const {name} = 1;").expect("writing to a String doesn't fail");
        }
        source.push_str(
            "fn add(_: u32, a: u32) u32 {\n    return a + 1;\n}\n\
             test \"add\" {\n    if (add(0, 1) != 2) return error.Wrong;\n}\n",
        );
        let found = copyable(&source);
        assert_eq!(found.len(), 1);
        let plus = source.find("+ 1").expect("the source has a +");
        let chosen = [Choice {
            number: 1,
            function: 0,
            start: plus,
            end: plus + 1,
            replacement: "-".to_owned(),
        }];
        let expanded = expand(&source, &found, &chosen);

        // Without Zig, the text still shows that each local has the prefix.
        let locals = CHOOSER.split(['|', ';', '\n', '(']).filter_map(|piece| {
            let piece = piece.trim();
            ["const ", "var "]
                .iter()
                .find_map(|keyword| piece.strip_prefix(keyword))
        });
        for local in locals {
            assert!(local.starts_with("guardian_"), "{local}");
        }
        for capture in CHOOSER.split('|').skip(1).step_by(2) {
            assert!(capture.starts_with("guardian_"), "{capture}");
        }

        let dir = crate::testing::TempDir::new("combine-names");
        dir.write("a.zig", &expanded.text);
        let Ok(tested) = std::process::Command::new("zig")
            .args(["test", "a.zig"])
            .current_dir(dir.path())
            .env("ZIG_LOCAL_CACHE_DIR", dir.path().join("cache"))
            .output()
        else {
            eprintln!("zig isn't installed; skipping");
            return;
        };
        assert!(
            tested.status.success(),
            "{}",
            String::from_utf8_lossy(&tested.stderr)
        );
    }

    fn places(output: &str) -> Vec<Vec<(String, usize)>> {
        error_places(output, |path| path.starts_with("/zig/lib/"))
    }

    fn at(path: &str, line: usize) -> (String, usize) {
        (path.to_owned(), line)
    }

    #[test]
    fn error_places_reads_zig_errors() {
        let output = "src/a.zig:12:5: error: local variable is never mutated\n\
                      /x/b.zig:3:1: note: here\nerror: the following command failed\n";
        assert_eq!(places(output), [[at("src/a.zig", 12)]]);
    }

    /// An error in Zig's library comes from the project's lines that called it.
    #[test]
    fn library_errors_are_traced_to_the_project() {
        let output = "/zig/lib/std/debug.zig:442:14: error: reached unreachable code\n\
                      /zig/lib/std/math/float.zig:176:20: note: called at comptime here\n\
                      \x20   else => unreachable,\n\
                      src/tests.zig:209:32: note: called at comptime here\n";
        assert_eq!(places(output), [[at("src/tests.zig", 209)]]);
        let generic = "/zig/lib/std/Io/Writer.zig:1935:5: error: invalid format string\n\
                       /zig/lib/std/fmt.zig:639:83: note: called at comptime here\n\
                       a.zig:8:43: note: generic function instantiated here\n";
        assert_eq!(places(generic), [[at("a.zig", 8)]]);
    }

    /// Nothing ran at compile time, so Zig gives references and no calls.
    #[test]
    fn library_errors_without_calls_use_the_references() {
        let output = "/zig/lib/std/mem.zig:365:21: error: only nullable pointers can be zero\n\
                      referenced by:\n\
                      \x20   put: /zig/lib/std/hash_map.zig:324:45\n\
                      \x20   g__3: a.zig:6:109\n\
                      \x20   test.b: a.zig:7:13\n\
                      \x20   2 reference(s) hidden; use '-freference-trace=5' to see all \
                      references\n\
                      error: 1 compilation errors\n";
        assert_eq!(places(output), [[at("a.zig", 6), at("a.zig", 7)]]);
    }

    /// What the notes of an error in the project name isn't to blame.
    #[test]
    fn notes_after_project_errors_are_left_out() {
        let called = "src/b.zig:9:1: note: called at comptime here\n\
                      referenced by:\n    test.b: src/b.zig:7:13\n";
        let project = format!("src/a.zig:3:5: error: expected type 'u32'\n{called}");
        assert_eq!(places(&project), [[at("src/a.zig", 3)]]);
        let both = format!(
            "/zig/lib/std/mem.zig:1:1: error: bad\n\
             src/c.zig:4:4: note: called inline here\n{project}"
        );
        assert_eq!(places(&both), [[at("src/c.zig", 4)], [at("src/a.zig", 3)]]);
    }

    #[test]
    fn library_is_read_from_the_environment() {
        let text = ".{\n    .zig_exe = \"/z/zig\",\n    .lib_dir = \"/z/lib\",\n}\n";
        assert_eq!(library_of(text), Some("/z/lib"));
        assert_eq!(library_of("error: none"), None);
    }
}
