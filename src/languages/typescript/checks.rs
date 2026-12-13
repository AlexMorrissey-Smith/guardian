//! The rule and suggestion checks for TypeScript and JavaScript, from one walk of
//! tree-sitter-typescript's tree. Each node kind a check cares about is handled as the walk
//! reaches it; what needs the whole file (function lengths, assertion density, recursion,
//! error classes nothing throws, timers nothing clears) is judged at the end.

use super::signature::{self, Context};
use super::syntax::Source;
use crate::finding::Finding;
use crate::languages::Comment;
use crate::registry::Limits;
use tree_sitter::Node;

/// S9: words that are abbreviations of a clearer word.
const ABBREVIATIONS: [&str; 16] = [
    "idx", "cnt", "src", "dst", "dest", "buf", "tmp", "val", "num", "arr", "res", "ret", "msg",
    "ptr", "ctx", "cfg",
];
/// R8: `Object` and `Reflect` methods that change an object's shape or prototype.
const SHAPE_CHANGERS: [&str; 7] = [
    "Object.setPrototypeOf",
    "Object.defineProperty",
    "Object.defineProperties",
    "Reflect.setPrototypeOf",
    "Reflect.defineProperty",
    "Reflect.deleteProperty",
    "Reflect.set",
];
/// R8: built-in objects nobody's code should add to or replace parts of.
const BUILT_INS: [&str; 14] = [
    "Object",
    "Array",
    "String",
    "Number",
    "Boolean",
    "Function",
    "Promise",
    "Math",
    "JSON",
    "Date",
    "RegExp",
    "globalThis",
    "window",
    "console",
];
/// R6: constructors of collections that grow.
const MUTABLE_CONSTRUCTORS: [&str; 6] = ["Map", "Set", "WeakMap", "WeakSet", "Array", "Object"];
/// S13: `console` methods that print.
const PRINTERS: [&str; 8] = [
    "log", "info", "warn", "error", "debug", "trace", "dir", "table",
];
/// Directives that silence a linter, which must name their rules and carry an exception.
const LINT_DIRECTIVES: [&str; 2] = ["eslint-disable", "oxlint-disable"];

/// A function or method, as the walk found it.
#[derive(Debug)]
struct Function<'a> {
    /// `name`, or `Class.name` for a method.
    name: String,
    /// The bare name calls use.
    short_name: &'a str,
    /// Whether a bare `f()` can reach it: a declaration or a variable, not an object's
    /// property.
    is_bound_to_name: bool,
    /// The class it is a method of, by index into `classes`.
    class: Option<usize>,
    line_first: usize,
    line_last: usize,
    is_test: bool,
    is_constructor: bool,
    assertion_count: usize,
    /// Calls by name: `f()` is (`f`, false), `this.f()` is (`f`, true).
    calls: Vec<(&'a str, bool)>,
    /// Whether a statement before this point changed a field of `this`, for S18.
    this_state: ThisState,
}

/// Where a function stands for S18: a `throw` after a change to `this` is reported once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThisState {
    Unchanged,
    Changed,
    Reported,
}

#[derive(Debug)]
struct Class<'a> {
    name: &'a str,
    is_exported: bool,
}

/// What a byte range of the file is inside: a function or a class, by index.
#[derive(Debug, Clone, Copy)]
enum Scope {
    Function(usize),
    Class(usize),
}

/// An object literal whose values are all functions, if its names resolve to functions.
#[derive(Debug)]
struct DispatchCandidate<'a> {
    /// The object's first byte, which identifies it.
    start: usize,
    line: usize,
    column: usize,
    names: Vec<&'a str>,
}

/// A module-level declaration of an object that may be a dispatch table: R6 unless it is.
#[derive(Debug)]
struct PendingState {
    /// The object's first byte.
    start: usize,
    line: usize,
    column: usize,
    message: String,
}

pub struct Checker<'a, 'r> {
    source: &'r Source<'a>,
    imported: Vec<&'a str>,
    limits: &'r Limits,
    is_test_file: bool,
    is_javascript: bool,
    pub comments: Vec<Comment<'a>>,
    pub findings: Vec<Finding>,
    functions: Vec<Function<'a>>,
    classes: Vec<Class<'a>>,
    /// The scopes around the node being visited, innermost last, with the byte each ends at.
    scopes: Vec<(Scope, usize)>,
    /// Assertions in non-test code outside any function.
    module_assertion_count: usize,
    /// Error classes this file defines, with their lines, for S17.
    error_classes: Vec<(&'a str, usize)>,
    /// The classes this file constructs or throws.
    produced: Vec<&'a str>,
    /// `setInterval` calls, for R2, and whether the file calls `clearInterval`.
    intervals: Vec<(usize, usize)>,
    clears_intervals: bool,
    dispatch_candidates: Vec<DispatchCandidate<'a>>,
    pending_state: Vec<PendingState>,
    /// Names already reported for S9 and S10, so each is reported once.
    named: Vec<&'a str>,
}

impl<'a, 'r> Checker<'a, 'r> {
    pub fn new(
        source: &'r Source<'a>,
        imported: Vec<&'a str>,
        limits: &'r Limits,
        is_test_file: bool,
        is_javascript: bool,
    ) -> Checker<'a, 'r> {
        Checker {
            source,
            imported,
            limits,
            is_test_file,
            is_javascript,
            comments: Vec::new(),
            findings: Vec::new(),
            functions: Vec::new(),
            classes: Vec::new(),
            scopes: Vec::new(),
            module_assertion_count: 0,
            error_classes: Vec::new(),
            produced: Vec::new(),
            intervals: Vec::new(),
            clears_intervals: false,
            dispatch_candidates: Vec::new(),
            pending_state: Vec::new(),
            named: Vec::new(),
        }
    }

    /// Visits every node once, in document order, with an explicit stack (R1).
    pub fn walk(&mut self, root: Node<'_>) {
        let mut stack = vec![root];
        for _ in 0..=root.descendant_count() {
            let Some(node) = stack.pop() else {
                break;
            };
            while self
                .scopes
                .last()
                .is_some_and(|&(_, end)| end <= node.start_byte())
            {
                self.scopes.pop();
            }
            self.visit(node);
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
        assert!(stack.is_empty(), "the walk visits every node");
    }

    fn visit(&mut self, node: Node<'_>) {
        match node.kind() {
            "comment" => self.comments.push(Comment {
                line: Source::line(node),
                column: self.source.column(node),
                text: self.source.text_of(node),
            }),
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "method_definition" => self.enter_function(node),
            "class_declaration" | "abstract_class_declaration" | "class" => self.enter_class(node),
            "call_expression" => self.check_call(node),
            "new_expression" => self.check_new(node),
            "while_statement" | "do_statement" => self.check_while(node),
            "for_statement" => self.check_for(node),
            "variable_declaration" => self.check_var(node),
            "lexical_declaration" => self.check_module_declaration(node),
            "catch_clause" => self.check_catch(node),
            "throw_statement" => self.check_throw(node),
            "with_statement" => {
                let message = "`with` hides which names it binds; name the object".to_owned();
                self.report("R8", node, message);
            }
            "debugger_statement" => {
                self.report("R20", node, "`debugger` statement left in".to_owned());
            }
            "predefined_type" if self.source.text_of(node) == "any" => self.check_any(node),
            "as_expression" => self.check_cast(node),
            "type_assertion" => self.check_type_assertion(node),
            "non_null_expression" => self.check_non_null(node),
            "unary_expression" => self.check_not(node),
            "if_statement" => self.check_if_chain(node),
            "object" => self.check_dispatch(node),
            "assignment_expression" | "augmented_assignment_expression" => {
                self.check_assignment(node);
            }
            "update_expression" => self.note_this_change(node.child_by_field_name("argument")),
            "variable_declarator" | "public_field_definition" => self.check_declared_name(node),
            _ => {}
        }
    }

    fn report(&mut self, id: &'static str, node: Node<'_>, message: String) {
        let column = self.source.column(node);
        self.findings
            .push(Finding::at(id, Source::line(node), column, message));
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.text_of(node)
    }

    fn current_function(&self) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|&(scope, _)| match scope {
                Scope::Function(index) => Some(index),
                Scope::Class(_) => None,
            })
    }

    fn current_class(&self) -> Option<usize> {
        match self.scopes.last() {
            Some(&(Scope::Class(index), _)) => Some(index),
            _ => None,
        }
    }

    /// Test code: a test file, or anything inside a test function.
    fn in_test_code(&self) -> bool {
        self.is_test_file
            || self
                .current_function()
                .is_some_and(|index| self.functions[index].is_test)
    }

    /// Inside `main`, which may print.
    fn in_main(&self) -> bool {
        self.scopes.iter().any(|&(scope, _)| match scope {
            Scope::Function(index) => self.functions[index].short_name == "main",
            Scope::Class(_) => false,
        })
    }

    fn enter_class(&mut self, node: Node<'_>) {
        let name = node
            .child_by_field_name("name")
            .map_or("<anonymous>", |name| self.text(name));
        let is_exported = node
            .parent()
            .is_some_and(|parent| parent.kind() == "export_statement");
        let extends = heritage(node).map(|base| self.text(base));
        let is_error = name.ends_with("Error")
            && extends.is_some_and(|base| base.ends_with("Error") || base.ends_with("Exception"));
        if is_error && !self.in_test_code() {
            self.error_classes.push((name, Source::line(node)));
        }
        self.classes.push(Class { name, is_exported });
        let index = self.classes.len() - 1;
        self.scopes.push((Scope::Class(index), node.end_byte()));
    }

    /// A function, if it has a name: a declaration, a method, or a function value bound to
    /// a variable, field or key. A function passed or returned is a callback, part of the
    /// function around it.
    fn enter_function(&mut self, node: Node<'_>) {
        let Some((name_node, short_name)) = self.function_name(node) else {
            return;
        };
        let class = if node.kind() == "method_definition" {
            self.current_class()
        } else {
            None
        };
        let name = match class {
            Some(index) => format!("{}.{short_name}", self.classes[index].name),
            None => short_name.to_owned(),
        };
        let is_constructor = class.is_some() && short_name == "constructor";
        self.functions.push(Function {
            name,
            short_name,
            is_bound_to_name: name_node.kind() == "identifier",
            class,
            line_first: Source::line(node),
            line_last: Source::line_last(node),
            is_test: self.in_test_code(),
            is_constructor,
            assertion_count: 0,
            calls: Vec::new(),
            this_state: ThisState::Unchanged,
        });
        let index = self.functions.len() - 1;
        if name_node.kind() != "property_identifier" || class.is_none() {
            self.check_name(short_name, name_node);
        }
        self.scopes.push((Scope::Function(index), node.end_byte()));
        self.check_signature(node, index);
    }

    /// The node naming a function, and the name.
    fn function_name<'t>(&self, node: Node<'t>) -> Option<(Node<'t>, &'a str)> {
        if let Some(name) = node.child_by_field_name("name") {
            return Some((name, self.text(name)));
        }
        let parent = node.parent()?;
        let name = match parent.kind() {
            "variable_declarator" | "public_field_definition" => {
                parent.child_by_field_name("name")?
            }
            "pair" => parent.child_by_field_name("key")?,
            "assignment_expression" => {
                let left = parent.child_by_field_name("left")?;
                left.child_by_field_name("property").unwrap_or(left)
            }
            _ => return None,
        };
        Some((name, self.text(name)))
    }

    /// Whether a function's own declaration is exported: `export function f`,
    /// `export const f = () => ...`, or a public method of an exported class.
    fn is_exported(&self, node: Node<'_>, index: usize) -> bool {
        if let Some(class) = self.functions[index].class {
            let is_private = node
                .child_by_field_name("name")
                .is_some_and(|name| name.kind() == "private_property_identifier")
                || has_child(node, "accessibility_modifier", |modifier| {
                    self.text(modifier) != "public"
                });
            return self.classes[class].is_exported && !is_private;
        }
        let declaration = match node.parent() {
            // `export const f = () => ...`: the declaration is the `const` around the
            // declarator.
            Some(parent) if parent.kind() == "variable_declarator" => parent.parent(),
            Some(_) => Some(node),
            None => None,
        };
        declaration
            .and_then(|declaration| declaration.parent())
            .is_some_and(|parent| parent.kind() == "export_statement")
    }

    /// R16, R15, S7, S11 and S9 on a function's parameters and return type.
    fn check_signature(&mut self, node: Node<'_>, index: usize) {
        let parameters = signature::read(node, self.source);
        for parameter in &parameters {
            if parameter.node.kind() == "identifier" {
                self.check_name(parameter.name, parameter.node);
            }
        }
        if self.functions[index].is_test {
            return;
        }
        let is_setter = has_child(node, "set", |_| true);
        let context = Context {
            is_exported: self.is_exported(node, index),
            is_javascript: self.is_javascript,
            returns_nothing: self.functions[index].is_constructor || is_setter,
        };
        let has_return_type = node.child_by_field_name("return_type").is_some();
        let messages = signature::problems(
            &self.functions[index].name,
            &parameters,
            has_return_type,
            context,
        );
        for (id, message) in messages {
            self.report(id, node, message);
        }
    }

    /// S9 and S10 on a name a declaration introduces, once per name per file.
    fn check_name(&mut self, name: &'a str, node: Node<'_>) {
        if self.named.contains(&name) {
            return;
        }
        self.named.push(name);
        let words = words(name);
        if let Some(word) = words
            .iter()
            .find(|word| ABBREVIATIONS.contains(&word.as_str()))
        {
            let message = format!("`{name}`: `{word}` is an abbreviation; write the word out");
            self.report("S9", node, message);
        }
        let is_bound_first = words.len() > 1 && ["max", "min"].contains(&words[0].as_str());
        if is_bound_first {
            let message = format!("`{name}`: put `{}` last", words[0]);
            self.report("S10", node, message);
        }
    }

    fn check_declared_name(&mut self, node: Node<'_>) {
        if let Some(name) = node.child_by_field_name("name")
            && ["identifier", "property_identifier"].contains(&name.kind())
        {
            self.check_name(self.text(name), name);
        }
    }

    fn check_call(&mut self, node: Node<'_>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        let arguments = node.child_by_field_name("arguments");
        let first = arguments.and_then(|arguments| arguments.named_child(0));
        self.note_call(function);
        if function.kind() == "import" {
            if first.is_some_and(|argument| !is_literal_string(argument)) {
                self.report(
                    "R8",
                    node,
                    "`import()` with a computed path; import it".to_owned(),
                );
            }
            return;
        }
        let name = match function.kind() {
            "identifier" | "member_expression" => self.text(function),
            _ => return,
        };
        self.check_assertion(node, name, first);
        self.check_reflection_call(node, name, first);
        self.check_timer(node, name, first);
        self.check_print(node, name);
        self.check_silenced_promise(node, function, first);
    }

    /// Records `f()` and `this.f()` for the recursion check.
    fn note_call(&mut self, function: Node<'_>) {
        let Some(index) = self.current_function() else {
            return;
        };
        let call = match function.kind() {
            "identifier" => Some((self.text(function), false)),
            "member_expression" => {
                let object = function.child_by_field_name("object");
                let property = function.child_by_field_name("property");
                match (object, property) {
                    (Some(object), Some(property)) if object.kind() == "this" => {
                        Some((self.text(property), true))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(call) = call {
            self.functions[index].calls.push(call);
        }
    }

    /// R5, R12: assertions, and assertions that can't fail.
    fn check_assertion(&mut self, node: Node<'_>, name: &str, first: Option<Node<'_>>) {
        if name == "console.assert" {
            let message = "`console.assert` only logs; use `assert` from `node:assert`".to_owned();
            self.report("R5", node, message);
            return;
        }
        let is_assertion =
            ["assert", "invariant", "assert.ok"].contains(&name) || name.starts_with("assert.");
        if !is_assertion {
            return;
        }
        let checks_truth = ["assert", "invariant", "assert.ok"].contains(&name);
        if let Some(condition) = first.filter(|_| checks_truth) {
            if self.operator(condition) == Some("&&") {
                let message = "split `assert(a && b)` into one assertion per condition".to_owned();
                self.report("R12", node, message);
            }
            if let Some(reason) = self.tautology(condition) {
                self.report("R5", node, format!("assertion checks nothing: {reason}"));
                return;
            }
        }
        if self.in_test_code() {
            return;
        }
        match self.current_function() {
            Some(index) => self.functions[index].assertion_count += 1,
            None => self.module_assertion_count += 1,
        }
    }

    /// A binary expression's operator.
    fn operator(&self, node: Node<'_>) -> Option<&'a str> {
        (node.kind() == "binary_expression")
            .then(|| node.child_by_field_name("operator"))
            .flatten()
            .map(|operator| self.text(operator))
    }

    /// Why an assertion can't fail, if it can't.
    fn tautology(&self, condition: Node<'_>) -> Option<&'static str> {
        let text = self.text(condition);
        match condition.kind() {
            "true" => Some("`true` is always true"),
            "number" if text != "0" => Some("a nonzero number is always true"),
            "string" | "template_string" if text.len() > 2 => Some("a string is always true"),
            "binary_expression" => {
                let left = condition.child_by_field_name("left")?;
                let right = condition.child_by_field_name("right")?;
                let operator = self.operator(condition)?;
                let same_sides = self.text(left) == self.text(right);
                if same_sides && ["===", "==", "<=", ">="].contains(&operator) {
                    return Some("both sides are the same");
                }
                if operator == "||" && right.kind() == "true" {
                    return Some("`|| true` is always true");
                }
                let is_length = self.text(left).ends_with(".length");
                (is_length && operator == ">=" && self.text(right) == "0")
                    .then_some("a length is never negative")
            }
            _ => None,
        }
    }

    /// R8: code and module paths chosen at run time, and changes to an object's shape.
    fn check_reflection_call(&mut self, node: Node<'_>, name: &str, first: Option<Node<'_>>) {
        let message = match name {
            "eval" | "Function" => Some(format!("`{name}` runs code built at run time")),
            "require" if first.is_some_and(|argument| !is_literal_string(argument)) => {
                Some("`require` with a computed path; require it by name".to_owned())
            }
            _ if SHAPE_CHANGERS.contains(&name) => {
                let in_constructor = self
                    .current_function()
                    .is_some_and(|index| self.functions[index].is_constructor);
                let defines =
                    name.ends_with("defineProperty") || name.ends_with("defineProperties");
                (!(defines && in_constructor))
                    .then(|| format!("`{name}` changes an object's shape at run time"))
            }
            _ => None,
        };
        if let Some(message) = message {
            self.report("R8", node, message);
        }
    }

    /// R2: `setInterval` that nothing clears; R8: a timer given a string of code.
    fn check_timer(&mut self, node: Node<'_>, name: &str, first: Option<Node<'_>>) {
        let bare = name.rsplit('.').next().unwrap_or(name);
        match bare {
            "clearInterval" => self.clears_intervals = true,
            "setInterval" | "setTimeout" => {
                if first.is_some_and(is_literal_string) {
                    let message = format!("`{bare}` with a string runs code built at run time");
                    self.report("R8", node, message);
                }
                if bare == "setInterval" {
                    self.intervals
                        .push((Source::line(node), self.source.column(node)));
                }
            }
            _ => {}
        }
    }

    /// S13: printing outside tests and `main`.
    fn check_print(&mut self, node: Node<'_>, name: &str) {
        let Some(method) = name.strip_prefix("console.") else {
            return;
        };
        if PRINTERS.contains(&method) && !self.in_test_code() && !self.in_main() {
            let message = format!("`{name}` prints; return the value or log through the caller");
            self.report("S13", node, message);
        }
    }

    /// R7: `.catch(() => {})`, which drops the rejection.
    fn check_silenced_promise(
        &mut self,
        node: Node<'_>,
        function: Node<'_>,
        first: Option<Node<'_>>,
    ) {
        let is_catch = function
            .child_by_field_name("property")
            .is_some_and(|property| self.text(property) == "catch");
        let Some(handler) = first.filter(|_| is_catch) else {
            return;
        };
        if is_empty_function(handler, self.source) {
            let message = "`.catch` with an empty handler drops the error; handle it".to_owned();
            self.report("R7", node, message);
        }
    }

    fn check_new(&mut self, node: Node<'_>) {
        let Some(constructor) = node.child_by_field_name("constructor") else {
            return;
        };
        let name = self.text(constructor);
        self.produced.push(name.rsplit('.').next().unwrap_or(name));
        match name {
            "Function" => {
                self.report(
                    "R8",
                    node,
                    "`new Function` runs code built at run time".to_owned(),
                );
            }
            "Proxy" => {
                let message = "a `Proxy` intercepts every access; write the methods".to_owned();
                self.report("R8", node, message);
            }
            _ => {}
        }
    }

    fn check_while(&mut self, node: Node<'_>) {
        let Some(condition) = node.child_by_field_name("condition") else {
            return;
        };
        let inner = if condition.kind() == "parenthesized_expression" {
            condition.named_child(0).unwrap_or(condition)
        } else {
            condition
        };
        if inner.kind() == "true" || self.text(inner) == "1" {
            let keyword = if node.kind() == "do_statement" {
                "do ... while"
            } else {
                "while"
            };
            let message = format!(
                "`{keyword} ({})` never ends; loop to a limit",
                self.text(inner)
            );
            self.report("R2", node, message);
        }
    }

    fn check_for(&mut self, node: Node<'_>) {
        let is_endless = node
            .child_by_field_name("condition")
            .is_none_or(|condition| condition.kind() == "empty_statement");
        if is_endless {
            let message = "a `for` with no condition never ends; loop to a limit".to_owned();
            self.report("R2", node, message);
        }
    }

    fn check_var(&mut self, node: Node<'_>) {
        let message = "`var` is scoped to the whole function; use `const`, or `let`".to_owned();
        self.report("R6", node, message);
    }

    /// R6: a module-level `let`, or a `const` holding a collection anything can change.
    fn check_module_declaration(&mut self, node: Node<'_>) {
        let parent = node.parent();
        let at_module_level = parent.is_some_and(|parent| {
            parent.kind() == "program"
                || (parent.kind() == "export_statement"
                    && parent
                        .parent()
                        .is_some_and(|grandparent| grandparent.kind() == "program"))
        });
        if !at_module_level || self.is_test_file {
            return;
        }
        let is_let = node
            .child(0)
            .is_some_and(|keyword| self.text(keyword) == "let");
        let mut cursor = node.walk();
        let declarators: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "variable_declarator")
            .collect();
        for declarator in declarators {
            let name = declarator
                .child_by_field_name("name")
                .map_or("", |name| self.text(name));
            if is_let {
                let message = format!("module-level `let {name}` is shared mutable state");
                self.report("R6", declarator, message);
                continue;
            }
            if !self.is_mutable_value(declarator) {
                continue;
            }
            let fix = if self.is_javascript {
                "freeze it with `Object.freeze`"
            } else {
                "make it `as const`, frozen or readonly"
            };
            let message = format!("module-level `{name}` can be changed by anyone; {fix}");
            let value = declarator.child_by_field_name("value");
            match value.filter(|value| value.kind() == "object" && is_function_object(*value)) {
                // A dispatch table is R9's; which it is, the end of the file tells.
                Some(object) => self.pending_state.push(PendingState {
                    start: object.start_byte(),
                    line: Source::line(declarator),
                    column: self.source.column(declarator),
                    message,
                }),
                None => self.report("R6", declarator, message),
            }
        }
    }

    /// An array, an object of data, or a new collection, with no readonly type.
    fn is_mutable_value(&self, declarator: Node<'_>) -> bool {
        let Some(value) = declarator.child_by_field_name("value") else {
            return false;
        };
        let is_readonly = declarator
            .child_by_field_name("type")
            .is_some_and(|annotation| {
                let type_text = self.text(annotation).trim_start_matches(':').trim_start();
                type_text.starts_with("readonly ") || type_text.starts_with("Readonly")
            });
        if is_readonly {
            return false;
        }
        match value.kind() {
            "array" | "object" => true,
            "new_expression" => value
                .child_by_field_name("constructor")
                .is_some_and(|constructor| MUTABLE_CONSTRUCTORS.contains(&self.text(constructor))),
            _ => false,
        }
    }

    /// R7 for an empty `catch`; S16 for one that handles every error the same way.
    fn check_catch(&mut self, node: Node<'_>) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        if is_empty_block(body) {
            let message = "the `catch` drops the error; handle it".to_owned();
            self.report("R7", node, message);
            return;
        }
        let narrows = contains(body, |inner| {
            inner.kind() == "throw_statement"
                || (inner.kind() == "binary_expression"
                    && self.operator(inner) == Some("instanceof"))
        });
        if node.child_by_field_name("parameter").is_some() && !narrows && !self.in_test_code() {
            let message = "the `catch` handles every error, new ones silently; narrow it and rethrow the rest";
            self.report("S16", node, message.to_owned());
        }
    }

    fn check_throw(&mut self, node: Node<'_>) {
        if let Some(thrown) = node.named_child(0) {
            let is_not_error =
                ["string", "template_string", "number", "object", "array"].contains(&thrown.kind());
            if is_not_error {
                let message =
                    "throw an `Error`, which carries a stack, not a plain value".to_owned();
                self.report("R7", node, message);
            }
        }
        let Some(index) = self.current_function() else {
            return;
        };
        let function = &mut self.functions[index];
        let is_exempt = function.is_test || function.is_constructor;
        if function.this_state == ThisState::Changed && !is_exempt {
            function.this_state = ThisState::Reported;
            let message = "`throw` after changing `this`; do the work that can fail first";
            self.report("S18", node, message.to_owned());
        }
    }

    fn check_any(&mut self, node: Node<'_>) {
        if !self.in_test_code() {
            let message = "`any` turns type checking off; use `unknown` and check it".to_owned();
            self.report("R9", node, message);
        }
    }

    /// R9 for `as unknown as T`, R16 for any other cast but `as const`.
    fn check_cast(&mut self, node: Node<'_>) {
        let Some(target) = node.named_child(1) else {
            return;
        };
        let target_text = self.text(target);
        if ["const", "unknown", "any"].contains(&target_text) {
            return;
        }
        let through_unknown = node.named_child(0).is_some_and(|inner| {
            inner.kind() == "as_expression"
                && inner
                    .named_child(1)
                    .is_some_and(|inner_target| self.text(inner_target) == "unknown")
        });
        if through_unknown {
            let message = format!("`as unknown as {target_text}` forces the type; check it");
            self.report("R9", node, message);
        } else if !self.in_test_code() {
            let message = format!("`as {target_text}` is a cast; narrow with a check");
            self.report("R16", node, message);
        }
    }

    fn check_type_assertion(&mut self, node: Node<'_>) {
        if !self.in_test_code() {
            let message = "`<T>value` is a cast; narrow with a check".to_owned();
            self.report("R16", node, message);
        }
    }

    fn check_non_null(&mut self, node: Node<'_>) {
        if !self.in_test_code() {
            let message = "`!` asserts non-null without checking; check for null".to_owned();
            self.report("R9", node, message);
        }
    }

    /// S3: `!(...)`, except around `instanceof` and `in`, which have no positive form.
    fn check_not(&mut self, node: Node<'_>) {
        let is_not = node
            .child_by_field_name("operator")
            .is_some_and(|operator| self.text(operator) == "!");
        let Some(argument) = node.child_by_field_name("argument") else {
            return;
        };
        if !is_not || argument.kind() != "parenthesized_expression" {
            return;
        }
        let inner = argument.named_child(0);
        let has_no_positive_form =
            inner.is_some_and(|inner| matches!(self.operator(inner), Some("instanceof" | "in")));
        if !has_no_positive_form {
            let message = "negated condition `!(...)`; state it positively".to_owned();
            self.report("S3", node, message);
        }
    }

    fn check_if_chain(&mut self, node: Node<'_>) {
        let is_head = node
            .parent()
            .is_none_or(|parent| parent.kind() != "else_clause");
        if !is_head {
            return;
        }
        let mut branch_count = 1;
        let mut current = node;
        // Each step follows one `else if`, so the chain's length bounds the loop.
        for _ in 0..node.descendant_count() {
            let next = current
                .child_by_field_name("alternative")
                .and_then(|alternative| alternative.named_child(0))
                .filter(|next| next.kind() == "if_statement");
            let Some(next) = next else {
                break;
            };
            branch_count += 1;
            current = next;
        }
        if branch_count >= 3 {
            let message =
                format!("`if`/`else if` chain of {branch_count} branches; consider a `switch`");
            self.report("S4", node, message);
        }
    }

    /// R9: an object of functions stored as a table. Function values are certain now; names
    /// are checked at the end, once every function in the file is known.
    fn check_dispatch(&mut self, node: Node<'_>) {
        // A table is kept, to be looked up later. An object passed or returned is a set of
        // callbacks or an API namespace, called in plain sight.
        let is_stored = node.parent().is_some_and(|parent| {
            [
                "variable_declarator",
                "public_field_definition",
                "assignment_expression",
            ]
            .contains(&parent.kind())
        });
        if self.in_test_code() || !is_stored || !is_function_object(node) {
            return;
        }
        let mut cursor = node.walk();
        let names = node
            .named_children(&mut cursor)
            .filter_map(|member| match member.kind() {
                "pair" => member
                    .child_by_field_name("value")
                    .filter(|value| value.kind() == "identifier"),
                "shorthand_property_identifier" => Some(member),
                _ => None,
            })
            .map(|value| self.text(value))
            .collect();
        self.dispatch_candidates.push(DispatchCandidate {
            start: node.start_byte(),
            line: Source::line(node),
            column: self.source.column(node),
            names,
        });
    }

    fn check_assignment(&mut self, node: Node<'_>) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        if left.kind() != "member_expression" {
            return;
        }
        self.note_this_change(Some(left));
        let Some(object) = left.child_by_field_name("object") else {
            return;
        };
        let property = left
            .child_by_field_name("property")
            .map_or("", |property| self.text(property));
        let object_text = self.text(object);
        let message = if property == "__proto__" || property == "prototype" {
            Some(format!(
                "assigning to `{}` changes a prototype",
                self.text(left)
            ))
        } else if object_text.ends_with(".prototype") {
            Some(format!(
                "assigning to `{}` patches a prototype",
                self.text(left)
            ))
        } else if object.kind() == "identifier"
            && (self.imported.contains(&object_text) || BUILT_INS.contains(&object_text))
            && !self.in_test_code()
        {
            Some(format!(
                "assigning to `{}` patches another module; pass it in instead",
                self.text(left)
            ))
        } else {
            None
        };
        if let Some(message) = message {
            self.report("R8", node, message);
        }
    }

    /// Notes a change to a field of `this`, for S18.
    fn note_this_change(&mut self, target: Option<Node<'_>>) {
        let changes_this = target.is_some_and(|target| {
            target.kind() == "member_expression"
                && target
                    .child_by_field_name("object")
                    .is_some_and(|object| object.kind() == "this")
        });
        if changes_this
            && let Some(index) = self.current_function()
            && self.functions[index].this_state == ThisState::Unchanged
        {
            self.functions[index].this_state = ThisState::Changed;
        }
    }

    /// The judgments that need the whole file.
    pub fn finish(&mut self) {
        self.check_functions();
        self.check_recursion();
        self.check_unproduced_errors();
        self.check_dispatch_candidates();
        self.check_intervals();
    }

    /// R4, S1 and S2 per function, and R5's density for the file.
    fn check_functions(&mut self) {
        let maximum = usize::try_from(self.limits.function_lines_max).expect("a u32 fits");
        let near = usize::try_from(self.limits.function_lines_near).expect("a u32 fits");
        let trivial = usize::try_from(self.limits.function_lines_trivial).expect("a u32 fits");
        let mut counted = 0;
        let mut assertions = self.module_assertion_count;
        let mut found = Vec::new();
        for function in &self.functions {
            let line_count = function.line_last - function.line_first + 1;
            let name = &function.name;
            let at = |id, message| Finding::at(id, function.line_first, 1, message);
            if line_count > maximum {
                let message = format!("`{name}` is {line_count} lines; the limit is {maximum}");
                found.push(at("R4", message));
            } else if line_count >= near {
                found.push(at("S1", format!("`{name}` is {line_count} lines")));
            }
            if function.is_test || line_count <= trivial {
                continue;
            }
            counted += 1;
            assertions += function.assertion_count;
            if function.assertion_count == 0 {
                let message = format!("`{name}` has no assertions; check its arguments or result");
                found.push(at("S2", message));
            }
        }
        let minimum = usize::try_from(self.limits.assertions_per_function_min).expect("fits");
        if counted > 0 && assertions < minimum * counted {
            let message = format!(
                "{assertions} assertions for {counted} non-trivial functions; need {minimum} each"
            );
            let mut finding = Finding::at("R5", 1, 1, message);
            finding.whole_file = true;
            found.push(finding);
        }
        self.findings.extend(found);
    }

    /// R1 within the file: calls by name to functions outside classes, and `this.f()` to
    /// methods of the same class.
    fn check_recursion(&mut self) {
        let edges: Vec<Vec<usize>> = self
            .functions
            .iter()
            .map(|caller| {
                let mut callees: Vec<usize> = Vec::new();
                for &(name, through_this) in &caller.calls {
                    let found = self.functions.iter().position(|callee| {
                        callee.short_name == name
                            && match (through_this, callee.class) {
                                (true, Some(class)) => caller.class == Some(class),
                                (false, None) => callee.is_bound_to_name,
                                (true, None) | (false, Some(_)) => false,
                            }
                    });
                    if let Some(index) = found
                        && !callees.contains(&index)
                    {
                        callees.push(index);
                    }
                }
                callees
            })
            .collect();
        let cyclic = crate::graph::in_cycles(&edges);
        for (function, is_cyclic) in self.functions.iter().zip(cyclic) {
            if is_cyclic && !function.is_test {
                let message = format!(
                    "`{}` is recursive, directly or through calls in this file",
                    function.name
                );
                self.findings
                    .push(Finding::at("R1", function.line_first, 1, message));
            }
        }
    }

    /// S17: an error class this file defines and never throws or creates.
    fn check_unproduced_errors(&mut self) {
        for &(name, line) in &self.error_classes {
            if !self.produced.contains(&name) {
                let message = format!("`{name}` is never thrown or created in this file");
                self.findings.push(Finding::at("S17", line, 1, message));
            }
        }
    }

    /// R9: objects whose values are all function values or this file's functions. Module
    /// state that turned out not to be a dispatch table is R6.
    fn check_dispatch_candidates(&mut self) {
        let mut tables = Vec::new();
        for candidate in &self.dispatch_candidates {
            let all_functions = candidate.names.iter().all(|name| {
                self.functions
                    .iter()
                    .any(|function| function.class.is_none() && function.short_name == *name)
            });
            if all_functions {
                tables.push(candidate.start);
                let message =
                    "an object of functions is a dispatch table; `switch` over a union".to_owned();
                self.findings
                    .push(Finding::at("R9", candidate.line, candidate.column, message));
            }
        }
        for pending in std::mem::take(&mut self.pending_state) {
            if !tables.contains(&pending.start) {
                self.findings.push(Finding::at(
                    "R6",
                    pending.line,
                    pending.column,
                    pending.message,
                ));
            }
        }
    }

    /// R2: `setInterval` in a file that never calls `clearInterval`.
    fn check_intervals(&mut self) {
        if self.clears_intervals || self.is_test_file {
            return;
        }
        for &(line, column) in &self.intervals {
            let message = "`setInterval` runs forever: nothing here calls `clearInterval`";
            self.findings
                .push(Finding::at("R2", line, column, message.to_owned()));
        }
    }
}

/// The class a class extends, if it extends one.
fn heritage(class: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = class.walk();
    let heritage = class
        .named_children(&mut cursor)
        .find(|child| child.kind() == "class_heritage")?;
    let mut clauses = heritage.walk();
    let extends = heritage
        .named_children(&mut clauses)
        .find(|clause| clause.kind() == "extends_clause")?;
    extends.child_by_field_name("value")
}

/// Whether `node` has a child of `kind` for which `test` holds.
fn has_child(node: Node<'_>, kind: &str, test: impl Fn(Node<'_>) -> bool) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| child.kind() == kind && test(child))
}

/// A string with no interpolation.
fn is_literal_string(node: Node<'_>) -> bool {
    node.kind() == "string"
        || (node.kind() == "template_string" && !has_child(node, "template_substitution", |_| true))
}

/// A block of only comments.
fn is_empty_block(block: Node<'_>) -> bool {
    let mut cursor = block.walk();
    block
        .named_children(&mut cursor)
        .all(|statement| statement.kind() == "comment")
}

/// A function value that does nothing: `() => {}`, `() => undefined`, `function () {}`.
fn is_empty_function(node: Node<'_>, source: &Source<'_>) -> bool {
    if !["arrow_function", "function_expression"].contains(&node.kind()) {
        return false;
    }
    let Some(body) = node.child_by_field_name("body") else {
        return false;
    };
    match body.kind() {
        "statement_block" => is_empty_block(body),
        "undefined" | "null" => true,
        _ => ["void 0", "undefined", "null"].contains(&source.text_of(body)),
    }
}

/// An object literal of at least two members, each a function value or a name, which may
/// be a function: a dispatch table when the names are functions too.
fn is_function_object(object: Node<'_>) -> bool {
    let members = object_members(object);
    members.len() >= 2
        && members.iter().all(|member| match member.kind() {
            "pair" => member.child_by_field_name("value").is_some_and(|value| {
                ["arrow_function", "function_expression", "identifier"].contains(&value.kind())
            }),
            "shorthand_property_identifier" => true,
            _ => false,
        })
}

fn object_members(object: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = object.walk();
    object
        .named_children(&mut cursor)
        .filter(|member| member.kind() != "comment")
        .collect()
}

/// Whether a node under `node` (or `node` itself) passes `test`.
fn contains(node: Node<'_>, test: impl Fn(Node<'_>) -> bool) -> bool {
    let mut stack = vec![node];
    for _ in 0..=node.descendant_count() {
        let Some(current) = stack.pop() else {
            return false;
        };
        if test(current) {
            return true;
        }
        let mut cursor = current.walk();
        stack.extend(current.named_children(&mut cursor));
    }
    false
}

/// A name's words, lowercase: `maxCount` and `MAX_COUNT` are `max`, `count`.
fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for character in name.chars() {
        if character == '_' || character == '$' || character.is_ascii_digit() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lower = false;
            continue;
        }
        if character.is_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = character.is_lowercase();
        current.extend(character.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// The lint directives in a comment, as (directive, the rules it names).
pub fn lint_directive(comment: &str) -> Option<(&'static str, &str)> {
    let body = comment
        .trim_start_matches("//")
        .trim_start_matches("/*")
        .trim_end_matches("*/")
        .trim();
    LINT_DIRECTIVES.iter().find_map(|&directive| {
        let rest = body.strip_prefix(directive)?;
        let rest = rest
            .strip_prefix("-next-line")
            .or_else(|| rest.strip_prefix("-line"))
            .unwrap_or(rest);
        // `eslint-disable-foo` is not a directive.
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let rules = rest.split_once("--").map_or(rest, |(rules, _)| rules);
        Some((directive, rules.trim()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_split_into_words() {
        assert_eq!(words("maxCount"), ["max", "count"]);
        assert_eq!(words("MAX_COUNT"), ["max", "count"]);
        assert_eq!(words("srcPath2"), ["src", "path"]);
        assert_eq!(words("HTTPServer"), ["httpserver"]);
    }

    #[test]
    fn lint_directives_are_read() {
        assert_eq!(
            lint_directive("// eslint-disable-next-line no-eval -- R8 exception: x"),
            Some(("eslint-disable", "no-eval"))
        );
        assert_eq!(
            lint_directive("/* eslint-disable */"),
            Some(("eslint-disable", ""))
        );
        assert_eq!(lint_directive("// eslint-disabled for now"), None);
        assert_eq!(lint_directive("// a comment"), None);
    }
}
