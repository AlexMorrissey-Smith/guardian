//! How much stack each entry point can need: for each function its own frame plus the most any
//! callee needs, as cargo-call-stack computes it. A call through a pointer could reach every
//! function of its type whose address is taken. That is coarse, but leaves none out.
//!
//! Frames are those of a debug build, which are larger than a release build's. C code that the
//! program calls isn't counted.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::{Graph, names};
use crate::graph;
use crate::report::append;

/// Functions shown of the deepest chain.
const CHAIN_NAMES_SHOWN_MAX: usize = 8;
const ENTRIES_SHOWN_MAX: usize = 8;

/// A number of bytes, or None where recursion leaves no bound.
type Bytes = Option<u64>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// What starts it, such as "main" or "thread".
    kind: &'static str,
    name: String,
    bytes: Bytes,
}

#[derive(Debug, Default)]
struct Chain {
    start: String,
    bytes: Bytes,
    /// One function to a line.
    steps: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Bounds {
    /// Functions of the project outside its tests.
    pub functions: usize,
    deepest: Option<Chain>,
    entries: Vec<Entry>,
    panic: u64,
}

/// None is unbounded, so it's the deepest.
fn depth_order(bytes: Bytes) -> u64 {
    bytes.unwrap_or(u64::MAX)
}

impl Bounds {
    /// Joins what another program found: the same entry point can be in several.
    pub fn add(&mut self, other: Bounds) {
        self.functions += other.functions;
        self.panic = self.panic.max(other.panic);
        let is_deeper = other.deepest.as_ref().is_some_and(|chain| {
            self.deepest
                .as_ref()
                .is_none_or(|best| depth_order(chain.bytes) > depth_order(best.bytes))
        });
        if is_deeper {
            self.deepest = other.deepest;
        }
        for entry in other.entries {
            let same = self
                .entries
                .iter_mut()
                .find(|known| known.kind == entry.kind && known.name == entry.name);
            match same {
                Some(known) if depth_order(known.bytes) < depth_order(entry.bytes) => {
                    *known = entry;
                }
                Some(_) => {}
                None => self.entries.push(entry),
            }
        }
    }

    pub fn text(mut self, programs: usize) -> String {
        let mut text = String::new();
        let Some(chain) = &self.deepest else {
            append(
                &mut text,
                format_args!(
                    "callgraph covers no project code outside the tests, in {programs} program(s): \
                     nothing was checked\n"
                ),
            );
            return text;
        };
        append(
            &mut text,
            format_args!(
                "callgraph covers {} function(s) outside the tests, in {programs} program(s)\n",
                self.functions
            ),
        );
        match chain.bytes {
            None => append(
                &mut text,
                format_args!(
                    "stack depth is unbounded: {} reaches recursion\n",
                    chain.start
                ),
            ),
            Some(bytes) => append(
                &mut text,
                format_args!(
                    "deepest chain outside the tests, about {bytes} bytes in debug frames:\n"
                ),
            ),
        }
        for step in &chain.steps {
            append(&mut text, format_args!("  {step}\n"));
        }
        self.entries.sort_by_key(|entry| {
            (
                std::cmp::Reverse(depth_order(entry.bytes)),
                entry.name.clone(),
            )
        });
        for entry in self.entries.iter().take(ENTRIES_SHOWN_MAX) {
            let bytes = entry.bytes.map_or_else(
                || "unbounded, through recursion".to_owned(),
                |bytes| format!("about {bytes} bytes"),
            );
            append(
                &mut text,
                format_args!("stack for {} {}: {bytes}\n", entry.kind, entry.name),
            );
        }
        if self.entries.len() > ENTRIES_SHOWN_MAX {
            let more = self.entries.len() - ENTRIES_SHOWN_MAX;
            append(
                &mut text,
                format_args!("and {more} more entry point(s) that need no more than these\n"),
            );
        }
        if self.panic > 0 {
            append(
                &mut text,
                format_args!(
                    "a panic needs about {} bytes more, to print its trace\n",
                    self.panic
                ),
            );
        }
        text
    }
}

/// The bounds of one program. `locations` has the place of each function in the project's source.
pub fn bounds(graph: &Graph<'_>, locations: &[Option<(String, usize)>]) -> Bounds {
    let functions = &graph.module.functions;
    let is_ours = |index: usize| {
        locations[index].is_some() && !names::is_test(graph.language, functions[index].name)
    };
    let depths = Depths::new(graph, locations);
    let mut bounds = Bounds {
        functions: (0..functions.len()).filter(|&index| is_ours(index)).count(),
        ..Bounds::default()
    };
    let mut deepest: Option<usize> = None;
    for index in 0..functions.len() {
        if names::is_panic(graph.language, functions[index].name) {
            bounds.panic = bounds.panic.max(depths.depth[index].unwrap_or(0));
        }
        let is_deeper = deepest
            .is_none_or(|best| depth_order(depths.depth[index]) > depth_order(depths.depth[best]));
        if is_ours(index) && is_deeper {
            deepest = Some(index);
        }
        let entry = entry(graph, index, &is_ours);
        bounds.entries.extend(entry.map(|(kind, named)| Entry {
            kind,
            name: names::shown(graph.language, functions[named].name),
            bytes: depths.depth[index],
        }));
    }
    bounds.deepest = deepest.map(|start| Chain {
        start: names::shown(graph.language, functions[start].name),
        bytes: depths.depth[start],
        steps: depths.steps(graph, start),
    });
    bounds
}

/// What starts this function from outside the program's own calls, if anything does, and the
/// function to name it by: a thread starts in the standard library.
fn entry(
    graph: &Graph<'_>,
    index: usize,
    is_ours: &impl Fn(usize) -> bool,
) -> Option<(&'static str, usize)> {
    let function = &graph.module.functions[index];
    let is_thread = graph.module.threads.contains(function.name)
        || names::is_thread_start(graph.language, function.name);
    if is_thread {
        return first_of_ours(graph, index, is_ours).map(|ours| ("thread", ours));
    }
    if !is_ours(index) {
        return None;
    }
    if function.is_exported {
        return Some(("exported", index));
    }
    let is_main = names::is_main(graph.language, function.name);
    // In a test build `main` is a function like any other.
    let is_started = || {
        graph.calls.iter().enumerate().any(|(caller, callees)| {
            names::is_start(graph.language, graph.module.functions[caller].name)
                && callees.contains(&index)
        })
    };
    (is_main && is_started()).then_some(("main", index))
}

/// The nearest function of the project that `start` calls, when no test is nearer.
fn first_of_ours(
    graph: &Graph<'_>,
    start: usize,
    is_ours: &impl Fn(usize) -> bool,
) -> Option<usize> {
    let mut seen = vec![false; graph.calls.len()];
    let mut queue = vec![start];
    seen[start] = true;
    let mut at = 0;
    while let Some(&next) = queue.get(at) {
        at += 1;
        if is_ours(next) {
            return Some(next);
        }
        if names::is_test(graph.language, graph.module.functions[next].name) {
            return None;
        }
        for &callee in &graph.calls[next] {
            if !seen[callee] {
                seen[callee] = true;
                queue.push(callee);
            }
        }
    }
    None
}

struct Depths {
    depth: Vec<Bytes>,
    /// The callee that needs the most, after a whole cycle for a function on one.
    next: Vec<Option<usize>>,
    /// How many functions its cycle has, and what they take together.
    cycle: Vec<Option<(usize, u64)>>,
}

impl Depths {
    fn new(graph: &Graph<'_>, locations: &[Option<(String, usize)>]) -> Depths {
        let functions = &graph.module.functions;
        let count = functions.len();
        let edges: Vec<Vec<usize>> = (0..count)
            .map(|index| {
                let mut callees: Vec<usize> = graph.calls[index]
                    .iter()
                    .chain(&graph.indirect[index])
                    .copied()
                    .filter(|&callee| {
                        names::is_panic(graph.language, functions[index].name)
                            || !names::is_panic(graph.language, functions[callee].name)
                    })
                    .collect();
                callees.sort_unstable();
                callees.dedup();
                callees
            })
            .collect();
        let recursive = recursive(graph, locations);
        let mut depths = Depths {
            depth: vec![Some(0); count],
            next: vec![None; count],
            cycle: vec![None; count],
        };
        for component in graph::components(&edges) {
            let mut below: Bytes = Some(0);
            let mut next = None;
            for &member in &component {
                for &callee in &edges[member] {
                    let is_inside = component.contains(&callee);
                    if !is_inside && depth_order(depths.depth[callee]) > depth_order(below) {
                        below = depths.depth[callee];
                        next = Some(callee);
                    }
                }
            }
            let is_cycle = graph::is_cycle(&edges, &component);
            // Recursion in the standard library, and a cycle that only a guess at a pointer
            // closes, aren't the project's to fix: each function counts once.
            let frames = component
                .iter()
                .map(|&member| functions[member].frame_bytes);
            let own = if is_cycle && uses_no_stack(graph, &edges, &component) {
                frames.max().unwrap_or(0)
            } else {
                frames.fold(0, u64::saturating_add)
            };
            let is_unbounded = component.iter().any(|&member| recursive[member]);
            for &member in &component {
                depths.depth[member] = below
                    .filter(|_| !is_unbounded)
                    .map(|bytes| bytes.saturating_add(own));
                depths.next[member] = next;
                depths.cycle[member] = is_cycle.then_some((component.len(), own));
            }
        }
        depths
    }

    fn steps(&self, graph: &Graph<'_>, start: usize) -> Vec<String> {
        let mut steps = Vec::new();
        let mut cursor = Some(start);
        for _ in 0..CHAIN_NAMES_SHOWN_MAX {
            let Some(index) = cursor else {
                break;
            };
            let function = &graph.module.functions[index];
            let name = names::shown(graph.language, function.name);
            steps.push(match self.cycle[index] {
                Some((1, bytes)) => format!("{name}, which calls itself ({bytes} bytes)"),
                Some((count, bytes)) => {
                    format!("{name} in a cycle of {count} functions ({bytes} bytes)")
                }
                None => format!("{name} ({} bytes)", function.frame_bytes),
            });
            cursor = self.next[index];
        }
        steps
    }
}

/// Functions that can call themselves by direct calls, in a cycle the project has a part in,
/// with each turn of it taking more stack.
fn recursive(graph: &Graph<'_>, locations: &[Option<(String, usize)>]) -> Vec<bool> {
    let mut recursive = vec![false; graph.calls.len()];
    for component in graph::components(&graph.calls) {
        let is_project = component.iter().any(|&member| locations[member].is_some());
        if is_project
            && graph::is_cycle(&graph.calls, &component)
            && !uses_no_stack(graph, &graph.calls, &component)
        {
            for member in component {
                recursive[member] = true;
            }
        }
    }
    recursive
}

/// True when every call inside the cycle is a guaranteed tail call, so that going round it
/// replaces one frame with the next.
fn uses_no_stack(graph: &Graph<'_>, edges: &[Vec<usize>], component: &[usize]) -> bool {
    let functions = &graph.module.functions;
    component.iter().all(|&member| {
        edges[member]
            .iter()
            .filter(|callee| component.contains(callee))
            .all(|&callee| {
                let name = functions[callee].name;
                let mut calls = functions[member]
                    .calls
                    .iter()
                    .filter(|call| call.name == name)
                    .peekable();
                calls.peek().is_some() && calls.all(|call| call.is_tail)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Graph, ir::Module};
    use super::*;
    use crate::registry::Language;

    const IR: &str = "\
%Pair = type { i8, [3 x i64] }
define internal fastcc void @a.main() {
  %1 = alloca [4 x %Pair], align 8
  store ptr @table, ptr %1
  call fastcc void @a.deep(ptr %1)
  call fastcc void @\"debug.FullPanic((x)).y\"()
}
define internal fastcc void @a.deep(ptr nonnull align 8 %0) {
  %1 = alloca i32, align 4
  %2 = load ptr, ptr %0
  call fastcc void %2(ptr align 1 %1, i64 3)
}
define internal fastcc void @a.handler(ptr readonly %0, i64 range(i64 0, 9) %1) {
  %3 = alloca [100 x i8], align 1
}
define internal fastcc void @a.never(ptr %0, i64 %1) {
  %3 = alloca [9000 x i8], align 1
}
define internal fastcc void @\"debug.FullPanic((x)).y\"() {
  %1 = alloca [5000 x i8], align 1
}
define internal fastcc void @start.main() {
  call fastcc void @a.main()
}
define void @a.api() {
  call fastcc void @a.main()
}
define internal fastcc void @a.test.x() {
  %1 = call i1 @a.run(ptr @a.never)
}
@table = internal constant { ptr } { ptr @a.handler }
";

    fn found(ir: &str) -> (Bounds, Vec<Bytes>) {
        let graph = Graph::new(
            Language::Zig,
            Module::read(ir, "", super::super::ir::Arrays::ByType),
            |function| function.name.starts_with("a."),
        );
        let locations: Vec<_> = graph
            .module
            .functions
            .iter()
            .map(|function| {
                let is_ours = function.name.starts_with("a.");
                is_ours.then(|| ("a.zig".to_owned(), 1))
            })
            .collect();
        let depth = Depths::new(&graph, &locations).depth;
        (bounds(&graph, &locations), depth)
    }

    /// A pointer reaches functions of its type whose address the project uses, and no others. A
    /// panic is counted by itself.
    #[test]
    fn entries_have_bounds() {
        let (bounds, depth) = found(IR);
        // Four pairs of 32 bytes, an i32, and the handler's 100.
        assert_eq!(depth[0], Some(128 + 4 + 100));
        assert_eq!(bounds.panic, 5000);
        let entries: Vec<(&str, &str, Bytes)> = bounds
            .entries
            .iter()
            .map(|entry| (entry.kind, entry.name.as_str(), entry.bytes))
            .collect();
        assert_eq!(
            entries,
            [
                ("main", "a.main", Some(232)),
                ("exported", "a.api", Some(232))
            ]
        );
        let text = bounds.text(1);
        assert!(
            text.contains("stack for main a.main: about 232 bytes"),
            "{text}"
        );
    }

    /// Recursion has no bound, unless each call is a tail call.
    #[test]
    fn only_tail_calls_go_round_without_stack() {
        let cycle = |call: &str| {
            let ir = format!(
                "define void @a.x() {{\n  %1 = alloca [8 x i8], align 1\n  {call} void @a.y()\n}}\n\
                 define void @a.y() {{\n  %1 = alloca [24 x i8], align 1\n  {call} void \
                 @a.x()\n}}\n"
            );
            found(&ir).1
        };
        assert_eq!(cycle("call"), [None, None]);
        assert_eq!(cycle("musttail call"), [Some(24), Some(24)]);
    }

    /// The same entry point in two programs is shown once, with the larger bound.
    #[test]
    fn programs_are_joined() {
        let (mut both, _) = found(IR);
        both.add(found(&IR.replace("[100 x i8]", "[200 x i8]")).0);
        assert_eq!(both.entries.len(), 2);
        assert_eq!(both.entries[0].bytes, Some(332));
        assert_eq!(both.deepest.expect("there is one").bytes, Some(9000));
    }
}
