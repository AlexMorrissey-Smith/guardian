//! TypeScript's and JavaScript's call graph, read from the source: every named function and
//! method in the build, and the calls between them that can be resolved without types.
//!
//! A call resolves when its target is named through the build's own modules:
//!
//! - `f()`: a function in an enclosing function, then in the module, then an imported name.
//! - `ns.f()`, `Class.method()`: through namespace imports and classes.
//! - `new Class()`: the class's constructor, or its base's.
//! - `this.method()`: the method in the class or its bases in the build.
//! - `super()` and `super.method()`: the constructor or method in the bases.
//!
//! Imports are ES modules (`import`, `export … from`, `export *`) and `CommonJS` `require`
//! with a relative path. `./a.js` finds `a.ts`, as TypeScript's own resolution does, and a
//! folder finds its `index`. Package names and `tsconfig` path aliases aren't followed.
//! A function is a declaration, a method, or a function bound to a name; a callback passed
//! or returned is part of the function it is written in. Calls through variables, objects
//! of functions and dynamic dispatch can't be seen; `rules/typescript.md` asks the author
//! to keep those free of recursion.

use super::syntax::{self, Dialect};
use crate::languages::tree::Source;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// How many imports and re-exports a name is followed through, and how many classes a
/// method is looked up in, before guardian gives up on it.
const HOPS_MAX: usize = 64;
const CLASSES_SEARCHED_MAX: usize = 64;
/// The extensions a module's file can have, in the order an import without one tries them.
const EXTENSIONS: [&str; 8] = [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// The graph, ready for `callgraph`'s analysis.
#[derive(Debug, Default)]
pub struct SourceGraph {
    /// Each function's qualified name: `src/store.Class.method`.
    pub names: Vec<String>,
    /// Each function's file, as given, and the 1-based line it starts on.
    pub sources: Vec<(String, usize)>,
    /// Each function's callees, by index.
    pub calls: Vec<Vec<usize>>,
}

/// A call as written, before it is resolved.
#[derive(Debug)]
enum Call {
    /// `f()`, `a.b.f()`: the dotted name of what is called.
    Dotted(Vec<String>),
    /// `new A()`, `new a.B()`.
    New(Vec<String>),
    /// `this.f()`.
    OwnMethod(String),
    /// `super.f()`, or `super()` as `constructor`.
    Super(String),
}

/// What a name refers to.
#[derive(Debug, Clone, Copy)]
enum Target {
    Function(usize),
    Class(usize),
    Module(usize),
}

/// A name another module provides.
#[derive(Debug, Clone)]
enum Import {
    /// `import * as ns from "./m"`, `const m = require("./m")`: the module, by its key.
    Module(String),
    /// `import { x } from "./m"`: the name `x` in the module.
    Name(String, String),
}

#[derive(Debug, Default)]
struct Module {
    /// The file's path without its extension: what imports name.
    key: String,
    /// What its functions' names start with: the key, or the path when two files share it.
    name: String,
    functions: HashMap<String, usize>,
    classes: HashMap<String, usize>,
    imports: HashMap<String, Import>,
    /// `export { local as exported }` and `export default local`: exported name to local.
    exports: HashMap<String, String>,
    /// `export { x } from "./m"`, `export * as ns from "./m"`.
    reexports: HashMap<String, Import>,
    /// `export * from "./m"`: the modules whose names this one passes on.
    stars: Vec<String>,
}

#[derive(Debug)]
struct Class {
    module: usize,
    name: String,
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
    for (path, text) in files {
        let key = module_key(path);
        // `index.cjs` beside `index.mjs`: both are read, and imports find the first. The
        // second is named by its whole path, so messages tell them apart.
        let name = if builder.module_index.contains_key(&key) {
            path.clone()
        } else {
            builder
                .module_index
                .insert(key.clone(), builder.modules.len());
            key.clone()
        };
        builder.modules.push(Module {
            key,
            name,
            ..Module::default()
        });
        let module = builder.modules.len() - 1;
        if let Some(tree) = syntax::parse(text, Dialect::of(path)) {
            let source = Source::new(text);
            builder.read_module(module, path, tree.root_node(), &source);
        }
    }
    builder.resolve();
    builder.graph
}

/// A file's path without its extension: `src/store.ts` is `src/store`.
fn module_key(path: &str) -> String {
    let without = EXTENSIONS
        .iter()
        .find_map(|extension| path.strip_suffix(extension))
        .unwrap_or(path);
    without.to_owned()
}

/// The key of the module a relative specifier names from `importer`, normalized: `../a.js`
/// from `src/b/c` is `src/a`. None for a package name.
fn specifier_key(importer: &str, specifier: &str) -> Option<String> {
    if !specifier.starts_with("./") && !specifier.starts_with("../") && specifier != "." {
        return None;
    }
    let mut parts: Vec<&str> = importer.split('/').collect();
    parts.pop();
    for part in specifier.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(module_key(&parts.join("/")))
}

/// The text of a string literal node, without its quotes.
fn string_text<'a>(node: Node<'_>, source: &Source<'a>) -> &'a str {
    source
        .text_of(node)
        .trim_matches(|quote| quote == '"' || quote == '\'' || quote == '`')
}

impl Builder {
    fn read_module(&mut self, module: usize, path: &str, root: Node<'_>, source: &Source<'_>) {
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
                "function_declaration" | "generator_function_declaration" => {
                    let name = node.child_by_field_name("name");
                    self.read_function(module, path, node, name, scope, source)
                }
                // A named function expression can call itself by its name:
                // `module.exports = function walk() {}`, `(function retry() {})()`.
                "function_expression" | "function" | "generator_function"
                    if node
                        .parent()
                        .is_none_or(|parent| parent.kind() != "variable_declarator") =>
                {
                    let name = node.child_by_field_name("name");
                    self.read_function(module, path, node, name, scope, source)
                }
                "method_definition" | "public_field_definition" => {
                    self.read_method(module, path, node, scope, source)
                }
                "variable_declarator" => self.read_declarator(module, path, node, scope, source),
                "class_declaration" | "abstract_class_declaration" | "class" => {
                    self.read_class(module, node, scope, source)
                }
                "import_statement" => {
                    self.read_import(module, node, source);
                    scope
                }
                "export_statement" => {
                    self.read_export(module, node, source);
                    scope
                }
                "call_expression" => {
                    self.read_call(node, scope, source);
                    scope
                }
                "new_expression" => {
                    self.read_new(node, scope, source);
                    scope
                }
                _ => scope,
            };
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
            stack.extend(children.into_iter().rev().map(|child| (child, inner)));
        }
    }

    /// Records a function named by `name_node`, and returns the scope inside it.
    fn read_function(
        &mut self,
        module: usize,
        path: &str,
        node: Node<'_>,
        name_node: Option<Node<'_>>,
        scope: Scope,
        source: &Source<'_>,
    ) -> Scope {
        let Some(name_node) = name_node else {
            return scope;
        };
        let name = source.text_of(name_node).to_owned();
        let index = self.functions.len();
        let owner = match scope.function {
            Some(parent) => self.graph.names[parent].clone(),
            None => self.modules[module].name.clone(),
        };
        self.graph.names.push(format!("{owner}.{name}"));
        self.graph
            .sources
            .push((path.to_owned(), Source::line(node)));
        match scope.function {
            Some(parent) => {
                self.functions[parent].nested.insert(name, index);
            }
            None => {
                self.modules[module].functions.insert(name, index);
            }
        }
        self.functions.push(Function {
            module,
            class: None,
            parent: scope.function,
            nested: HashMap::new(),
            calls: Vec::new(),
        });
        Scope {
            class: scope.class,
            function: Some(index),
        }
    }

    /// A method, or a field holding a function, directly in a class body. Methods of object
    /// literals aren't named functions: their calls belong to the function around them.
    fn read_method(
        &mut self,
        module: usize,
        path: &str,
        node: Node<'_>,
        scope: Scope,
        source: &Source<'_>,
    ) -> Scope {
        let in_class = node
            .parent()
            .is_some_and(|parent| parent.kind() == "class_body");
        let is_function = node.kind() == "method_definition"
            || node
                .child_by_field_name("value")
                .is_some_and(|value| is_function_value(value.kind()));
        let (Some(class), true, true) = (scope.class, in_class, is_function) else {
            return scope;
        };
        let Some(name_node) = node.child_by_field_name("name") else {
            return scope;
        };
        let name = source.text_of(name_node).to_owned();
        let index = self.functions.len();
        let owner = format!(
            "{}.{}",
            self.modules[self.classes[class].module].name, self.classes[class].name
        );
        self.graph.names.push(format!("{owner}.{name}"));
        self.graph
            .sources
            .push((path.to_owned(), Source::line(node)));
        // A getter and a setter share a name: the first one found stands for both.
        self.classes[class].methods.entry(name).or_insert(index);
        self.functions.push(Function {
            module,
            class: Some(class),
            parent: None,
            nested: HashMap::new(),
            calls: Vec::new(),
        });
        Scope {
            class: Some(class),
            function: Some(index),
        }
    }

    /// `const f = () => …` and `const f = function () {}` are functions; `const x =
    /// require("./m")` and `const { a } = require("./m")` are imports.
    fn read_declarator(
        &mut self,
        module: usize,
        path: &str,
        node: Node<'_>,
        scope: Scope,
        source: &Source<'_>,
    ) -> Scope {
        let (Some(name), Some(value)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("value"),
        ) else {
            return scope;
        };
        if value.kind() == "class" && name.kind() == "identifier" {
            // `const C = class {}`: the class's walk names it after the variable.
            return scope;
        }
        if is_function_value(value.kind()) && name.kind() == "identifier" {
            // The function's own scope starts at its value, so its calls are its own.
            return self.read_function(module, path, node, Some(name), scope, source);
        }
        if scope.function.is_none()
            && let Some(key) = self.required_module(module, value, source)
        {
            self.read_require(module, name, key, source);
        }
        scope
    }

    /// The module key of `require("./m")`.
    fn required_module(
        &self,
        module: usize,
        value: Node<'_>,
        source: &Source<'_>,
    ) -> Option<String> {
        if value.kind() != "call_expression" {
            return None;
        }
        let callee = value.child_by_field_name("function")?;
        if source.text_of(callee) != "require" {
            return None;
        }
        let arguments = value.child_by_field_name("arguments")?;
        let first = arguments.named_child(0)?;
        if first.kind() != "string" {
            return None;
        }
        specifier_key(&self.modules[module].key, string_text(first, source))
    }

    fn read_require(&mut self, module: usize, name: Node<'_>, key: String, source: &Source<'_>) {
        let imports = &mut self.modules[module].imports;
        if name.kind() == "identifier" {
            imports.insert(source.text_of(name).to_owned(), Import::Module(key));
            return;
        }
        if name.kind() != "object_pattern" {
            return;
        }
        let mut cursor = name.walk();
        for property in name.named_children(&mut cursor) {
            let (original, local) = match property.kind() {
                "shorthand_property_identifier_pattern" => {
                    (source.text_of(property), source.text_of(property))
                }
                "pair_pattern" => {
                    let key_node = property.child_by_field_name("key");
                    let value_node = property.child_by_field_name("value");
                    let (Some(key_node), Some(value_node)) = (key_node, value_node) else {
                        continue;
                    };
                    (source.text_of(key_node), source.text_of(value_node))
                }
                _ => continue,
            };
            imports.insert(
                local.to_owned(),
                Import::Name(key.clone(), original.to_owned()),
            );
        }
    }

    fn read_class(
        &mut self,
        module: usize,
        node: Node<'_>,
        scope: Scope,
        source: &Source<'_>,
    ) -> Scope {
        // A class expression takes the name it is written with, else its variable's:
        // `module.exports = class Agent {}`, `const Agent = class {}`.
        let bound = node
            .parent()
            .filter(|parent| parent.kind() == "variable_declarator");
        let variable = bound
            .and_then(|declarator| declarator.child_by_field_name("name"))
            .filter(|name| name.kind() == "identifier");
        let name = match node.child_by_field_name("name").or(variable) {
            Some(name_node) => source.text_of(name_node).to_owned(),
            None => "(class)".to_owned(),
        };
        let mut bases = Vec::new();
        let mut cursor = node.walk();
        let heritage = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "class_heritage");
        if let Some(heritage) = heritage {
            let mut inner = heritage.walk();
            let extends = heritage
                .named_children(&mut inner)
                .find(|child| child.kind() == "extends_clause");
            if let Some(base) = extends.and_then(|clause| clause.child_by_field_name("value"))
                && let Some(parts) = dotted(base, source)
            {
                bases.push(parts);
            }
        }
        let index = self.classes.len();
        self.classes.push(Class {
            module,
            name: name.clone(),
            bases,
            methods: HashMap::new(),
        });
        // Only a top-level class is reachable by name from other code; a class expression
        // only through its variable.
        let is_named = node.kind() != "class" || variable.is_some();
        if is_named && scope.function.is_none() && scope.class.is_none() {
            self.modules[module].classes.insert(name, index);
        }
        Scope {
            class: Some(index),
            function: None,
        }
    }

    fn read_import(&mut self, module: usize, node: Node<'_>, source: &Source<'_>) {
        let Some(specifier) = node.child_by_field_name("source") else {
            return;
        };
        let Some(key) = specifier_key(&self.modules[module].key, string_text(specifier, source))
        else {
            return;
        };
        let mut cursor = node.walk();
        let Some(clause) = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "import_clause")
        else {
            return;
        };
        let imports = &mut self.modules[module].imports;
        let mut inner = clause.walk();
        for part in clause.named_children(&mut inner) {
            match part.kind() {
                "identifier" => {
                    let import = Import::Name(key.clone(), "default".to_owned());
                    imports.insert(source.text_of(part).to_owned(), import);
                }
                "namespace_import" => {
                    let mut names = part.walk();
                    let local = part
                        .named_children(&mut names)
                        .find(|child| child.kind() == "identifier");
                    if let Some(local) = local {
                        imports.insert(
                            source.text_of(local).to_owned(),
                            Import::Module(key.clone()),
                        );
                    }
                }
                "named_imports" => {
                    for (original, local) in specifiers(part, "import_specifier", source) {
                        imports.insert(local, Import::Name(key.clone(), original));
                    }
                }
                _ => {}
            }
        }
    }

    fn read_export(&mut self, module: usize, node: Node<'_>, source: &Source<'_>) {
        let from = node.child_by_field_name("source").and_then(|specifier| {
            specifier_key(&self.modules[module].key, string_text(specifier, source))
        });
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        let clause = children
            .iter()
            .find(|child| child.kind() == "export_clause");
        let namespace = children
            .iter()
            .find(|child| child.kind() == "namespace_export");
        let found = &mut self.modules[module];
        match (from, clause, namespace) {
            (Some(key), Some(&clause), _) => {
                for (original, exported) in specifiers(clause, "export_specifier", source) {
                    found
                        .reexports
                        .insert(exported, Import::Name(key.clone(), original));
                }
            }
            (Some(key), None, Some(&namespace)) => {
                let mut names = namespace.walk();
                let local = namespace.named_children(&mut names).last();
                if let Some(local) = local {
                    found
                        .reexports
                        .insert(source.text_of(local).to_owned(), Import::Module(key));
                }
            }
            (Some(key), None, None) => found.stars.push(key),
            (None, Some(&clause), _) => {
                for (local, exported) in specifiers(clause, "export_specifier", source) {
                    found.exports.insert(exported, local);
                }
            }
            (None, None, _) => {
                // `export default f` and `export default function f() {}`.
                let is_default = children.is_empty()
                    || (0..node.child_count())
                        .filter_map(|index| node.child(index))
                        .any(|child| child.kind() == "default");
                if !is_default {
                    return;
                }
                let named = node
                    .child_by_field_name("declaration")
                    .and_then(|declaration| declaration.child_by_field_name("name"))
                    .or_else(|| {
                        node.child_by_field_name("value")
                            .filter(|value| value.kind() == "identifier")
                    });
                if let Some(named) = named {
                    found
                        .exports
                        .insert("default".to_owned(), source.text_of(named).to_owned());
                }
            }
        }
    }

    fn read_call(&mut self, node: Node<'_>, scope: Scope, source: &Source<'_>) {
        let Some(function) = scope.function else {
            return;
        };
        let Some(callee) = node.child_by_field_name("function") else {
            return;
        };
        let call = match callee.kind() {
            "super" => Some(Call::Super("constructor".to_owned())),
            "member_expression" => {
                let object = callee.child_by_field_name("object");
                let property = callee.child_by_field_name("property");
                let (Some(object), Some(property)) = (object, property) else {
                    return;
                };
                let property = source.text_of(property).to_owned();
                match object.kind() {
                    "this" => Some(Call::OwnMethod(property)),
                    "super" => Some(Call::Super(property)),
                    _ => dotted(callee, source).map(Call::Dotted),
                }
            }
            _ => dotted(callee, source).map(Call::Dotted),
        };
        if let Some(call) = call {
            self.functions[function].calls.push(call);
        }
    }

    fn read_new(&mut self, node: Node<'_>, scope: Scope, source: &Source<'_>) {
        let Some(function) = scope.function else {
            return;
        };
        let parts = node
            .child_by_field_name("constructor")
            .and_then(|constructor| dotted(constructor, source));
        if let Some(parts) = parts {
            self.functions[function].calls.push(Call::New(parts));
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
            Call::Dotted(parts) | Call::New(parts) => {
                let mut target = self.lookup(function, &parts[0])?;
                for part in &parts[1..] {
                    target = self.member(target, part)?;
                }
                match target {
                    Target::Function(callee) => Some(callee),
                    Target::Class(class) => self.method(class, "constructor", false),
                    Target::Module(_) => None,
                }
            }
            Call::OwnMethod(name) => self.method(self.own_class(function)?, name, false),
            Call::Super(name) => self.method(self.own_class(function)?, name, true),
        }
    }

    /// A bare name, seen from inside `function`: its enclosing functions' nested functions,
    /// then its module.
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

    fn module_of(&self, key: &str) -> Option<usize> {
        self.module_index
            .get(key)
            .or_else(|| self.module_index.get(&format!("{key}/index")))
            .copied()
    }

    /// A name in a module, followed through imports and re-exports. `exported` asks for the
    /// name as other modules import it, through `export { a as b }` and `export *`.
    fn module_member(&self, start: usize, wanted: &str, as_export: bool) -> Option<Target> {
        let mut pending = vec![(start, wanted.to_owned(), as_export)];
        let mut seen: HashSet<(usize, String, bool)> = HashSet::new();
        for _ in 0..HOPS_MAX {
            let (module, mut name, exported) = pending.pop()?;
            if !seen.insert((module, name.clone(), exported)) {
                continue;
            }
            let found = &self.modules[module];
            if exported && let Some(local) = found.exports.get(&name) {
                name.clone_from(local);
            }
            if let Some(&function) = found.functions.get(&name) {
                return Some(Target::Function(function));
            }
            if let Some(&class) = found.classes.get(&name) {
                return Some(Target::Class(class));
            }
            let import = found
                .imports
                .get(&name)
                .or_else(|| found.reexports.get(&name).filter(|_| exported));
            match import {
                Some(Import::Module(key)) => return self.module_of(key).map(Target::Module),
                Some(Import::Name(key, original)) => {
                    if let Some(next) = self.module_of(key) {
                        pending.push((next, original.clone(), true));
                    }
                }
                None if exported => {
                    for key in &found.stars {
                        if let Some(next) = self.module_of(key) {
                            pending.push((next, name.clone(), true));
                        }
                    }
                }
                None => {}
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

    /// A method by name in `class` and its bases in the build, nearest first. With
    /// `bases_only`, `class` itself is skipped, as `super` skips it.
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

fn is_function_value(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

/// The `(name, alias)` pairs of an import or export clause; the alias is the name when
/// there is none.
fn specifiers(clause: Node<'_>, kind: &str, source: &Source<'_>) -> Vec<(String, String)> {
    let mut cursor = clause.walk();
    clause
        .named_children(&mut cursor)
        .filter(|child| child.kind() == kind)
        .filter_map(|specifier| {
            let name = source.text_of(specifier.child_by_field_name("name")?);
            let name = name.trim_matches(|quote| quote == '"' || quote == '\'');
            let alias = specifier
                .child_by_field_name("alias")
                .map_or(name, |alias| source.text_of(alias));
            Some((name.to_owned(), alias.to_owned()))
        })
        .collect()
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
            "member_expression" => {
                let property = current.child_by_field_name("property")?;
                parts.push(source.text_of(property).to_owned());
                current = current.child_by_field_name("object")?;
            }
            "non_null_expression" | "parenthesized_expression" => {
                current = current.named_child(0)?;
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
    fn specifiers_resolve_relative_to_the_importer() {
        assert_eq!(
            specifier_key("src/b/c", "../a.js").as_deref(),
            Some("src/a")
        );
        assert_eq!(specifier_key("src/c", "./lib").as_deref(), Some("src/lib"));
        assert_eq!(specifier_key("c", "../../a"), None);
        assert_eq!(specifier_key("src/c", "node:fs"), None);
        assert_eq!(specifier_key("src/c", "lodash"), None);
        assert_eq!(module_key("src/a.d.ts"), "src/a.d");
    }

    /// Calls resolve through named, default, namespace and `require` imports, re-exports,
    /// `export *` and folder indexes.
    #[test]
    fn calls_resolve_across_modules() {
        let found = edges(&[
            (
                "src/index.ts",
                "export { run as start } from \"./core.js\";\nexport * from \"./util\";\n",
            ),
            (
                "src/core.ts",
                "import helper, * as u from \"./util.js\";\nexport function run(): void {\n  u.twice();\n  helper();\n}\n",
            ),
            (
                "src/util.ts",
                "import { start } from \"./index.js\";\nexport function twice(): void {\n  start();\n  Math.max(1, 2);\n}\nconst help = (): void => twice();\nexport default help;\n",
            ),
            ("src/legacy.mjs", "export function go() {\n  go();\n}\n"),
            (
                "src/legacy.js",
                "const { twice } = require(\"./util\");\nconst all = require(\".\");\nfunction go() {\n  twice();\n  all.start();\n}\n",
            ),
        ]);
        assert_eq!(
            found,
            [
                edge("src/core.run", "src/util.help"),
                edge("src/core.run", "src/util.twice"),
                edge("src/legacy.go", "src/legacy.go"),
                edge("src/legacy.js.go", "src/core.run"),
                edge("src/legacy.js.go", "src/util.twice"),
                edge("src/util.help", "src/util.twice"),
                edge("src/util.twice", "src/core.run"),
            ]
        );
    }

    /// Methods resolve through `this`, `super`, bases in other modules and constructors;
    /// nested functions resolve before module functions of the same name.
    #[test]
    fn methods_and_nested_functions_resolve() {
        let found = edges(&[
            (
                "base.ts",
                "export class Base {\n  constructor() {}\n  walk(): void { this.visit(); }\n  visit(): void {}\n}\n",
            ),
            (
                "agent.js",
                "exports.walk = function walk() { walk(); };\nmodule.exports = class Agent {\n  create() { this.drain(); }\n  #drain() {}\n  drain() { this.create(); }\n};\nconst Pool = class {\n  constructor() { new Pool(); }\n};\n",
            ),
            (
                "child.ts",
                "import * as b from \"./base\";\nclass Child extends b.Base {\n  constructor() { super(); }\n  visit = (): void => { super.visit(); this.walk(); };\n}\nfunction make(): void {\n  function helper(): void { helper(); }\n  new Child();\n  helper();\n  [1].forEach(() => make());\n}\nfunction helper(): void {}\n",
            ),
        ]);
        assert_eq!(
            found,
            [
                edge("agent.Agent.create", "agent.Agent.drain"),
                edge("agent.Agent.drain", "agent.Agent.create"),
                edge("agent.Pool.constructor", "agent.Pool.constructor"),
                edge("agent.walk", "agent.walk"),
                edge("base.Base.walk", "base.Base.visit"),
                edge("child.Child.constructor", "base.Base.constructor"),
                edge("child.Child.visit", "base.Base.visit"),
                edge("child.Child.visit", "base.Base.walk"),
                edge("child.make", "child.Child.constructor"),
                edge("child.make", "child.make"),
                edge("child.make", "child.make.helper"),
                edge("child.make.helper", "child.make.helper"),
            ]
        );
    }

    /// Seeded random edits of the TypeScript fixtures as one build: nothing panics, and
    /// every edge points at a function in the graph.
    #[test]
    fn fuzz_typescript_calls() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const PIECES: [&str; 14] = [
            "function ",
            "class ",
            "(",
            ")",
            "{",
            "}",
            ".",
            "import * as m from \"./m1\";\n",
            "export * from \"./m2\";\n",
            "this.",
            "super.",
            "new ",
            "=> ",
            "\n",
        ];
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript");
        let mut fixtures: Vec<String> = std::fs::read_dir(&directory)
            .expect("the fixtures exist")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|found| found == "ts" || found == "tsx" || found == "js")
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
                    (format!("m{index}.ts"), random.mutate(fixture, &PIECES))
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
