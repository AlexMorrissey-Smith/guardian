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
use crate::registry::Language;
use crate::report::append;
use std::collections::HashMap;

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
    /// The most taken down to one of the project's own functions, where that is told apart.
    own_bytes: Bytes,
    /// Recursion outside the project is below it, and how often that goes round isn't known.
    is_least: bool,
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
    /// Rust's panics print with the project's own code, which can recurse.
    is_panic_unbounded: bool,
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
        self.is_panic_unbounded |= other.is_panic_unbounded;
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
        self.write_entries(&mut text);
        if self.is_panic_unbounded {
            text.push_str("a panic's own stack has no bound: what it prints with can recurse\n");
        } else if self.panic > 0 {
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

    fn write_entries(&mut self, text: &mut String) {
        self.entries.sort_by_key(|entry| {
            (
                std::cmp::Reverse(depth_order(entry.bytes)),
                entry.name.clone(),
            )
        });
        for entry in self.entries.iter().take(ENTRIES_SHOWN_MAX) {
            let about = if entry.is_least { "at least" } else { "about" };
            let bytes = entry.bytes.map_or_else(
                || "unbounded, through recursion".to_owned(),
                |bytes| format!("{about} {bytes} bytes"),
            );
            let own = match entry.own_bytes.filter(|_| entry.bytes.is_some()) {
                Some(own) => format!(", {own} of them down to the project's deepest function"),
                None => String::new(),
            };
            append(
                text,
                format_args!("stack for {} {}: {bytes}{own}\n", entry.kind, entry.name),
            );
        }
        if self.entries.len() > ENTRIES_SHOWN_MAX {
            let more = self.entries.len() - ENTRIES_SHOWN_MAX;
            append(
                text,
                format_args!("and {more} more entry point(s) that need no more than these\n"),
            );
        }
        if self.entries.iter().any(|entry| entry.is_least) {
            text.push_str(
                "\"at least\": code outside the project recurses, and each turn is counted once\n",
            );
        }
    }
}

/// The bounds of one program. `locations` has the place of each function in the project's source.
pub fn bounds(graph: &Graph<'_>, locations: &[Option<(String, usize)>]) -> Bounds {
    let functions = &graph.module.functions;
    let is_harness = |function: &super::ir::Function<'_>| {
        names::is_main(graph.language, function.name)
            && (function.calls.iter()).any(|call| names::starts_tests(graph.language, call.name))
    };
    let is_ours = |index: usize| {
        locations[index].is_some()
            && !names::is_test(graph.language, functions[index].name)
            && !is_harness(&functions[index])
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
            bounds.is_panic_unbounded |=
                graph.language == Language::Rust && depths.depth[index].is_none();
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
            bytes: depths.depth[index].map(|bytes| bytes.saturating_add(under(graph, kind, index))),
            own_bytes: match graph.language {
                Language::Zig => None,
                // The deepest chain often ends in the standard library, printing a number.
                Language::Rust => {
                    depths.own[index].map(|bytes| bytes.saturating_add(under(graph, kind, index)))
                }
            },
            is_least: graph.language == Language::Rust && depths.is_least[index],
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
        let functions = graph.module.functions.iter();
        functions
            .zip(&graph.calls)
            .any(|(caller, callees)| match graph.language {
                Language::Zig => {
                    names::is_start(graph.language, caller.name) && callees.contains(&index)
                }
                // The system's `main` gives it to the standard library, as a pointer.
                Language::Rust => caller.name == "main" && caller.mentions.contains(&function.name),
            })
    };
    (is_main && is_started()).then_some(("main", index))
}

/// What the stack already holds when an entry point starts, beyond what its own calls show: a
/// thread of Rust's starts in a function that reaches the closure through a pointer.
fn under(graph: &Graph<'_>, kind: &str, index: usize) -> u64 {
    let functions = &graph.module.functions;
    let threads = &graph.module.threads;
    if kind != "thread" || threads.contains(functions[index].name) {
        return 0;
    }
    match graph.language {
        Language::Zig => 0,
        Language::Rust => functions
            .iter()
            .filter(|function| threads.contains(function.name))
            .map(|function| function.frame_bytes)
            .max()
            .unwrap_or(0),
    }
}

/// The nearest function of the project that `start` calls, when no test is nearer.
fn first_of_ours(
    graph: &Graph<'_>,
    start: usize,
    is_ours: &impl Fn(usize) -> bool,
) -> Option<usize> {
    let functions = graph.module.functions.iter().enumerate();
    let index_of: HashMap<&str, usize> = functions
        .map(|(index, function)| (function.name, index))
        .collect();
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
        // Rust's threads call the closure inside `catch_unwind`, which is given a pointer.
        let given = match graph.language {
            Language::Zig => &[][..],
            Language::Rust => &graph.module.functions[next].mentions[..],
        };
        let given = given.iter().filter_map(|name| index_of.get(name));
        for &callee in graph.calls[next].iter().chain(given) {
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
    /// The most that is taken down to a function of the project, that function's frame with it.
    /// None where there is none below.
    own: Vec<Bytes>,
    /// Whether recursion outside the project is on the way down, or it is in some.
    is_least: Vec<bool>,
    /// How many functions its cycle has, and what they take together.
    cycle: Vec<Option<(usize, u64)>>,
}

impl Depths {
    fn new(graph: &Graph<'_>, locations: &[Option<(String, usize)>]) -> Depths {
        let count = graph.module.functions.len();
        assert_eq!(locations.len(), count);
        let functions = graph.module.functions.iter();
        let panics: Vec<bool> = functions
            .map(|function| names::is_panic(graph.language, function.name))
            .collect();
        let edges: Vec<Vec<usize>> = (0..count)
            .map(|index| callees(graph, &panics, index))
            .collect();
        let (recursive, outside) = recursive(graph, &edges, locations);
        let mut depths = Depths {
            depth: vec![Some(0); count],
            next: vec![None; count],
            own: vec![None; count],
            is_least: outside,
            cycle: vec![None; count],
        };
        for component in graph::components(&edges) {
            let is_unbounded = component.iter().any(|&member| recursive[member]);
            depths.add(graph, locations, &edges, &component, is_unbounded);
        }
        depths
    }

    /// Works out one component, whose callees outside it are all known.
    fn add(
        &mut self,
        graph: &Graph<'_>,
        locations: &[Option<(String, usize)>],
        edges: &[Vec<usize>],
        component: &[usize],
        is_unbounded: bool,
    ) {
        let functions = &graph.module.functions;
        let mut below: Bytes = Some(0);
        let mut next = None;
        let mut is_least = false;
        for &member in component {
            is_least |= self.is_least[member];
            for &callee in &edges[member] {
                is_least |= self.is_least[callee];
                let is_inside = component.contains(&callee);
                if !is_inside && depth_order(self.depth[callee]) > depth_order(below) {
                    below = self.depth[callee];
                    next = Some(callee);
                }
            }
        }
        let is_cycle = graph::is_cycle(edges, component);
        // Recursion in the standard library, and a cycle that only a guess at a pointer
        // closes, aren't the project's to fix: each function counts once.
        let frames = component
            .iter()
            .map(|&member| functions[member].frame_bytes);
        let taken = if is_cycle && uses_no_stack(graph, edges, component) {
            frames.max().unwrap_or(0)
        } else {
            frames.fold(0, u64::saturating_add)
        };
        let outer = component.iter().flat_map(|&member| &edges[member]);
        let deeper = outer.filter_map(|&callee| self.own[callee]).max();
        let is_ours = component.iter().any(|&member| locations[member].is_some());
        let own = deeper
            .or(is_ours.then_some(0))
            .map(|bytes| bytes.saturating_add(taken));
        for &member in component {
            self.depth[member] = below
                .filter(|_| !is_unbounded)
                .map(|bytes| bytes.saturating_add(taken));
            self.next[member] = next;
            self.own[member] = own;
            self.is_least[member] = is_least;
            self.cycle[member] = is_cycle.then_some((component.len(), taken));
        }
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

/// What a function calls or could call, but for a panic, which is told separately.
fn callees(graph: &Graph<'_>, panics: &[bool], index: usize) -> Vec<usize> {
    assert_eq!(panics.len(), graph.calls.len());
    let mut callees: Vec<usize> = graph.calls[index]
        .iter()
        .chain(&graph.indirect[index])
        .copied()
        .filter(|&callee| !panics[callee] || panics[index])
        .collect();
    callees.sort_unstable();
    callees.dedup();
    callees
}

/// Functions that can call themselves by direct calls, with each turn of the cycle taking more
/// stack: those in a cycle that the project has a part in, and those in any other that isn't
/// closed by a panic.
fn recursive(
    graph: &Graph<'_>,
    edges: &[Vec<usize>],
    locations: &[Option<(String, usize)>],
) -> (Vec<bool>, Vec<bool>) {
    let mut project = vec![false; graph.calls.len()];
    let mut outside = project.clone();
    for component in graph::components(&graph.calls) {
        let is_project = component.iter().any(|&member| locations[member].is_some());
        if is_project
            && graph::is_cycle(&graph.calls, &component)
            && !uses_no_stack(graph, &graph.calls, &component)
        {
            for member in component {
                project[member] = true;
            }
        }
    }
    let direct: Vec<Vec<usize>> = graph
        .calls
        .iter()
        .zip(edges)
        .map(|(calls, kept)| {
            let mut calls = calls.clone();
            calls.retain(|callee| kept.binary_search(callee).is_ok());
            calls
        })
        .collect();
    for component in graph::components(&direct) {
        if graph::is_cycle(&direct, &component) && !uses_no_stack(graph, &direct, &component) {
            for member in component {
                outside[member] = !project[member];
            }
        }
    }
    (project, outside)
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

    const RUST_IR: &str = "\
define internal void @_RNvCs1_4demo4main() {
  %a = alloca [64 x i8], align 1
  call void @_RNvCs1_4demo5print()
}
define i32 @main(i32 %0, ptr %1) {
  %2 = call i64 @start(ptr @_RNvCs1_4demo4main)
}
define internal void @_RNvCs1_4demo5print() {
  %a = alloca [32 x i8], align 1
  %1 = load ptr, ptr %0
  call void %1(ptr %a)
  call void @_RNvNtCs2_4core9panicking5panic(ptr %a)
}
define internal void @_RNvCs1_4demo5shows(ptr %0) {
  %a = alloca [500 x i8], align 1
}
define internal void @_RNvCs1_4demo5catch() {
  %a = alloca [16 x i8], align 1
  store ptr @_RNvCs1_4demo5shows, ptr %a
  %1 = call i1 @__rust_try(ptr @_RNvNtNtCs3_3std9panicking12catch_unwind7do_call, ptr %a)
}
define internal i1 @__rust_try(ptr %0, ptr %1) {
  %a = alloca [8 x i8], align 1
  call void %0(ptr %1)
}
define internal void @_RNvNtNtCs3_3std9panicking12catch_unwind7do_call(ptr %0) {
  %a = alloca [3000 x i8], align 1
}
define internal void @_RNvNtCs2_4core9panicking5panic(ptr %0) {
  %a = alloca [100 x i8], align 1
  store ptr @_RNvCs3_3std5trace, ptr %a
  %1 = load ptr, ptr %a
  call void %1(ptr %a)
}
define internal void @_RNvCs3_3std5trace(ptr %0) {
  %a = alloca [7000 x i8], align 1
}
";

    /// In Rust, only a panic's own code calls what a panic alone points to, and only what gives
    /// a function to `catch_unwind` calls that one, with the frame between them.
    #[test]
    fn rust_pointers_reach_what_they_can() {
        let is_ours = |name: &str| names::shown(Language::Rust, name).starts_with("demo::");
        let module = Module::read(RUST_IR, "", super::super::ir::Arrays::ByVariable);
        let graph = Graph::new(Language::Rust, module, |function| is_ours(function.name));
        let functions = &graph.module.functions;
        let locations: Vec<_> = functions
            .iter()
            .map(|function| is_ours(function.name).then(|| ("a.rs".to_owned(), 1)))
            .collect();
        let depth = Depths::new(&graph, &locations).depth;
        let of = |shown: &str| {
            let is_it = |function: &super::super::ir::Function<'_>| {
                names::shown(Language::Rust, function.name) == shown
            };
            depth[functions.iter().position(is_it).expect("it is there")]
        };
        assert_eq!(of("demo::print"), Some(32 + 500));
        assert_eq!(of("demo::catch"), Some(16 + 8 + 3000));
        assert_eq!(of("core::panicking::panic"), Some(100 + 7000));
        let bounds = bounds(&graph, &locations);
        assert_eq!(bounds.panic, 7100);
        let text = bounds.text(1);
        let main = "stack for main demo::main: about 596 bytes, 596 of them down to";
        assert!(text.contains(main), "{text}");
    }

    /// A thread is named by the project's function it runs, and its bound has the frame of what
    /// the system starts. A function named `main` that nothing starts isn't an entry point.
    #[test]
    fn rust_threads_are_entries() {
        const BOXED: &str = "_RNSNvYNCINvNtNtCs3_3std6thread9lifecycle15spawn_uncheckedNCNvCs1_4\
                             demo4main0uEs_0INtNtNtCs2_4core3ops8function6FnOnceuE9call_once6\
                             vtableCs1_4demo";
        let ir = format!(
            "define internal void @_RNvCs3_3std5begin(ptr %0) {{\n  \
             %a = alloca [70 x i8], align 1\n  \
             %1 = load ptr, ptr %0\n  call void %1(ptr %a)\n}}\n\
             define internal void @_RNvCs1_4demo5spawn() {{\n  %a = alloca [10 x i8], align 1\n  \
             store ptr @{BOXED}, ptr %a\n  \
             %1 = call i32 @pthread_create(ptr %a, ptr @_RNvCs3_3std5begin)\n}}\n\
             define internal void @{BOXED}(ptr %0) {{\n  %a = alloca [5 x i8], align 1\n  \
             call void @_RNvCs3_3std5inner()\n}}\n\
             define internal void @_RNvCs3_3std5inner() {{\n  %a = alloca [3 x i8], align 1\n  \
             call void @_RNvCs1_4demo4work()\n}}\n\
             define internal void @_RNvCs1_4demo4work() {{\n  \
             %a = alloca [900 x i8], align 1\n}}\n\
             define internal void @_RNvCs1_4demo4main() {{\n  %a = alloca [1 x i8], align 1\n}}\n"
        );
        let is_ours = |name: &str| names::shown(Language::Rust, name).starts_with("demo::");
        let module = Module::read(&ir, "", super::super::ir::Arrays::ByVariable);
        let graph = Graph::new(Language::Rust, module, |function| is_ours(function.name));
        let functions = graph.module.functions.iter();
        let locations: Vec<_> = functions
            .map(|function| is_ours(function.name).then(|| ("a.rs".to_owned(), 1)))
            .collect();
        let expected = Entry {
            kind: "thread",
            name: "demo::work".to_owned(),
            bytes: Some(70 + 5 + 3 + 900),
            own_bytes: Some(70 + 5 + 3 + 900),
            is_least: false,
        };
        assert_eq!(bounds(&graph, &locations).entries, [expected]);
    }

    /// Recursion in other crates goes round an unknown number of times, and in the project's
    /// own functions has no bound.
    #[test]
    fn recursion_outside_gives_the_least() {
        let ir = RUST_IR.replace(
            "define internal void @_RNvCs1_4demo5shows(ptr %0) {\n",
            "define internal void @_RNvCs9_3dep4down() {\n  %a = alloca [40 x i8], align 1\n  \
             call void @_RNvCs9_3dep4down()\n}\n\
             define internal void @_RNvCs1_4demo5shows(ptr %0) {\n  \
             call void @_RNvCs9_3dep4down()\n",
        );
        let text_of = |prefix: &str| {
            let is_ours = |name: &str| names::shown(Language::Rust, name).starts_with(prefix);
            let module = Module::read(&ir, "", super::super::ir::Arrays::ByVariable);
            let graph = Graph::new(Language::Rust, module, |function| {
                names::shown(Language::Rust, function.name).starts_with("demo::")
            });
            let locations: Vec<_> = graph
                .module
                .functions
                .iter()
                .map(|function| is_ours(function.name).then(|| ("a.rs".to_owned(), 1)))
                .collect();
            bounds(&graph, &locations).text(1)
        };
        let outside = text_of("demo::");
        assert!(
            outside.contains("demo::main: at least 636 bytes"),
            "{outside}"
        );
        assert!(outside.contains("each turn is counted once"), "{outside}");
        let inside = text_of("de");
        assert!(inside.contains("demo::main: unbounded"), "{inside}");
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
