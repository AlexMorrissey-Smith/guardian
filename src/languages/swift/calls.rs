//! Swift's call graph, read from the source: every function, initializer, subscript and
//! computed property in the build, and the calls between them that can be resolved without
//! types.
//!
//! Every file of a package sees every other's declarations, so names resolve across the
//! whole build, with no imports to follow:
//!
//! - `f()`: a function nested in an enclosing function, then a member of the enclosing type
//!   or its bases (extensions in any file included), then a free function. A type's name,
//!   `Box(…)`, calls its initializer.
//! - `self.f()`, `Self.f()`, `Type.f()`, `Type.init(…)` and `super.f()`: members of the type
//!   named, or of its bases.
//!
//! A call fits a function when its argument labels do, so overloads with different labels
//! are told apart; ones that differ only by type aren't, and a call to one of them goes to
//! the others, not back to the caller. A closure's calls belong to the function it is written
//! in, unless it runs later (it captures, or is given to `Task` or a dispatch queue).
//! Calls through values (`x.f()`), protocols and stored closures can't be seen; the rules ask
//! the author to keep those free of recursion.

use super::syntax::{self, Arguments, Signature, Source};
use std::collections::HashMap;
use tree_sitter::Node;

/// How many bases a member is looked up through before guardian gives up on it.
const BASES_SEARCHED_MAX: usize = 64;

/// The graph, ready for `callgraph`'s analysis.
#[derive(Debug, Default)]
pub struct SourceGraph {
    /// Each function's name: `Type.method`, or `function` at the top level.
    pub names: Vec<String>,
    /// Each function's file, as given, and the 1-based line it starts on.
    pub sources: Vec<(String, usize)>,
    /// Each function's callees, by index.
    pub calls: Vec<Vec<usize>>,
}

/// Who a call names, before it is resolved.
#[derive(Debug)]
enum Receiver {
    /// `f()`.
    Bare,
    /// `self.f()`.
    OwnType,
    /// `Type.f()`, `Self.f()`.
    Named(String),
    /// `super.f()`.
    Super,
}

#[derive(Debug)]
struct Call<'a> {
    receiver: Receiver,
    name: String,
    arguments: Arguments<'a>,
}

#[derive(Debug)]
struct Function<'a> {
    /// The bare name calls use: `init` for an initializer.
    name: String,
    /// The type it is a member of, by name.
    owner: Option<String>,
    /// The function it is nested in, by index.
    parent: Option<usize>,
    signature: Signature<'a>,
    calls: Vec<Call<'a>>,
}

#[derive(Debug, Default)]
struct Builder<'a> {
    functions: Vec<Function<'a>>,
    /// Each type's bases, by name, from its declaration and its extensions.
    bases: HashMap<String, Vec<String>>,
    /// Members by type and name; free functions under the empty type name.
    members: HashMap<(String, String), Vec<usize>>,
    graph: SourceGraph,
}

/// Where a node sits while the walk visits it, with the byte each scope ends at.
#[derive(Debug, Clone)]
enum Scope {
    Type(String),
    Function(usize),
}

/// Builds the graph of `files`: each a path relative to the build root, and its text.
pub fn build(files: &[(String, String)]) -> SourceGraph {
    let mut builder = Builder::default();
    let sources: Vec<Source<'_>> = files.iter().map(|(_, text)| Source::new(text)).collect();
    for ((path, text), source) in files.iter().zip(&sources) {
        if let Some(tree) = syntax::parse(text) {
            builder.read_file(path, tree.root_node(), source);
        }
    }
    builder.resolve();
    builder.graph
}

impl<'a> Builder<'a> {
    /// Visits every node of one file once, with an explicit stack (R1).
    fn read_file(&mut self, path: &str, root: Node<'_>, source: &Source<'a>) {
        let mut scopes: Vec<(Scope, usize)> = Vec::new();
        let mut stack = vec![root];
        for _ in 0..=root.descendant_count() {
            let Some(node) = stack.pop() else {
                break;
            };
            while scopes
                .last()
                .is_some_and(|(_, end)| *end <= node.start_byte())
            {
                scopes.pop();
            }
            if let Some(scope) = self.visit(path, node, source, &scopes) {
                scopes.push((scope, node.end_byte()));
            }
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
        assert!(stack.is_empty(), "the walk visits every node");
    }

    /// Reads a declaration or a call; returns the scope a declaration opens.
    fn visit(
        &mut self,
        path: &str,
        node: Node<'_>,
        source: &Source<'a>,
        scopes: &[(Scope, usize)],
    ) -> Option<Scope> {
        match node.kind() {
            "class_declaration" => {
                let name = syntax::last_part(source.text_of(node.child_by_field_name("name")?));
                let bases: Vec<String> = syntax::inherited(node, source)
                    .into_iter()
                    .map(|base| syntax::last_part(base).to_owned())
                    .collect();
                self.bases.entry(name.to_owned()).or_default().extend(bases);
                Some(Scope::Type(name.to_owned()))
            }
            "function_declaration"
            | "init_declaration"
            | "deinit_declaration"
            | "subscript_declaration" => {
                let name = match node.kind() {
                    "init_declaration" => "init",
                    "deinit_declaration" => "deinit",
                    "subscript_declaration" => "subscript",
                    _ => source.text_of(node.child_by_field_name("name")?),
                };
                Some(self.add_function(path, node, name, source, scopes))
            }
            "property_declaration" if node.child_by_field_name("computed_value").is_some() => {
                let name = node
                    .child_by_field_name("name")
                    .and_then(|pattern| pattern.child_by_field_name("bound_identifier"))
                    .map_or("<property>", |name| source.text_of(name));
                Some(self.add_function(path, node, name, source, scopes))
            }
            "call_expression" => {
                self.add_call(node, source, scopes);
                None
            }
            _ => None,
        }
    }

    fn add_function(
        &mut self,
        path: &str,
        node: Node<'_>,
        name: &str,
        source: &Source<'a>,
        scopes: &[(Scope, usize)],
    ) -> Scope {
        let parent = current_function(scopes);
        // A function nested in a method belongs to no type: it is found through its parent.
        let owner = if parent.is_some() {
            None
        } else {
            current_type(scopes).map(str::to_owned)
        };
        let signature = syntax::signature(node, source);
        let index = self.functions.len();
        let qualified = match &owner {
            Some(owner) => format!("{owner}.{name}"),
            None => match parent {
                Some(parent) => format!("{}.{name}", self.graph.names[parent]),
                None => name.to_owned(),
            },
        };
        if parent.is_none() {
            let key = (owner.clone().unwrap_or_default(), name.to_owned());
            self.members.entry(key).or_default().push(index);
        }
        self.functions.push(Function {
            name: name.to_owned(),
            owner,
            parent,
            signature,
            calls: Vec::new(),
        });
        self.graph.names.push(qualified);
        self.graph
            .sources
            .push((path.to_owned(), Source::line(first_line_node(node))));
        Scope::Function(index)
    }

    fn add_call(&mut self, node: Node<'_>, source: &Source<'a>, scopes: &[(Scope, usize)]) {
        let Some(caller) = current_function(scopes) else {
            return;
        };
        let Some(function) = node.named_child(0) else {
            return;
        };
        if syntax::in_callback(function, function_start(node), source) {
            return;
        }
        let Some(arguments) = function
            .next_named_sibling()
            .and_then(|suffix| syntax::arguments(suffix, source))
        else {
            return;
        };
        let Some((receiver, name)) = receiver(function, source) else {
            return;
        };
        // `self.init(…)` and `super.init(…)` delegate; Swift checks those for cycles.
        let delegates = name == "init" && matches!(receiver, Receiver::OwnType | Receiver::Super);
        if !delegates {
            self.functions[caller].calls.push(Call {
                receiver,
                name,
                arguments,
            });
        }
    }

    fn resolve(&mut self) {
        let calls: Vec<Vec<usize>> = (0..self.functions.len())
            .map(|caller| {
                let mut callees: Vec<usize> = Vec::new();
                for call in &self.functions[caller].calls {
                    for callee in self.targets(caller, call) {
                        if !callees.contains(&callee) {
                            callees.push(callee);
                        }
                    }
                }
                callees
            })
            .collect();
        self.graph.calls = calls;
    }

    /// The functions a call may reach.
    fn targets(&self, caller: usize, call: &Call<'_>) -> Vec<usize> {
        let owner = self.owner_of(caller);
        let mut found = match &call.receiver {
            Receiver::Bare => {
                let mut found = self.nested(caller, call);
                if found.is_empty()
                    && let Some(owner) = &owner
                {
                    found = self.member(owner, &call.name, call, false);
                }
                if found.is_empty() {
                    found = self.fitting(&(String::new(), call.name.clone()), call);
                }
                let is_owner_name = call.name.starts_with(|first: char| first.is_uppercase());
                if found.is_empty() && is_owner_name {
                    found = self.member(&call.name, "init", call, false);
                }
                found
            }
            Receiver::OwnType => owner.as_ref().map_or_else(Vec::new, |owner| {
                self.member(owner, &call.name, call, false)
            }),
            Receiver::Named(name) => {
                let named = if name == "Self" {
                    owner.clone()
                } else {
                    Some(name.clone())
                };
                named.map_or_else(Vec::new, |named| {
                    self.member(&named, &call.name, call, false)
                })
            }
            Receiver::Super => owner
                .as_ref()
                .map_or_else(Vec::new, |owner| self.member(owner, &call.name, call, true)),
        };
        // Overloads with the same labels differ by type, which this doesn't read: the call
        // goes to one of the others, not back to the caller.
        if found.len() > 1 {
            found.retain(|&callee| callee != caller);
        }
        found
    }

    /// The type a function's code runs in: its own owner, or its outermost parent's.
    fn owner_of(&self, function: usize) -> Option<String> {
        let mut current = function;
        for _ in 0..self.functions.len() {
            match self.functions[current].parent {
                Some(parent) => current = parent,
                None => return self.functions[current].owner.clone(),
            }
        }
        None
    }

    /// A function nested in `caller` or a function around it, nearest first.
    fn nested(&self, caller: usize, call: &Call<'_>) -> Vec<usize> {
        let mut scope = Some(caller);
        for _ in 0..self.functions.len() {
            let Some(around) = scope else {
                break;
            };
            let found: Vec<usize> = (0..self.functions.len())
                .filter(|&index| {
                    let function = &self.functions[index];
                    function.parent == Some(around)
                        && function.name == call.name
                        && function.signature.accepts(&call.arguments)
                })
                .collect();
            if !found.is_empty() {
                return found;
            }
            scope = self.functions[around].parent;
        }
        Vec::new()
    }

    /// The member `name` of `owner_name`, or of its nearest base that has one. With
    /// `bases_only`, the type's own members are skipped, as `super.f()` does.
    fn member(
        &self,
        owner_name: &str,
        name: &str,
        call: &Call<'_>,
        bases_only: bool,
    ) -> Vec<usize> {
        let mut pending: Vec<&str> = if bases_only {
            self.bases_of(owner_name)
        } else {
            vec![owner_name]
        };
        let mut searched: Vec<&str> = Vec::new();
        for _ in 0..BASES_SEARCHED_MAX {
            let Some(current) = pending.pop() else {
                break;
            };
            if searched.contains(&current) {
                continue;
            }
            searched.push(current);
            let found = self.fitting(&(current.to_owned(), name.to_owned()), call);
            if !found.is_empty() {
                return found;
            }
            pending.extend(self.bases_of(current));
        }
        Vec::new()
    }

    fn bases_of(&self, owner_name: &str) -> Vec<&str> {
        self.bases
            .get(owner_name)
            .map_or_else(Vec::new, |bases| bases.iter().map(String::as_str).collect())
    }

    /// The functions under `key` whose signatures the call fits.
    fn fitting(&self, key: &(String, String), call: &Call<'_>) -> Vec<usize> {
        let Some(candidates) = self.members.get(key) else {
            return Vec::new();
        };
        candidates
            .iter()
            .copied()
            .filter(|&index| self.functions[index].signature.accepts(&call.arguments))
            .collect()
    }
}

/// Who a call names, and the name: `f`, `self.f`, `Type.f`, `super.f`, `Type(…)`.
fn receiver(function: Node<'_>, source: &Source<'_>) -> Option<(Receiver, String)> {
    match function.kind() {
        "simple_identifier" => Some((Receiver::Bare, source.text_of(function).to_owned())),
        "navigation_expression" => {
            let target = function.child_by_field_name("target")?;
            let member = function
                .child_by_field_name("suffix")?
                .child_by_field_name("suffix")?;
            let name = source.text_of(member).to_owned();
            let receiver = match target.kind() {
                "self_expression" => Receiver::OwnType,
                "super_expression" => Receiver::Super,
                "simple_identifier" | "user_type" | "type_identifier" => {
                    let written = source.text_of(target);
                    let is_type = written == "Self" || written.starts_with(char::is_uppercase);
                    if !is_type {
                        return None;
                    }
                    Receiver::Named(written.to_owned())
                }
                _ => return None,
            };
            Some((receiver, name))
        }
        _ => None,
    }
}

fn current_function(scopes: &[(Scope, usize)]) -> Option<usize> {
    scopes.iter().rev().find_map(|(scope, _)| match scope {
        Scope::Function(index) => Some(*index),
        Scope::Type(_) => None,
    })
}

/// The type around the innermost scope, if no function is between them.
fn current_type(scopes: &[(Scope, usize)]) -> Option<&str> {
    match scopes.last() {
        Some((Scope::Type(name), _)) => Some(name),
        _ => None,
    }
}

/// The first byte of the function a call is in, found from the call: its nearest ancestor
/// that declares a function.
fn function_start(node: Node<'_>) -> usize {
    let mut current = node;
    for _ in 0..=node.start_byte() {
        let Some(parent) = current.parent() else {
            return 0;
        };
        let declares = matches!(
            parent.kind(),
            "function_declaration"
                | "init_declaration"
                | "deinit_declaration"
                | "subscript_declaration"
                | "property_declaration"
        );
        if declares {
            return parent.start_byte();
        }
        current = parent;
    }
    0
}

/// The node a declaration's line is read from: past its attributes, at its keyword.
fn first_line_node(node: Node<'_>) -> Node<'_> {
    let mut cursor = node.walk();
    let first = node
        .children(&mut cursor)
        .find(|child| child.kind() != "modifiers");
    first.unwrap_or(node)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every resolved call, as `caller -> callee` by name, sorted.
    fn edges(files: &[(&str, &str)]) -> Vec<String> {
        let owned: Vec<(String, String)> = files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        let graph = build(&owned);
        let mut found: Vec<String> = graph
            .calls
            .iter()
            .enumerate()
            .flat_map(|(caller, callees)| {
                let names = &graph.names;
                callees
                    .iter()
                    .map(move |&callee| format!("{} -> {}", names[caller], names[callee]))
            })
            .collect();
        found.sort();
        found
    }

    /// Members resolve across files and extensions, through `self`, `Self`, type names,
    /// initializers and bases; nested functions come first; labels pick the overload.
    #[test]
    fn calls_resolve_across_files() {
        let found = edges(&[
            (
                "Sources/A/Tree.swift",
                "class Node {\n\tinit(depth: Int) {}\n\tfunc walk() { visit(depth: 1) }\n}\n\
                 func build() -> Node { Node(depth: 0) }\n",
            ),
            (
                "Sources/A/Tree+Visit.swift",
                "extension Node {\n\tfunc visit(depth: Int) { self.walk() }\n\
                 \tstatic func make() { Self.make(count: 1) }\n\
                 \tstatic func make(count: Int) {}\n}\n\
                 final class Leaf: Node {\n\toverride func walk() { super.walk() }\n}\n",
            ),
            (
                "Sources/A/Flat.swift",
                "func flatten(_ items: [Int]) {\n\tfunc step(_ n: Int) { step(n) }\n\tstep(1)\n\
                 \titems.forEach { flatten([$0]) }\n\tstart { [weak self] in flatten([]) }\n}\n\
                 func step(_ n: Int) {}\nfunc start(_ body: @escaping () -> Void) {}\n",
            ),
        ]);
        assert_eq!(
            found,
            [
                "Leaf.walk -> Node.walk",
                "Node.make -> Node.make",
                "Node.visit -> Node.walk",
                "Node.walk -> Node.visit",
                "build -> Node.init",
                "flatten -> flatten",
                "flatten -> flatten.step",
                "flatten -> start",
                "flatten.step -> flatten.step",
            ]
        );
    }

    /// Seeded random edits of the Swift fixtures as one build: nothing panics, and every
    /// edge points at a function in the graph.
    #[test]
    fn fuzz_swift_calls() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 12] = [
            "func ",
            "class ",
            "extension ",
            "(",
            ")",
            "{",
            "}",
            ".",
            "self.",
            "super.",
            "init",
            "\n",
        ];
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/swift");
        let mut fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|found| found == "swift")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect();
        fixtures.sort();
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let files: Vec<(String, String)> = (0..3)
                .map(|index| {
                    let fixture = &fixtures[random.below(fixtures.len())];
                    (format!("F{index}.swift"), random.mutate(fixture, &PIECES))
                })
                .collect();
            let graph = build(&files);
            assert_eq!(graph.calls.len(), graph.names.len(), "GUARDIAN_SEED={seed}");
            assert_eq!(
                graph.sources.len(),
                graph.names.len(),
                "GUARDIAN_SEED={seed}"
            );
            let count = graph.names.len();
            assert!(
                graph.calls.iter().flatten().all(|&callee| callee < count),
                "GUARDIAN_SEED={seed}"
            );
        }
    }
}
