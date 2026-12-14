//! The rule and suggestion checks for Swift, from one walk of tree-sitter-swift's tree. Each
//! node kind a check cares about is handled as the walk reaches it; what needs the whole file
//! (function lengths, assertion density, recursion, error cases nothing throws, timers nothing
//! stops) is judged at the end.
//!
//! The file's layer decides a few: in the UI layer a view's `body` describes (R26) and needs no
//! assertions (R5), and a type that isn't a view holding logic is S25.

use super::Layer;
use super::syntax::{self, Source};
use crate::finding::Finding;
use crate::languages::Comment;
use crate::registry::Limits;
use tree_sitter::Node;

/// S9: words that are abbreviations of a clearer word.
const ABBREVIATIONS: [&str; 16] = [
    "idx", "cnt", "src", "dst", "dest", "buf", "tmp", "val", "num", "arr", "res", "ret", "msg",
    "ptr", "ctx", "cfg",
];
/// R5: the calls that assert. `fatalError` and the failures stop the program as an assertion
/// does, and count with them.
const ASSERTIONS: [&str; 6] = [
    "precondition",
    "assert",
    "preconditionFailure",
    "assertionFailure",
    "fatalError",
    "dispatchPrecondition",
];
/// R5 and R12: the assertions whose first argument is a condition.
const CONDITIONS: [&str; 2] = ["precondition", "assert"];
/// S13: the calls that print.
const PRINTERS: [&str; 3] = ["print", "debugPrint", "dump"];
/// R20: what a stub's `fatalError` message says.
const STUB_WORDS: [&str; 4] = ["todo", "not implemented", "unimplemented", "fixme"];
/// The protocols that make a type part of the UI, which S25 leaves alone.
const UI_PROTOCOLS: [&str; 14] = [
    "View",
    "ViewModifier",
    "App",
    "Scene",
    "Shape",
    "InsettableShape",
    "PreviewProvider",
    "Commands",
    "ToolbarContent",
    "Layout",
    "Animatable",
    "TableRowContent",
    "DynamicProperty",
    "Gesture",
];
/// The types whose `body` describes a view: `body` is R26's subject and needs no assertions.
const VIEW_PROTOCOLS: [&str; 5] = ["View", "ViewModifier", "App", "Scene", "Commands"];
/// R26: calls whose closure runs on an event, not while the view is described.
const HANDLER_CALLS: [&str; 6] = [
    "Button",
    "task",
    "refreshable",
    "withAnimation",
    "Binding",
    "RealityView",
];
/// R26: argument labels whose closure runs on an event.
const HANDLER_LABELS: [&str; 8] = [
    "action",
    "perform",
    "get",
    "set",
    "update",
    "make",
    "completion",
    "handler",
];
/// Integer and floating-point types, and `Bool`: S7's easily swapped parameters.
const PLAIN_TYPES: [&str; 15] = [
    "Int", "Int8", "Int16", "Int32", "Int64", "UInt", "UInt8", "UInt16", "UInt32", "UInt64",
    "Double", "Float", "CGFloat", "Bool", "String",
];
/// R8: attributes that make a type into a language extension.
const EXTENDING_ATTRIBUTES: [&str; 4] = [
    "resultBuilder",
    "propertyWrapper",
    "dynamicMemberLookup",
    "dynamicCallable",
];
/// More levels of nesting than any real file has.
const NESTING_MAX: usize = 100_000;

/// A function, initializer, subscript or computed property, as the walk found it.
#[derive(Debug)]
struct Function<'a> {
    /// `name`, or `Type.name` for a member.
    name: String,
    /// The bare name calls use.
    short_name: &'a str,
    /// The type it is a member of, by index into `types`.
    owner: Option<usize>,
    /// The function it is nested in, by index into `functions`.
    parent: Option<usize>,
    /// The function's first byte, where an R26 search stops going up.
    start: usize,
    line_first: usize,
    line_last: usize,
    is_test: bool,
    /// A view's `body`, or a `ViewModifier`'s `body(content:)`, in the UI layer.
    is_view_body: bool,
    assertion_count: usize,
    /// The argument labels it takes, `""` for an unlabeled one.
    labels: Vec<&'a str>,
    /// Whether a call may leave arguments out: a default value, or a variadic parameter.
    is_flexible: bool,
    /// The calls it makes to a bare name, or through `self`.
    calls: Vec<Call<'a>>,
    /// Whether a statement before this point changed a property of `self`, for S18.
    self_state: SelfState,
}

/// A call that may reach a function in this file: `f(a, by: b)`, or `self.f() { }`.
#[derive(Debug)]
struct Call<'a> {
    name: &'a str,
    through_self: bool,
    /// The labels of the arguments in parentheses, `""` for an unlabeled one.
    labels: Vec<&'a str>,
    /// Trailing closures, whose labels the call doesn't always write.
    trailing: usize,
}

/// Where a function stands for S18: a `throw` after a change to `self` is reported once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelfState {
    Unchanged,
    Changed,
    Reported,
}

/// A struct, class, enum, actor, extension or protocol.
#[derive(Debug)]
struct Type<'a> {
    name: &'a str,
    is_test: bool,
    is_main: bool,
    role: Role,
    line: usize,
    column: usize,
}

/// What a type is to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Conforms to a protocol whose `body` describes a view.
    View,
    /// Otherwise part of the UI: a `SwiftUI` protocol, or an `NS` or `UI` class.
    Ui,
    /// Neither: a model, or logic.
    Model,
}

/// What a byte range of the file is inside: a function or a type, by index.
#[derive(Debug, Clone, Copy)]
enum Scope {
    Function(usize),
    Type(usize),
}

pub struct Checker<'a, 'r> {
    source: &'r Source<'a>,
    limits: &'r Limits,
    layer: Layer,
    is_test_file: bool,
    /// `main.swift`, whose top-level code is the program's entry point.
    is_main_file: bool,
    pub comments: Vec<Comment<'a>>,
    pub findings: Vec<Finding>,
    functions: Vec<Function<'a>>,
    types: Vec<Type<'a>>,
    /// The scopes around the node being visited, innermost last, with the byte each ends at.
    scopes: Vec<(Scope, usize)>,
    /// Assertions in non-test code outside any function.
    module_assertion_count: usize,
    /// The cases of error enums this file defines, with their places, for S17.
    error_cases: Vec<(&'a str, usize, usize)>,
    /// Every name written after a `.`: the cases the file uses.
    used_members: Vec<&'a str>,
    /// Repeating timers, for R2, and whether the file stops any timer.
    timers: Vec<(usize, usize)>,
    invalidates_timers: bool,
    /// Names already reported for S9 and S10, so each is reported once.
    named: Vec<&'a str>,
}

impl<'a, 'r> Checker<'a, 'r> {
    pub fn new(
        source: &'r Source<'a>,
        limits: &'r Limits,
        layer: Layer,
        is_test_file: bool,
        is_main_file: bool,
    ) -> Checker<'a, 'r> {
        Checker {
            source,
            limits,
            layer,
            is_test_file,
            is_main_file,
            comments: Vec::new(),
            findings: Vec::new(),
            functions: Vec::new(),
            types: Vec::new(),
            scopes: Vec::new(),
            module_assertion_count: 0,
            error_cases: Vec::new(),
            used_members: Vec::new(),
            timers: Vec::new(),
            invalidates_timers: false,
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
            "comment" | "multiline_comment" => self.comments.push(Comment {
                line: Source::line(node),
                column: self.source.column(node),
                text: self.source.text_of(node),
            }),
            "class_declaration" => self.enter_type(node),
            "function_declaration"
            | "init_declaration"
            | "deinit_declaration"
            | "subscript_declaration" => self.enter_function(node),
            "property_declaration" => self.check_property(node),
            "call_expression" => self.check_call(node),
            "while_statement" | "repeat_while_statement" => self.check_endless(node),
            "try_operator" => self.check_try(node),
            "postfix_expression" => self.check_force_unwrap(node),
            "as_operator" if self.text(node) == "as!" && !self.in_test_code() => {
                let message = "`as!` crashes when the cast fails; use `as?` and handle nil";
                self.report("R7", node, message.to_owned());
            }
            "type_annotation" => self.check_implicit_unwrap(node),
            "catch_block" => self.check_catch(node),
            "control_transfer_statement" => self.check_throw(node),
            "assignment" => self.check_assignment(node),
            "switch_statement" => self.check_switch(node),
            "if_statement" => self.check_if_chain(node),
            "dictionary_literal" => self.check_dispatch(node),
            "navigation_suffix" => self.check_member(node),
            "prefix_expression" => self.note_member(node.child_by_field_name("target")),
            "type_identifier" if self.text(node) == "AnyView" => {
                let message = "`AnyView` hides the view's type from SwiftUI; use `@ViewBuilder`";
                self.report("R9", node, message.to_owned());
            }
            "macro_declaration" => {
                let message =
                    "a macro is code that writes code; keep it in a module that exists for it";
                self.report("R8", node, message.to_owned());
            }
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
                Scope::Type(_) => None,
            })
    }

    fn current_type(&self) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|&(scope, _)| match scope {
                Scope::Type(index) => Some(index),
                Scope::Function(_) => None,
            })
    }

    /// Test code: a test file, a test type, or a test function.
    fn in_test_code(&self) -> bool {
        self.is_test_file
            || self
                .current_type()
                .is_some_and(|index| self.types[index].is_test)
            || self
                .current_function()
                .is_some_and(|index| self.functions[index].is_test)
    }

    /// The program's entry point, which may print: `main.swift`'s top-level code, or a
    /// `@main` type.
    fn in_main(&self) -> bool {
        let in_main_type = self.scopes.iter().any(|&(scope, _)| match scope {
            Scope::Type(index) => self.types[index].is_main,
            Scope::Function(_) => false,
        });
        in_main_type || (self.is_main_file && self.current_function().is_none())
    }

    fn enter_type(&mut self, node: Node<'_>) {
        let name = node
            .child_by_field_name("name")
            .map_or("<anonymous>", |name| self.text(name));
        let attributes = syntax::attributes(node, self.source);
        let inherited = syntax::inherited(node, self.source);
        for attribute in &attributes {
            if EXTENDING_ATTRIBUTES.contains(attribute) && !self.in_test_code() {
                let message = format!("`@{attribute}` extends the language; write the plain code");
                self.report("R8", node, message);
            }
        }
        let is_test = attributes.contains(&"Suite")
            || inherited.iter().any(|base| base.ends_with("XCTestCase"));
        let is_view = inherited.iter().any(|base| VIEW_PROTOCOLS.contains(base));
        let is_ui = is_view
            || inherited.iter().any(|base| {
                UI_PROTOCOLS.contains(base)
                    || base.starts_with("NS")
                    || base.starts_with("UI")
                    || base.ends_with("Representable")
                    || base.ends_with("Style")
                    || base.ends_with("Delegate")
            });
        let is_error = inherited
            .iter()
            .any(|base| ["Error", "LocalizedError"].contains(base));
        let inside_test_code = self.in_test_code();
        if is_error && !is_test && !inside_test_code {
            self.note_error_cases(node);
        }
        self.types.push(Type {
            name,
            is_test: is_test || inside_test_code,
            is_main: attributes.contains(&"main"),
            role: match (is_view, is_ui) {
                (true, _) => Role::View,
                (false, true) => Role::Ui,
                (false, false) => Role::Model,
            },
            line: Source::line(node),
            column: self.source.column(node),
        });
        let index = self.types.len() - 1;
        self.scopes.push((Scope::Type(index), node.end_byte()));
        if let Some(name_node) = node.child_by_field_name("name")
            && name_node.kind() == "type_identifier"
        {
            self.check_name(name, name_node);
        }
    }

    /// S17's cases: each case of an error enum.
    fn note_error_cases(&mut self, node: Node<'_>) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        for entry in body.named_children(&mut cursor) {
            if entry.kind() != "enum_entry" {
                continue;
            }
            let mut names = entry.walk();
            for name in entry.children_by_field_name("name", &mut names) {
                let column = self.source.column(name);
                self.error_cases
                    .push((self.text(name), Source::line(name), column));
            }
        }
    }

    /// A function, initializer, deinitializer or subscript, or a computed property.
    fn enter_function(&mut self, node: Node<'_>) {
        let short_name = match node.kind() {
            "init_declaration" => "init",
            "deinit_declaration" => "deinit",
            "subscript_declaration" => "subscript",
            "property_declaration" => {
                property_name(node).map_or("<property>", |name| self.text(name))
            }
            _ => node
                .child_by_field_name("name")
                .map_or("<function>", |name| self.text(name)),
        };
        let owner = self.current_type();
        let name = match owner {
            Some(index) => format!("{}.{short_name}", self.types[index].name),
            None => short_name.to_owned(),
        };
        let attributes = syntax::attributes(node, self.source);
        let in_xctest = owner.is_some_and(|index| self.types[index].is_test);
        let is_test = self.in_test_code()
            || attributes.contains(&"Test")
            || (in_xctest && short_name.starts_with("test"));
        let is_view_body = self.layer == Layer::Ui
            && short_name == "body"
            && owner.is_some_and(|index| self.types[index].role == Role::View);
        let first = first_line_node(node);
        self.functions.push(Function {
            name,
            short_name,
            owner,
            parent: self.current_function(),
            start: node.start_byte(),
            line_first: Source::line(first),
            line_last: Source::line_last(node),
            is_test,
            is_view_body,
            assertion_count: 0,
            labels: self.parameter_labels(node),
            is_flexible: self.is_flexible(node),
            calls: Vec::new(),
            self_state: SelfState::Unchanged,
        });
        let index = self.functions.len() - 1;
        if node.kind() == "function_declaration"
            && let Some(name_node) = node.child_by_field_name("name")
        {
            self.check_name(short_name, name_node);
        }
        self.scopes.push((Scope::Function(index), node.end_byte()));
        if !is_test {
            self.check_parameters(node);
        }
    }

    /// The labels a call writes for each of a function's parameters, `""` for none.
    fn parameter_labels(&self, node: Node<'_>) -> Vec<&'a str> {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .filter(|child| child.kind() == "parameter")
            .map(|parameter| {
                let label = parameter
                    .child_by_field_name("external_name")
                    .or_else(|| parameter.child_by_field_name("name"))
                    .map_or("", |label| self.text(label));
                if label == "_" { "" } else { label }
            })
            .collect()
    }

    /// Whether a call may leave out some of a function's arguments: one has a default
    /// value, or is variadic.
    fn is_flexible(&self, node: Node<'_>) -> bool {
        let has_default = node.child_by_field_name("default_value").is_some();
        let mut cursor = node.walk();
        has_default
            || node
                .named_children(&mut cursor)
                .any(|child| child.kind() == "parameter" && self.text(child).ends_with("..."))
    }

    /// R15, S7, S11 and S9 on a function's parameters.
    fn check_parameters(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let parameters: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "parameter")
            .collect();
        let mut previous: Option<(&'a str, bool)> = None;
        for parameter in parameters {
            let unlabeled = parameter
                .child_by_field_name("external_name")
                .is_some_and(|label| self.text(label) == "_");
            let mut names = parameter.walk();
            let parts: Vec<Node<'_>> = parameter
                .children_by_field_name("name", &mut names)
                .collect();
            let (Some(&name), Some(&written_type)) = (parts.first(), parts.last()) else {
                continue;
            };
            if name.kind() == "simple_identifier" {
                self.check_name(self.text(name), name);
            }
            let type_text = self.text(written_type);
            if type_text == "Bool" && unlabeled {
                let message = format!(
                    "`{}` is an unlabeled `Bool`; give it a label, or make it an enum",
                    self.text(name)
                );
                self.report("R15", parameter, message);
            }
            if ["Any", "AnyObject"].contains(&type_text) {
                let message = format!("`{}` accepts anything: name what it takes", self.text(name));
                self.report("S11", parameter, message);
            }
            if let Some((before, _)) = previous
                && before == type_text
                && unlabeled
                && PLAIN_TYPES.contains(&type_text)
            {
                let message = format!(
                    "two adjacent `{type_text}` parameters, the second unlabeled: easily swapped"
                );
                self.report("S7", parameter, message);
            }
            previous = Some((type_text, unlabeled));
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

    /// R6 on stored state, R6 on `@State` that isn't private, R9 on a stored closure in a
    /// model type, S9 and S10 on its name; and a computed property is a function.
    fn check_property(&mut self, node: Node<'_>) {
        if let Some(name) = property_name(node) {
            self.check_name(self.text(name), name);
        }
        if node.child_by_field_name("computed_value").is_some() {
            self.enter_function(node);
            return;
        }
        if self.in_test_code() || self.current_function().is_some() {
            return;
        }
        let is_var = node
            .child_by_field_name("name")
            .and_then(|_| first_child_of_kind(node, "value_binding_pattern"))
            .is_some_and(|binding| self.text(binding) == "var");
        let words = syntax::modifier_words(node, self.source);
        let attributes = syntax::attributes(node, self.source);
        let is_static = words.contains(&"static") || words.contains(&"class");
        let is_global = node
            .parent()
            .is_some_and(|parent| parent.kind() == "source_file");
        if is_var && ((is_global && !self.is_main_file) || is_static) {
            let place = if is_global { "a global" } else { "a static" };
            let message = format!("{place} `var` is state anything can change; pass it in");
            self.report("R6", node, message);
        }
        let owns_state = attributes
            .iter()
            .any(|attribute| ["State", "StateObject"].contains(attribute));
        let is_private = words
            .iter()
            .any(|word| word.starts_with("private") || word.starts_with("fileprivate"));
        if owns_state && !is_private {
            let message =
                "`@State` belongs to the view that declares it: make it `private`".to_owned();
            self.report("R6", node, message);
        }
        let stores_closure = first_child_of_kind(node, "type_annotation")
            .and_then(|annotation| annotation.child_by_field_name("name"))
            .is_some_and(is_function_type);
        let in_model = self
            .current_type()
            .is_some_and(|index| self.types[index].role == Role::Model);
        if stores_closure && in_model {
            let message =
                "a stored closure is a dispatch table of one; use an enum or a protocol".to_owned();
            self.report("R9", node, message);
        }
    }

    fn check_call(&mut self, node: Node<'_>) {
        let Some(function) = node.named_child(0) else {
            return;
        };
        if function.kind() == "bang" {
            let message = "`!(...)`: state the condition positively".to_owned();
            self.report("S3", node, message);
            return;
        }
        self.note_call(function);
        let Some(name) = syntax::callee(node, self.source) else {
            return;
        };
        let last = syntax::last_part(name);
        self.check_assertion(node, name);
        self.check_view_body_call(node, name);
        if PRINTERS.contains(&name) && !self.in_test_code() && !self.in_main() {
            self.report("S13", node, format!("`{name}` outside a test; remove it"));
        }
        match last {
            "AnyView" if name == "AnyView" => {
                let message = "`AnyView` hides the view's type from SwiftUI; use `@ViewBuilder`";
                self.report("R9", node, message.to_owned());
            }
            "unsafeBitCast" => {
                let message =
                    "`unsafeBitCast` reinterprets memory; convert with a checked initializer";
                self.report("R9", node, message.to_owned());
            }
            "NSSelectorFromString" | "NSClassFromString" => {
                let message = format!("`{last}` dispatches by a string; call the code directly");
                self.report("R8", node, message);
            }
            "Mirror" => {
                let message = "`Mirror` is reflection; write the concrete code".to_owned();
                self.report("R8", node, message);
            }
            "asyncAfter" if name.contains("DispatchQueue") => {
                let message = "a delay guesses how long something takes; await the event itself";
                self.report("S24", node, message.to_owned());
            }
            "scheduledTimer" | "Timer" | "publish" => self.check_timer(node),
            "invalidate" | "cancel" => self.invalidates_timers = true,
            "onAppear" => self.check_on_appear(node, function),
            _ => {}
        }
    }

    /// Records `f()` and `self.f()` for the recursion check.
    fn note_call(&mut self, function: Node<'_>) {
        let Some(index) = self.current_function() else {
            return;
        };
        if self.in_callback(function, self.functions[index].start) {
            return;
        }
        let Some(suffix) = function.next_named_sibling() else {
            return;
        };
        let mut labels = Vec::new();
        let mut trailing = 0;
        let mut cursor = suffix.walk();
        for part in suffix.named_children(&mut cursor) {
            match part.kind() {
                // `name[key]` is a subscript, not a call.
                "value_arguments" if self.text(part).starts_with('[') => return,
                "value_arguments" => {
                    let mut arguments = part.walk();
                    labels = part
                        .named_children(&mut arguments)
                        .filter(|argument| argument.kind() == "value_argument")
                        .map(|argument| {
                            argument
                                .child_by_field_name("name")
                                .map_or("", |label| self.text(label))
                        })
                        .collect();
                }
                "lambda_literal" => trailing += 1,
                _ => {}
            }
        }
        let call = match function.kind() {
            "simple_identifier" => Some((self.text(function), false)),
            "navigation_expression" => {
                let target = function.child_by_field_name("target");
                let member = function
                    .child_by_field_name("suffix")
                    .and_then(|navigation| navigation.child_by_field_name("suffix"));
                match (target, member) {
                    (Some(target), Some(member)) if target.kind() == "self_expression" => {
                        Some((self.text(member), true))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((name, through_self)) = call {
            self.functions[index].calls.push(Call {
                name,
                through_self,
                labels,
                trailing,
            });
        }
    }

    /// Whether a node is in a closure that runs later, not during the call that made it: one
    /// that captures (`[weak self] in`), or one given to `Task` or a dispatch queue. A call
    /// from there back to its function is a callback, not recursion.
    fn in_callback(&self, node: Node<'_>, function_start: usize) -> bool {
        let mut current = node;
        for _ in 0..NESTING_MAX {
            let Some(parent) = current.parent() else {
                return false;
            };
            if parent.start_byte() < function_start {
                return false;
            }
            if parent.kind() == "lambda_literal" {
                if parent.child_by_field_name("captures").is_some() {
                    return true;
                }
                let deferred = parent
                    .parent()
                    .and_then(|suffix| suffix.parent())
                    .and_then(|call| syntax::callee(call, self.source))
                    .is_some_and(|name| name.starts_with("Task") || name.contains("async"));
                if deferred {
                    return true;
                }
            }
            current = parent;
        }
        false
    }

    /// R5, R12 and R20: assertions, assertions that can't fail, and stubs.
    fn check_assertion(&mut self, node: Node<'_>, name: &str) {
        if !ASSERTIONS.contains(&name) {
            return;
        }
        let first = first_argument(node);
        if name == "fatalError" {
            let text = first
                .map_or("", |argument| self.text(argument))
                .to_lowercase();
            if STUB_WORDS.iter().any(|word| text.contains(word)) {
                let message = "a stub: finish it, or stop and report what's left".to_owned();
                self.report("R20", node, message);
            }
        }
        if let Some(condition) = first.filter(|_| CONDITIONS.contains(&name)) {
            if has_conjunction(condition) {
                let message = format!("split `{name}(a && b)` into one assertion per condition");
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

    /// Why an assertion can't fail, if it can't.
    fn tautology(&self, condition: Node<'_>) -> Option<&'static str> {
        // The grammar reads `a > 0 || true` as `a > (0 || true)`: look for the `|| true`
        // anywhere outside a nested call or closure.
        let always = find_outside_calls(condition, |node| {
            node.kind() == "disjunction_expression"
                && node
                    .child_by_field_name("rhs")
                    .is_some_and(|right| self.text(right) == "true")
        });
        if always {
            return Some("`|| true` is always true");
        }
        match condition.kind() {
            "boolean_literal" if self.text(condition) == "true" => Some("`true` is always true"),
            // `>=` and `<=` read as a custom operator in an infix expression.
            "comparison_expression" | "equality_expression" | "infix_expression" => {
                let left = condition.child_by_field_name("lhs")?;
                let right = condition.child_by_field_name("rhs")?;
                let operator = condition
                    .child_by_field_name("op")
                    .map(|op| self.text(op))?;
                let same_sides = self.text(left) == self.text(right);
                if same_sides && ["==", "<=", ">="].contains(&operator) {
                    return Some("both sides are the same");
                }
                let is_count = self
                    .text(left)
                    .rsplit_once('.')
                    .is_some_and(|(_, member)| member == "count");
                (is_count && operator == ">=" && self.text(right) == "0")
                    .then_some("a count is never negative")
            }
            _ => None,
        }
    }

    /// R26 and S13 for calls made while a view is being described.
    fn check_view_body_call(&mut self, node: Node<'_>, name: &str) {
        if !self.is_describing(node) {
            return;
        }
        if name == "Task" || name == "Task.detached" {
            let message = "a `Task` started while describing the view; use `.task`".to_owned();
            self.report("R26", node, message);
        } else if PRINTERS.contains(&name) {
            let message = format!("`{name}` while describing the view runs on every update");
            self.report("R26", node, message);
        }
    }

    /// Whether a node runs while a view's `body` is described: inside the body, and not in a
    /// closure that runs on an event (a button's action, `.onChange`, `.task`).
    fn is_describing(&self, node: Node<'_>) -> bool {
        let Some(index) = self.current_function() else {
            return false;
        };
        let function = &self.functions[index];
        if !function.is_view_body {
            return false;
        }
        let mut current = node;
        for _ in 0..NESTING_MAX {
            let Some(parent) = current.parent() else {
                return false;
            };
            if parent.start_byte() < function.start {
                return true;
            }
            // A view builder can't hold a bare assignment, `Task { }` or `print()`: inside a
            // closure, only `let _ = …` runs while the view is described.
            if parent.kind() == "lambda_literal"
                && (!self.is_discarded(node, parent) || !self.runs_while_describing(parent))
            {
                return false;
            }
            current = parent;
        }
        false
    }

    /// Whether `node` is the value of `let _ = …` or `_ = …`, inside `closure`.
    fn is_discarded(&self, node: Node<'_>, closure: Node<'_>) -> bool {
        let mut current = node;
        for _ in 0..NESTING_MAX {
            let Some(parent) = current.parent() else {
                return false;
            };
            if parent.id() == closure.id() {
                return false;
            }
            let discards = match parent.kind() {
                "property_declaration" => parent
                    .child_by_field_name("name")
                    .is_some_and(|name| self.text(name) == "_"),
                "assignment" => parent
                    .child_by_field_name("target")
                    .is_some_and(|target| self.text(target) == "_"),
                _ => false,
            };
            if discards {
                return true;
            }
            current = parent;
        }
        false
    }

    /// Whether a closure in a view's body runs while it is described: passed to a call that
    /// builds views (`VStack { }`, `ForEach`), not one that handles an event.
    fn runs_while_describing(&self, closure: Node<'_>) -> bool {
        let Some(parent) = closure.parent() else {
            return false;
        };
        match parent.kind() {
            "value_argument" => {
                let label = parent
                    .child_by_field_name("name")
                    .map_or("", |label| self.text(label));
                !is_handler_name(label) && !HANDLER_LABELS.contains(&label)
            }
            "call_suffix" => {
                // A labeled trailing closure, `} set: {`, is judged by its label.
                let label = closure
                    .prev_named_sibling()
                    .filter(|before| before.kind() == "simple_identifier")
                    .map(|label| self.text(label));
                if let Some(label) = label {
                    return !is_handler_name(label) && !HANDLER_LABELS.contains(&label);
                }
                parent
                    .parent()
                    .and_then(|call| syntax::callee(call, self.source))
                    .is_some_and(|name| {
                        let last = syntax::last_part(name);
                        !is_handler_name(last) && !HANDLER_CALLS.contains(&last)
                    })
            }
            // Stored or returned, it doesn't run here.
            _ => false,
        }
    }

    /// R2: a repeating timer, unless the file stops timers somewhere.
    fn check_timer(&mut self, node: Node<'_>) {
        let repeats = contains(node, |child| {
            child.kind() == "value_argument"
                && child
                    .child_by_field_name("name")
                    .is_some_and(|label| self.text(label) == "repeats")
                && child
                    .child_by_field_name("value")
                    .is_some_and(|value| self.text(value) == "true")
        });
        let publishes =
            syntax::callee(node, self.source).is_some_and(|name| name.ends_with("Timer.publish"));
        if (repeats || publishes) && !self.in_test_code() {
            let column = self.source.column(node);
            self.timers.push((Source::line(node), column));
        }
    }

    /// R24: `onAppear` that starts a `Task`, which outlives the view.
    fn check_on_appear(&mut self, node: Node<'_>, function: Node<'_>) {
        let starts_task = contains(node, |child| {
            child.kind() == "call_expression"
                && syntax::callee(child, self.source).is_some_and(|name| name.starts_with("Task"))
        });
        if starts_task {
            let message =
                "a `Task` started in `onAppear` outlives the view; use `.task`, which is cancelled"
                    .to_owned();
            // A modifier chain starts at the view: report at `.onAppear` itself.
            let at = function.child_by_field_name("suffix").unwrap_or(node);
            self.report("R24", at, message);
        }
    }

    /// R2: `while true` and `repeat { } while true`.
    fn check_endless(&mut self, node: Node<'_>) {
        let endless = node
            .child_by_field_name("condition")
            .is_some_and(|condition| self.text(condition) == "true");
        if endless {
            let message = "a loop with no bound: loop to a named limit".to_owned();
            self.report("R2", node, message);
        }
    }

    /// R7: `try!`, and `try?` whose result nobody looks at.
    fn check_try(&mut self, node: Node<'_>) {
        if self.in_test_code() {
            return;
        }
        match self.text(node) {
            "try!" => {
                let message = "`try!` crashes on any error; handle it with `do`/`catch`";
                self.report("R7", node, message.to_owned());
            }
            "try?" => {
                let expression = node.parent();
                let discarded = expression
                    .and_then(|expression| expression.parent())
                    .is_some_and(|parent| {
                        parent.kind() == "statements"
                            || (parent.kind() == "assignment"
                                && parent
                                    .child_by_field_name("target")
                                    .is_some_and(|target| self.text(target) == "_"))
                    });
                if discarded {
                    let message = "`try?` drops the error and nobody checks the result".to_owned();
                    self.report("R7", node, message);
                }
            }
            _ => {}
        }
    }

    /// R7: a force unwrap, `value!`.
    fn check_force_unwrap(&mut self, node: Node<'_>) {
        let is_unwrap = node
            .child_by_field_name("operation")
            .is_some_and(|operation| operation.kind() == "bang");
        if is_unwrap && !self.in_test_code() {
            let message = "a force unwrap crashes on nil; use `guard let` and handle it".to_owned();
            self.report("R7", node, message);
        }
    }

    /// R7: an implicitly unwrapped optional, `T!`, except an `@IBOutlet`.
    fn check_implicit_unwrap(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let is_implicit = node.children(&mut cursor).any(|child| child.kind() == "!");
        if !is_implicit || self.in_test_code() {
            return;
        }
        let is_outlet = node.parent().is_some_and(|declaration| {
            syntax::attributes(declaration, self.source).contains(&"IBOutlet")
        });
        if !is_outlet {
            let message = "`T!` crashes on nil when read; use `T?` and handle it".to_owned();
            self.report("R7", node, message);
        }
    }

    /// R7: an empty `catch`.
    fn check_catch(&mut self, node: Node<'_>) {
        let has_statements = first_child_of_kind(node, "statements").is_some();
        if !has_statements && !self.in_test_code() {
            let message = "an empty `catch` drops the error; handle it or rethrow".to_owned();
            self.report("R7", node, message);
        }
    }

    /// S18: a `throw` after a change to `self`.
    fn check_throw(&mut self, node: Node<'_>) {
        if first_child_of_kind(node, "throw_keyword").is_none() {
            return;
        }
        let Some(index) = self.current_function() else {
            return;
        };
        if self.functions[index].self_state == SelfState::Changed {
            self.functions[index].self_state = SelfState::Reported;
            let message =
                "a `throw` after changing `self` leaves it half-changed; change state last";
            self.report("S18", node, message.to_owned());
        }
    }

    /// R26 on an assignment while describing a view; S18's change to `self`.
    fn check_assignment(&mut self, node: Node<'_>) {
        let target = node.child_by_field_name("target");
        let is_discard = target.is_some_and(|target| self.text(target) == "_");
        if !is_discard && self.is_describing(node) {
            let message =
                "state changed while describing the view; change it in an event handler".to_owned();
            self.report("R26", node, message);
        }
        let changes_self = target
            .and_then(|target| target.named_child(0))
            .is_some_and(|target| {
                target.kind() == "navigation_expression"
                    && target
                        .child_by_field_name("target")
                        .is_some_and(|object| object.kind() == "self_expression")
            });
        if changes_self
            && let Some(index) = self.current_function()
            && self.functions[index].self_state == SelfState::Unchanged
        {
            self.functions[index].self_state = SelfState::Changed;
        }
    }

    /// S16: `default:` in a `switch` whose other cases are all enum cases.
    fn check_switch(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let entries: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "switch_entry")
            .collect();
        let default = entries
            .iter()
            .find(|entry| first_child_of_kind(**entry, "default_keyword").is_some());
        let cases: Vec<&Node<'_>> = entries
            .iter()
            .filter(|entry| first_child_of_kind(**entry, "default_keyword").is_none())
            .collect();
        let all_enum_cases = !cases.is_empty()
            && cases.iter().all(|entry| {
                first_child_of_kind(**entry, "switch_pattern")
                    .is_some_and(|pattern| self.text(pattern).starts_with('.'))
            });
        if let Some(default) = default
            && all_enum_cases
        {
            let message = "`default:` over an enum hides new cases; name every case".to_owned();
            self.report("S16", *default, message);
        }
    }

    /// S4: an `if` / `else if` chain of three or more branches, reported at its first `if`.
    fn check_if_chain(&mut self, node: Node<'_>) {
        if node
            .parent()
            .is_some_and(|parent| parent.kind() == "if_statement")
        {
            return;
        }
        let mut branches = 1;
        let mut current = node;
        for _ in 0..NESTING_MAX {
            let mut cursor = current.walk();
            let next = current
                .named_children(&mut cursor)
                .find(|child| child.kind() == "if_statement");
            let Some(next) = next else {
                break;
            };
            branches += 1;
            current = next;
        }
        if branches >= 3 {
            let message = format!("an `if` chain of {branches} branches; `switch` over an enum");
            self.report("S4", node, message);
        }
    }

    /// R9: a dictionary whose values are all closures is a dispatch table.
    fn check_dispatch(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let values: Vec<Node<'_>> = node.children_by_field_name("value", &mut cursor).collect();
        if !values.is_empty() && values.iter().all(|value| value.kind() == "lambda_literal") {
            let message = "a dictionary of closures is a dispatch table; `switch` over an enum";
            self.report("R9", node, message.to_owned());
        }
    }

    /// S17's uses, and R6: a `.shared` singleton reached from a view.
    fn check_member(&mut self, node: Node<'_>) {
        let Some(member) = node.child_by_field_name("suffix") else {
            return;
        };
        self.note_member(Some(member));
        if self.text(member) != "shared" || self.in_test_code() {
            return;
        }
        let in_view = self
            .current_type()
            .is_some_and(|index| self.types[index].role == Role::View);
        let owner = node
            .parent()
            .and_then(|navigation| navigation.child_by_field_name("target"))
            .map_or("", |target| self.text(target));
        let is_platform = ["NS", "UI", "WK", "CG", "CA"]
            .iter()
            .any(|prefix| owner.starts_with(prefix));
        if in_view && !is_platform {
            let message = format!(
                "`{owner}.shared` in a view; take it from `@Environment` so it can be replaced"
            );
            self.report("R6", node, message);
        }
    }

    fn note_member(&mut self, member: Option<Node<'_>>) {
        if let Some(member) = member
            && member.kind() == "simple_identifier"
        {
            self.used_members.push(self.text(member));
        }
    }

    pub fn finish(&mut self) {
        self.check_functions();
        self.check_logic_in_ui();
        self.check_recursion();
        self.check_unthrown_errors();
        self.check_timers();
    }

    /// R4, S1 and S2 per function, S25 per type, and R5's density for the file.
    fn check_functions(&mut self) {
        let maximum = to_usize(self.limits.function_lines_max);
        let near = to_usize(self.limits.function_lines_near);
        let trivial = to_usize(self.limits.function_lines_trivial);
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
            if function.is_test || function.is_view_body || line_count <= trivial {
                continue;
            }
            counted += 1;
            assertions += function.assertion_count;
            if function.assertion_count == 0 {
                let message = format!("`{name}` has no assertions; check its arguments or result");
                found.push(at("S2", message));
            }
        }
        let minimum = to_usize(self.limits.assertions_per_function_min);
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

    /// S25: a type that isn't part of the UI, holding a non-trivial function in a file that
    /// imports a UI framework. Reported once per type.
    fn check_logic_in_ui(&mut self) {
        if self.layer != Layer::Ui {
            return;
        }
        let trivial = to_usize(self.limits.function_lines_trivial);
        let mut reported: Vec<usize> = Vec::new();
        for function in &self.functions {
            let line_count = function.line_last - function.line_first + 1;
            let Some(owner) = function.owner else {
                continue;
            };
            let owner_type = &self.types[owner];
            let holds_logic = line_count > trivial && !function.is_test;
            if holds_logic
                && owner_type.role == Role::Model
                && !owner_type.is_test
                && !reported.contains(&owner)
            {
                let message = format!(
                    "`{}` holds logic in a file that imports a UI framework; move it to core",
                    owner_type.name
                );
                let finding = Finding::at("S25", owner_type.line, owner_type.column, message);
                self.findings.push(finding);
                reported.push(owner);
            }
        }
    }

    /// R1 within the file: `f()` to a function of the same type or of the file, and
    /// `self.f()` to a method of the same type.
    fn check_recursion(&mut self) {
        let edges: Vec<Vec<usize>> = (0..self.functions.len())
            .map(|caller| {
                let mut callees: Vec<usize> = Vec::new();
                for call in &self.functions[caller].calls {
                    for index in self.resolve(caller, call) {
                        if !callees.contains(&index) {
                            callees.push(index);
                        }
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

    /// The functions in this file a call may reach. A nested function is seen only from the
    /// functions around it, and hides a member of the same name; a member hides a free
    /// function.
    fn resolve(&self, caller: usize, call: &Call<'_>) -> Vec<usize> {
        let owner = self.functions[caller].owner;
        let mut found = if call.through_self {
            Vec::new()
        } else {
            self.nested_function(caller, call).into_iter().collect()
        };
        if found.is_empty() {
            found = self.matching(call, |callee| {
                callee.parent.is_none()
                    && callee.owner.is_some()
                    && self.same_type(callee.owner, owner)
            });
        }
        if found.is_empty() && !call.through_self {
            found = self.matching(call, |callee| {
                callee.parent.is_none() && callee.owner.is_none()
            });
        }
        // Overloads with the same labels differ by type, which this doesn't read: the call
        // goes to one of the others, not back to the caller.
        if found.len() > 1 {
            found.retain(|&index| index != caller);
        }
        found
    }

    /// The functions a call's name and labels fit, that pass `test`.
    fn matching(&self, call: &Call<'_>, test: impl Fn(&Function<'_>) -> bool) -> Vec<usize> {
        (0..self.functions.len())
            .filter(|&index| {
                let callee = &self.functions[index];
                callee.short_name == call.name && accepts(callee, call) && test(callee)
            })
            .collect()
    }

    /// The function named `name` nested in `caller` or in a function around it, nearest first.
    fn nested_function(&self, caller: usize, call: &Call<'_>) -> Option<usize> {
        let mut scope = Some(caller);
        for _ in 0..NESTING_MAX {
            let around = scope?;
            let found = self.functions.iter().position(|callee| {
                callee.parent == Some(around)
                    && callee.short_name == call.name
                    && accepts(callee, call)
            });
            if found.is_some() {
                return found;
            }
            scope = self.functions[around].parent;
        }
        None
    }

    /// Whether two owners are the same type: one declaration, or a type and its extension.
    fn same_type(&self, first: Option<usize>, second: Option<usize>) -> bool {
        match (first, second) {
            (Some(first), Some(second)) => self.types[first].name == self.types[second].name,
            _ => false,
        }
    }

    /// S17: a case of an error enum this file never names.
    fn check_unthrown_errors(&mut self) {
        for &(name, line, column) in &self.error_cases {
            if !self.used_members.contains(&name) {
                let message = format!("error case `{name}` is never thrown or named in this file");
                self.findings
                    .push(Finding::at("S17", line, column, message));
            }
        }
    }

    /// R2: a repeating timer in a file that never stops one.
    fn check_timers(&mut self) {
        if self.invalidates_timers {
            return;
        }
        for &(line, column) in &self.timers {
            let message = "a repeating timer nothing stops: `invalidate` or `cancel` it";
            self.findings
                .push(Finding::at("R2", line, column, message.to_owned()));
        }
    }
}

/// Whether a call's arguments fit a function's parameters: its labels in order, and as
/// many arguments as parameters unless some can be left out. `self.init(…)` delegates to
/// another initializer, which Swift checks for cycles itself.
fn accepts(function: &Function<'_>, call: &Call<'_>) -> bool {
    if call.name == "init" {
        return false;
    }
    let count = call.labels.len() + call.trailing;
    let mut parameters = function.labels.iter();
    let in_order = call
        .labels
        .iter()
        .all(|label| parameters.any(|parameter| parameter == label));
    let fits = if function.is_flexible {
        count <= function.labels.len()
    } else {
        count == function.labels.len()
    };
    in_order && fits
}

/// A limit from the registry, as a count.
fn to_usize(limit: u32) -> usize {
    usize::try_from(limit).expect("a u32 fits in a usize on every supported target")
}

/// The name a property declares.
fn property_name(node: Node<'_>) -> Option<Node<'_>> {
    node.child_by_field_name("name")
        .and_then(|pattern| pattern.child_by_field_name("bound_identifier"))
}

/// The node a declaration's line count starts at: past its attributes, at its keyword.
fn first_line_node(node: Node<'_>) -> Node<'_> {
    let mut cursor = node.walk();
    let first = node
        .children(&mut cursor)
        .find(|child| child.kind() != "modifiers");
    first.unwrap_or(node)
}

fn first_child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

/// A call's first argument's value.
fn first_argument(call: Node<'_>) -> Option<Node<'_>> {
    let suffix = first_child_of_kind(call, "call_suffix")?;
    let arguments = first_child_of_kind(suffix, "value_arguments")?;
    let first = first_child_of_kind(arguments, "value_argument")?;
    first.child_by_field_name("value")
}

/// Whether a condition joins two with `&&` outside any nested call or closure. The grammar
/// reads `a < 10 && b` as `a < (10 && b)`, so the `&&` can be anywhere in it.
fn has_conjunction(condition: Node<'_>) -> bool {
    find_outside_calls(condition, |node| node.kind() == "conjunction_expression")
}

/// Whether a node in an expression passes `test`, looking through operators but not into
/// calls, closures or parentheses, whose insides are values of their own.
fn find_outside_calls(expression: Node<'_>, test: impl Fn(Node<'_>) -> bool) -> bool {
    let mut stack = vec![expression];
    for _ in 0..=expression.descendant_count() {
        let Some(node) = stack.pop() else {
            return false;
        };
        if test(node) {
            return true;
        }
        if !["call_expression", "lambda_literal", "tuple_expression"].contains(&node.kind()) {
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
    }
    false
}

/// Whether a type is a closure's: `() -> Void`, or an optional one, `(() -> Void)?`.
fn is_function_type(written: Node<'_>) -> bool {
    let mut current = written;
    for _ in 0..NESTING_MAX {
        match current.kind() {
            "function_type" => return true,
            "optional_type" | "tuple_type" | "tuple_type_item" => {
                let Some(inner) = current.named_child(0) else {
                    return false;
                };
                current = inner;
            }
            _ => return false,
        }
    }
    false
}

/// An event modifier's name: `onAppear`, `onChange`, `onTapGesture`.
fn is_handler_name(name: &str) -> bool {
    name.strip_prefix("on")
        .and_then(|rest| rest.chars().next())
        .is_some_and(char::is_uppercase)
}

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

/// A name's words, lowercase: `maxCount` is `max`, `count`; `HTTPServer` is `http`, `server`.
fn words(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (index, &character) in characters.iter().enumerate() {
        if character == '_' {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        let previous = index.checked_sub(1).map(|at| characters[at]);
        let next = characters.get(index + 1).copied();
        let starts_word = character.is_uppercase()
            && previous.is_some_and(|previous| {
                previous.is_lowercase()
                    || (previous.is_uppercase() && next.is_some_and(char::is_lowercase))
            });
        if starts_word && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        word.extend(character.to_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_split_into_words() {
        assert_eq!(words("maxCount"), ["max", "count"]);
        assert_eq!(words("HTTPServer"), ["http", "server"]);
        assert_eq!(words("buf_len"), ["buf", "len"]);
        assert!(is_handler_name("onAppear"));
        assert!(!is_handler_name("once"));
    }
}
