//! Whether a test binary uses a piece of code at all. Zig only compiles what is used, so a
//! declaration can be made to fail to compile, and a binary that still compiles never uses it:
//! no change to that declaration can make a difference there.
//!
//! A function's body gets `if (true) @compileError("guardian-probe:7");` in front, a container's
//! field or constant gets the `@compileError` as its value. For a function whose calls at run
//! time are known already, the condition is `@inComptime()`, which leaves what calls it while
//! compiling. An error names its probe, so the probes that are used are found round by round.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::syntax;
use std::collections::BTreeSet;
use tree_sitter::Node;

const MARK: &str = "guardian-probe:";

/// Where a probe goes: an insertion, or the value it stands in for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    start: usize,
    end: usize,
    /// Only code that runs while compiling sets it off.
    only_comptime: bool,
}

/// The points for each change, given by its bytes and whether only code that runs while
/// compiling is in question. None for a change that isn't in a declaration that can be probed.
pub fn points(text: &str, changes: &[(usize, usize, bool)]) -> Vec<Option<Point>> {
    let Some(tree) = syntax::parse(text) else {
        return vec![None; changes.len()];
    };
    changes
        .iter()
        .map(|&(start, end, only_comptime)| {
            // A statement's change takes its whole line, whose start is outside its block's
            // own nodes, so the last letter of what changes says where it is.
            let inside = end.checked_sub(1).filter(|&last| last >= start)?;
            let last = text[..=inside].trim_end().len().checked_sub(1)?;
            let node = tree.root_node().descendant_for_byte_range(last, last + 1)?;
            point(node, only_comptime)
        })
        .collect()
}

/// The innermost function around the node; with none, the innermost field or constant.
fn point(node: Node<'_>, only_comptime: bool) -> Option<Point> {
    // What the innermost field or constant has, if anything, where the change is. Inside a
    // function it doesn't matter: an assignment to `x.*` reads as a declaration too.
    let mut value: Option<Option<Node<'_>>> = None;
    let mut next = Some(node);
    while let Some(outer) = next {
        next = outer.parent();
        match outer.kind() {
            "function_declaration" => {
                let body = outer.child_by_field_name("body")?;
                if !body.byte_range().contains(&node.start_byte()) {
                    return None; // In its parameters: those are part of every call.
                }
                let start = body.start_byte() + 1;
                return Some(Point {
                    start,
                    end: start,
                    only_comptime,
                });
            }
            "test_declaration" | "comptime_declaration" => return None,
            "container_field" | "variable_declaration" if value.is_none() => {
                let holds = |found: &Node<'_>| found.byte_range().contains(&node.start_byte());
                value = Some(value_of(outer).filter(holds));
            }
            _ => {}
        }
    }
    // Without a function around it, a value is only ever worked out while compiling.
    value
        .flatten()
        .filter(|_| !only_comptime)
        .map(|value| Point {
            start: value.start_byte(),
            end: value.end_byte(),
            only_comptime: false,
        })
}

/// What stands after the declaration's `=`.
fn value_of(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    children.find(|child| child.kind() == "=")?;
    children.next()
}

/// The text with a probe at each point, each with its number.
pub fn write(text: &str, probes: &[(Point, usize)]) -> String {
    let mut probes = probes.to_vec();
    // An outer value comes before what is inside it, which goes with it.
    probes.sort_by_key(|(point, _)| (point.start, std::cmp::Reverse(point.end)));
    let mut written = String::with_capacity(text.len() * 2);
    let mut at = 0;
    for (point, number) in probes {
        if point.start < at {
            continue;
        }
        written.push_str(&text[at..point.start]);
        let error = format!("@compileError(\"{MARK}{number};\")");
        if point.start < point.end {
            written.push_str(&error);
        } else {
            let when = if point.only_comptime {
                "@inComptime()"
            } else {
                "true"
            };
            written.extend([" if (", when, ") ", &error, ";"]);
        }
        at = point.end;
    }
    written.push_str(&text[at..]);
    written
}

/// The numbers of the probes that the compiler's errors name.
pub fn set_off(output: &str) -> BTreeSet<usize> {
    output
        .split("error: ")
        .filter_map(|error| error.strip_prefix(MARK)?.split_once(';')?.0.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "\
const used = 1;
const unused = 2;
const S = struct {
    field: u32 = 3,
    other: u32 = 4,
    fn get(s: S) u32 {
        return s.field + 5;
    }
};
fn List(comptime T: type) type {
    return struct { item: T = 6 };
}
fn both() u32 {
    return 7;
}
fn later() u32 {
    return 8;
}
const early: [both()]u8 = undefined;
test \"a\" {
    const s: S = .{ .other = used };
    if (s.get() + both() + later() + early.len == 0) return error.Wrong;
}
";

    fn change(needle: &str, only_comptime: bool) -> (usize, usize, bool) {
        let at = SOURCE.find(needle).expect("the source has it");
        (at + needle.len() - 1, at + needle.len(), only_comptime)
    }

    /// Runs the rounds against the real compiler: what stays is never used.
    #[test]
    fn only_unused_code_compiles_with_a_probe() {
        let changes = [
            change("used = 1", false),
            change("unused = 2", false),
            change("field: u32 = 3", false),
            change("other: u32 = 4", false),
            change("s.field + 5", false),
            change("T = 6", false),
            change("return 7", true),
            change("return 8", true),
        ];
        let points = points(SOURCE, &changes);
        assert!(points.iter().all(Option::is_some), "{points:?}");
        let mut probes: Vec<(Point, usize)> = points
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(number, point)| (point, number))
            .collect();
        let dir = crate::testing::TempDir::new("probe");
        for _ in 0..changes.len() {
            dir.write("a.zig", &write(SOURCE, &probes));
            let Ok(built) = std::process::Command::new("zig")
                .args(["test", "a.zig", "--test-no-exec", "-fno-emit-bin"])
                .current_dir(dir.path())
                .env("ZIG_LOCAL_CACHE_DIR", dir.path().join("cache"))
                .output()
            else {
                eprintln!("zig isn't installed; skipping");
                return;
            };
            if built.status.success() {
                break;
            }
            let output = String::from_utf8_lossy(&built.stderr).into_owned();
            let used = set_off(&output);
            assert!(!used.is_empty(), "{output}");
            probes.retain(|(_, number)| !used.contains(number));
        }
        let left: Vec<usize> = probes.iter().map(|&(_, number)| number).collect();
        // `unused`, the type nobody makes, and the function that only runs later. Whether the
        // default that `s` overrides counts as used is the compiler's to say.
        let left: Vec<usize> = left.into_iter().filter(|&number| number != 3).collect();
        assert_eq!(left, [1, 5, 7]);
    }

    /// An assignment through a pointer is in its function, like any other statement.
    #[test]
    fn an_assignment_is_in_its_function() {
        let text = "fn f(a: *u32) void {\n    a.* = undefined;\n}\n";
        let end = text.find(";\n").expect("the text has it") + 1;
        let start = text.find("a.*").expect("the text has it");
        let body = text.find('{').expect("the text has it") + 1;
        for only_comptime in [false, true] {
            let point = Point {
                start: body,
                end: body,
                only_comptime,
            };
            let found = points(text, &[(start, end, only_comptime)]);
            assert_eq!(found, [Some(point)]);
        }
    }

    /// A test, a parameter and a comptime block have no declaration to probe.
    #[test]
    fn some_code_has_no_point() {
        let text = "test { _ = 1; }\nfn f(a: [1]u8) void { _ = a; }\ncomptime { _ = 1; }\n";
        let at = |needle: &str| {
            let at = text.find(needle).expect("the text has it") + needle.len() - 1;
            (at, at + 1, false)
        };
        let changes = [at("test { _ = 1"), at("a: [1"), at("comptime { _ = 1")];
        assert_eq!(points(text, &changes), [None, None, None]);
    }
}
