//! Python's call graph, read from the source: every function and method in the project, and
//! the calls between them that can be resolved without running the code.
//!
//! A call resolves when its target is named through the project's own modules:
//!
//! - `f()`: a function in an enclosing function, then in the module, then an imported name.
//! - `module.f()`, `package.module.f()`, `Class.method()`: through imports and attributes.
//! - `Class()`: the class's `__init__`.
//! - `self.method()` and `cls.method()`: the method in the class or its bases in the project.
//! - `super().method()`: the method in the bases.
//!
//! Imports are followed through re-exports (`from .core import f` in a package's
//! `__init__.py`). Calls through variables, callbacks and dynamic dispatch can't be seen;
//! `rules/python.md` asks the author to keep those free of recursion.

use super::syntax::{self, Source};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// How many re-exports an imported name is followed through, and how many classes a
/// method is looked up in, before guardian gives up on it.
const HOPS_MAX: usize = 32;
const CLASSES_SEARCHED_MAX: usize = 64;

/// The graph, ready for `callgraph`'s analysis.
#[derive(Debug, Default)]
pub struct SourceGraph {
    /// Each function's qualified name: `package.module.Class.method`.
    pub names: Vec<String>,
    /// Each function's file, as given, and the 1-based line of its `def`.
    pub sources: Vec<(String, usize)>,
    /// Each function's callees, by index.
    pub calls: Vec<Vec<usize>>,
}

/// A call as written, before it is resolved.
#[derive(Debug)]
enum Call {
    /// `f()`, `a.b.f()`: the dotted name of what is called.
    Dotted(Vec<String>),
    /// `self.f()` or `cls.f()`.
    OwnMethod(String),
    /// `super().f()`.
    Super(String),
}

/// What a name refers to.
#[derive(Debug, Clone, Copy)]
enum Target {
    Function(usize),
    Class(usize),
    Module(usize),
}

#[derive(Debug)]
enum Import {
    /// `import a.b` binds `a` to the module `a`; `import a.b as c` binds `c` to `a.b`.
    Module(String),
    /// `from m import x` binds `x` to the name `x` in `m`.
    Name(String, String),
}

#[derive(Debug, Default)]
struct Module {
    name: String,
    functions: HashMap<String, usize>,
    classes: HashMap<String, usize>,
    imports: HashMap<String, Import>,
}

#[derive(Debug)]
struct Class {
    module: usize,
    bases: Vec<Vec<String>>,
    methods: HashMap<String, usize>,
}

#[derive(Debug)]
struct Function {
    module: usize,
    /// The class it is a method of.
    class: Option<usize>,
    /// The function it is defined inside.
    parent: Option<usize>,
    /// Functions defined directly inside it, by name.
    nested: HashMap<String, usize>,
    calls: Vec<Call>,
}

/// Where a node sits while the walk visits it.
#[derive(Debug, Clone, Copy)]
struct Scope {
    class: Option<usize>,
    function: Option<usize>,
}

#[derive(Debug, Default)]
struct Builder {
    modules: Vec<Module>,
    module_index: HashMap<String, usize>,
    classes: Vec<Class>,
    functions: Vec<Function>,
    graph: SourceGraph,
}

/// Builds the graph of `files`: each a path relative to the build root, and its text.
pub fn build(files: &[(String, String)]) -> SourceGraph {
    let mut builder = Builder::default();
    let packages: HashSet<&str> = files
        .iter()
        .filter_map(|(path, _)| path.strip_suffix("/__init__.py"))
        .collect();
    for (path, text) in files {
        let name = module_name(path, &packages);
        if builder.module_index.contains_key(&name) {
            continue;
        }
        builder
            .module_index
            .insert(name.clone(), builder.modules.len());
        builder.modules.push(Module {
            name,
            ..Module::default()
        });
        let module = builder.modules.len() - 1;
        if let Some(tree) = syntax::parse(text) {
            let source = Source::new(text);
            builder.read_module(module, path, tree.root_node(), &source);
        }
    }
    builder.resolve();
    builder.graph
}

/// The dotted module name of a file, as Python imports it: from the topmost folder of
/// packages (folders with an `__init__.py`) down. `src/pkg/store.py` is `pkg.store` when
/// `src/pkg` is a package and `src` is not; `tests/test_store.py` is `test_store` when
/// `tests` is not a package; a package's `__init__.py` is the package.
fn module_name(path: &str, packages: &HashSet<&str>) -> String {
    let path = path.strip_suffix(".py").unwrap_or(path);
    let path = path.strip_suffix("/__init__").unwrap_or(path);
    let mut start = path.len();
    // Walk up while the folder holding the current name is a package.
    for _ in 0..path.len() {
        let Some(slash) = path[..start].rfind('/') else {
            start = 0;
            break;
        };
        if !packages.contains(&path[..slash]) {
            start = slash + 1;
            break;
        }
        start = slash;
    }
    path[start..].trim_start_matches('/').replace('/', ".")
}

impl Builder {
    fn read_module(&mut self, module: usize, path: &str, root: Node<'_>, source: &Source<'_>) {
        let is_package = path.ends_with("__init__.py");
        let mut stack = vec![(
            root,
            Scope {
                class: None,
                function: None,
            },
        )];
        // Each node is visited once, so the tree's size bounds the walk.
        for _ in 0..=root.descendant_count() {
            let Some((node, scope)) = stack.pop() else {
                break;
            };
            let inner = match node.kind() {
                "function_definition" => self.read_function(module, path, node, scope, source),
                "class_definition" => self.read_class(module, node, scope, source),
                "import_statement" | "import_from_statement" => {
                    self.read_import(module, is_package, node, source);
                    scope
                }
                "call" => {
                    self.read_call(node, scope, source);
                    scope
                }
                _ => scope,
            };
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
            stack.extend(children.into_iter().rev().map(|child| (child, inner)));
        }
    }

    fn read_function(
        &mut self,
        module: usize,
        path: &str,
        node: Node<'_>,
        scope: Scope,
        source: &Source<'_>,
    ) -> Scope {
        let Some(name_node) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = source.text_of(name_node).to_owned();
        let index = self.functions.len();
        // A function directly in a class body is a method; inside a method it is not.
        let class = scope.class.filter(|_| scope.function.is_none());
        let owner = match (scope.function, class) {
            // `short_name` drops `<...>` as generic arguments, so no `<locals>` here.
            (Some(parent), _) => self.graph.names[parent].clone(),
            (None, Some(class)) => self.class_name(class),
            (None, None) => self.modules[module].name.clone(),
        };
        self.graph.names.push(format!("{owner}.{name}"));
        self.graph
            .sources
            .push((path.to_owned(), Source::line(node)));
        match (scope.function, class) {
            (Some(parent), _) => {
                self.functions[parent].nested.insert(name, index);
            }
            (None, Some(class)) => {
                self.classes[class].methods.insert(name, index);
            }
            (None, None) => {
                self.modules[module].functions.insert(name, index);
            }
        }
        self.functions.push(Function {
            module,
            class,
            parent: scope.function,
            nested: HashMap::new(),
            calls: Vec::new(),
        });
        Scope {
            class: scope.class,
            function: Some(index),
        }
    }

    fn class_name(&self, class: usize) -> String {
        let module = &self.modules[self.classes[class].module];
        let name = module
            .classes
            .iter()
            .find(|&(_, &index)| index == class)
            .map_or("<class>", |(name, _)| name.as_str());
        format!("{}.{name}", module.name)
    }

    fn read_class(
        &mut self,
        module: usize,
        node: Node<'_>,
        scope: Scope,
        source: &Source<'_>,
    ) -> Scope {
        let Some(name_node) = node.child_by_field_name("name") else {
            return scope;
        };
        let mut bases = Vec::new();
        if let Some(arguments) = node.child_by_field_name("superclasses") {
            let mut cursor = arguments.walk();
            for base in arguments.named_children(&mut cursor) {
                if let Some(parts) = dotted(base, source) {
                    bases.push(parts);
                }
            }
        }
        let index = self.classes.len();
        self.classes.push(Class {
            module,
            bases,
            methods: HashMap::new(),
        });
        // Only a top-level class is reachable by name from other code.
        if scope.function.is_none() && scope.class.is_none() {
            let name = source.text_of(name_node).to_owned();
            self.modules[module].classes.insert(name, index);
        }
        Scope {
            class: Some(index),
            function: None,
        }
    }

    fn read_import(
        &mut self,
        module: usize,
        is_package: bool,
        node: Node<'_>,
        source: &Source<'_>,
    ) {
        let mut cursor = node.walk();
        if node.kind() == "import_statement" {
            for name in node.children_by_field_name("name", &mut cursor) {
                let (local, target) = if name.kind() == "aliased_import" {
                    let target = name.child_by_field_name("name").map(|n| source.text_of(n));
                    let alias = name.child_by_field_name("alias").map(|n| source.text_of(n));
                    (alias.unwrap_or(""), target.unwrap_or(""))
                } else {
                    let text = source.text_of(name);
                    let first = text.split('.').next().unwrap_or(text);
                    (first, first)
                };
                if !local.is_empty() {
                    let import = Import::Module(target.to_owned());
                    self.modules[module]
                        .imports
                        .insert(local.to_owned(), import);
                }
            }
            return;
        }
        let Some(from) = node.child_by_field_name("module_name") else {
            return;
        };
        let from = self.absolute(module, is_package, source.text_of(from));
        for name in node.children_by_field_name("name", &mut cursor) {
            let (original, local) = match name.kind() {
                "aliased_import" => {
                    let original = name.child_by_field_name("name").map(|n| source.text_of(n));
                    let alias = name.child_by_field_name("alias").map(|n| source.text_of(n));
                    (original.unwrap_or(""), alias.unwrap_or(""))
                }
                _ => (source.text_of(name), source.text_of(name)),
            };
            if !local.is_empty() {
                let import = Import::Name(from.clone(), original.to_owned());
                self.modules[module]
                    .imports
                    .insert(local.to_owned(), import);
            }
        }
    }

    /// A `from` module as an absolute name: `.core` in `pkg.store` is `pkg.core`, and `.` in
    /// the package `pkg` is `pkg`.
    fn absolute(&self, module: usize, is_package: bool, from: &str) -> String {
        let level = from.chars().take_while(|&c| c == '.').count();
        if level == 0 {
            return from.to_owned();
        }
        let mut parts: Vec<&str> = self.modules[module].name.split('.').collect();
        // A module's own name is not a package; a package's is the first level.
        let drop = if is_package { level - 1 } else { level };
        parts.truncate(parts.len().saturating_sub(drop));
        let rest = &from[level..];
        if !rest.is_empty() {
            parts.push(rest);
        }
        parts.join(".")
    }

    fn read_call(&mut self, node: Node<'_>, scope: Scope, source: &Source<'_>) {
        let Some(function) = scope.function else {
            return;
        };
        let Some(callee) = node.child_by_field_name("function") else {
            return;
        };
        let call = if callee.kind() == "attribute" {
            let object = callee.child_by_field_name("object");
            let attribute = callee.child_by_field_name("attribute");
            let (Some(object), Some(attribute)) = (object, attribute) else {
                return;
            };
            let attribute = source.text_of(attribute).to_owned();
            let object_text = source.text_of(object);
            let is_super = object.kind() == "call"
                && object
                    .child_by_field_name("function")
                    .is_some_and(|called| source.text_of(called) == "super");
            if is_super {
                Some(Call::Super(attribute))
            } else if object_text == "self" || object_text == "cls" {
                Some(Call::OwnMethod(attribute))
            } else {
                dotted(callee, source).map(Call::Dotted)
            }
        } else {
            dotted(callee, source).map(Call::Dotted)
        };
        if let Some(call) = call {
            self.functions[function].calls.push(call);
        }
    }

    fn resolve(&mut self) {
        let calls: Vec<Vec<usize>> = (0..self.functions.len())
            .map(|function| {
                let mut callees: Vec<usize> = self.functions[function]
                    .calls
                    .iter()
                    .filter_map(|call| self.resolve_call(function, call))
                    .collect();
                callees.sort_unstable();
                callees.dedup();
                callees
            })
            .collect();
        self.graph.calls = calls;
    }

    fn resolve_call(&self, function: usize, call: &Call) -> Option<usize> {
        match call {
            Call::Dotted(parts) => {
                let mut target = self.lookup(function, &parts[0])?;
                for part in &parts[1..] {
                    target = self.member(target, part)?;
                }
                match target {
                    Target::Function(callee) => Some(callee),
                    Target::Class(class) => self.method(class, "__init__", false),
                    Target::Module(_) => None,
                }
            }
            Call::OwnMethod(name) => self.method(self.own_class(function)?, name, false),
            Call::Super(name) => self.method(self.own_class(function)?, name, true),
        }
    }

    /// A bare name, seen from inside `function`: its enclosing functions' nested functions,
    /// then its module. Class bodies don't enclose methods, as in Python.
    fn lookup(&self, function: usize, name: &str) -> Option<Target> {
        let mut current = Some(function);
        for _ in 0..HOPS_MAX {
            let Some(index) = current else {
                break;
            };
            if let Some(&nested) = self.functions[index].nested.get(name) {
                return Some(Target::Function(nested));
            }
            current = self.functions[index].parent;
        }
        self.module_member(self.functions[function].module, name, false)
    }

    fn member(&self, target: Target, name: &str) -> Option<Target> {
        match target {
            Target::Module(module) => self.module_member(module, name, true),
            Target::Class(class) => self.method(class, name, false).map(Target::Function),
            Target::Function(_) => None,
        }
    }

    /// A name in a module: its functions and classes, then what it imports, followed through
    /// re-exports. As an attribute (`package.module`), a submodule too.
    fn module_member(&self, module: usize, name: &str, as_attribute: bool) -> Option<Target> {
        let (mut module, mut name) = (module, name.to_owned());
        for _ in 0..HOPS_MAX {
            let found = &self.modules[module];
            if let Some(&function) = found.functions.get(&name) {
                return Some(Target::Function(function));
            }
            if let Some(&class) = found.classes.get(&name) {
                return Some(Target::Class(class));
            }
            match found.imports.get(&name) {
                Some(Import::Module(target)) => {
                    return self
                        .module_index
                        .get(target)
                        .map(|&index| Target::Module(index));
                }
                Some(Import::Name(from, original)) => {
                    let submodule = format!("{from}.{original}");
                    if let Some(&index) = self.module_index.get(&submodule) {
                        return Some(Target::Module(index));
                    }
                    module = *self.module_index.get(from)?;
                    name.clone_from(original);
                }
                None => {
                    let submodule = format!("{}.{name}", found.name);
                    let index = self.module_index.get(&submodule).filter(|_| as_attribute);
                    return index.map(|&index| Target::Module(index));
                }
            }
        }
        None
    }

    /// The class a method (or a function nested in one) belongs to.
    fn own_class(&self, function: usize) -> Option<usize> {
        let mut current = Some(function);
        for _ in 0..HOPS_MAX {
            let index = current?;
            if let Some(class) = self.functions[index].class {
                return Some(class);
            }
            current = self.functions[index].parent;
        }
        None
    }

    /// A method by name in `class` and its bases in the project, breadth first. With
    /// `bases_only`, `class` itself is skipped, as `super()` skips it.
    fn method(&self, class: usize, name: &str, bases_only: bool) -> Option<usize> {
        let mut queue = vec![class];
        let mut searched = 0;
        while searched < queue.len() && searched < CLASSES_SEARCHED_MAX {
            let current = queue[searched];
            searched += 1;
            if !(bases_only && current == class)
                && let Some(&method) = self.classes[current].methods.get(name)
            {
                return Some(method);
            }
            let module = self.classes[current].module;
            for base in &self.classes[current].bases {
                if let Some(Target::Class(found)) = self.dotted_in_module(module, base)
                    && !queue.contains(&found)
                {
                    queue.push(found);
                }
            }
        }
        None
    }

    fn dotted_in_module(&self, module: usize, parts: &[String]) -> Option<Target> {
        let mut target = self.module_member(module, &parts[0], false)?;
        for part in &parts[1..] {
            target = self.member(target, part)?;
        }
        Some(target)
    }
}

/// The parts of a dotted name (`a`, `a.b.c`), or None for anything else.
fn dotted(node: Node<'_>, source: &Source<'_>) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = node;
    for _ in 0..HOPS_MAX {
        match current.kind() {
            "identifier" => {
                parts.push(source.text_of(current).to_owned());
                parts.reverse();
                return Some(parts);
            }
            "attribute" => {
                let attribute = current.child_by_field_name("attribute")?;
                parts.push(source.text_of(attribute).to_owned());
                current = current.child_by_field_name("object")?;
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges(files: &[(&str, &str)]) -> Vec<(String, String)> {
        let files: Vec<(String, String)> = files
            .iter()
            .map(|&(path, text)| (path.to_owned(), text.to_owned()))
            .collect();
        let graph = build(&files);
        let mut found = Vec::new();
        for (caller, callees) in graph.calls.iter().enumerate() {
            for &callee in callees {
                found.push((graph.names[caller].clone(), graph.names[callee].clone()));
            }
        }
        found.sort();
        found
    }

    fn edge(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    #[test]
    fn module_names_follow_the_layout() {
        let packages: HashSet<&str> = ["src/pkg", "src/pkg/sub", "Lib/xml"].into();
        assert_eq!(module_name("src/pkg/store.py", &packages), "pkg.store");
        assert_eq!(
            module_name("src/pkg/sub/deep.py", &packages),
            "pkg.sub.deep"
        );
        assert_eq!(module_name("src/pkg/__init__.py", &packages), "pkg");
        assert_eq!(module_name("Lib/xml/dom.py", &packages), "xml.dom");
        assert_eq!(module_name("tests/test_store.py", &packages), "test_store");
        assert_eq!(module_name("main.py", &packages), "main");
    }

    /// Calls resolve through imports, aliases, relative imports and re-exports.
    #[test]
    fn calls_resolve_across_modules() {
        let found = edges(&[
            ("src/pkg/__init__.py", "from .core import run as start\n"),
            (
                "src/pkg/core.py",
                "from . import util\nimport pkg.util as u\n\ndef run():\n    util.helper()\n    u.helper()\n",
            ),
            (
                "src/pkg/util.py",
                "from pkg import start\n\ndef helper():\n    start()\n    len([])\n",
            ),
        ]);
        assert_eq!(
            found,
            [
                edge("pkg.core.run", "pkg.util.helper"),
                edge("pkg.util.helper", "pkg.core.run"),
            ]
        );
    }

    /// Methods resolve through `self`, `super()`, bases in other modules and constructors;
    /// nested functions resolve before module functions of the same name.
    #[test]
    fn methods_and_nested_functions_resolve() {
        let found = edges(&[
            (
                "base.py",
                "class Base:\n    def __init__(self):\n        pass\n    def walk(self):\n        self.visit()\n    def visit(self):\n        pass\n",
            ),
            (
                "child.py",
                "from base import Base\n\nclass Child(Base):\n    def visit(self):\n        super().visit()\n        self.walk()\n\ndef make():\n    def helper():\n        helper()\n    Child()\n    helper()\n\ndef helper():\n    pass\n",
            ),
        ]);
        assert_eq!(
            found,
            [
                edge("base.Base.walk", "base.Base.visit"),
                edge("child.Child.visit", "base.Base.visit"),
                edge("child.Child.visit", "base.Base.walk"),
                edge("child.make", "base.Base.__init__"),
                edge("child.make", "child.make.helper"),
                edge("child.make.helper", "child.make.helper"),
            ]
        );
    }

    /// Seeded random edits of Python fixtures as one project: nothing panics, and every
    /// edge points at a function in the graph.
    #[test]
    fn fuzz_python_calls() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 12] = [
            "def ",
            "class ",
            "(",
            ")",
            ".",
            "import ",
            "from . import ",
            "self.",
            "super().",
            ":\n    ",
            "\n",
            "@",
        ];
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python");
        let mut fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|found| found == "py"))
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
                    (format!("pkg/m{index}.py"), random.mutate(fixture, &PIECES))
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
