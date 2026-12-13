//! The rule and suggestion checks for Python, from one walk of tree-sitter-python's tree.
//! Each node kind a check cares about is handled as the walk reaches it; what needs the
//! whole file (function lengths, assertion density, recursion, exception classes nothing
//! raises) is judged at the end.

use super::syntax::{Imports, Source};
use crate::finding::Finding;
use crate::languages::Comment;
use crate::registry::Limits;
use tree_sitter::Node;

/// S9: words that are abbreviations of a clearer word.
const ABBREVIATIONS: [&str; 16] = [
    "idx", "cnt", "src", "dst", "dest", "buf", "tmp", "val", "num", "arr", "res", "ret", "msg",
    "ptr", "ctx", "cfg",
];
/// R8: built-ins that run code built at run time.
const CODE_RUNNERS: [&str; 4] = ["eval", "exec", "compile", "__import__"];
/// R8: built-ins that read or write an attribute by a name given at run time.
const ATTRIBUTE_BY_NAME: [&str; 3] = ["getattr", "setattr", "delattr"];
/// R8: special methods that make up attributes on the fly.
const ATTRIBUTE_HOOKS: [&str; 2] = ["__getattr__", "__getattribute__"];
/// R8: methods that write to the dict `globals()` or `locals()` returns.
const NAMESPACE_WRITES: [&str; 5] = ["update", "setdefault", "pop", "popitem", "clear"];
/// R6: calls that build a mutable collection.
const MUTABLE_BUILDERS: [&str; 10] = [
    "list",
    "dict",
    "set",
    "bytearray",
    "defaultdict",
    "deque",
    "OrderedDict",
    "Counter",
    "collections.defaultdict",
    "collections.deque",
];
/// R6: literals and comprehensions that build a mutable collection.
const MUTABLE_LITERALS: [&str; 6] = [
    "list",
    "dictionary",
    "set",
    "list_comprehension",
    "dictionary_comprehension",
    "set_comprehension",
];
/// R2: queue classes whose size is set by a `maxsize` argument.
const SIZED_QUEUES: [&str; 4] = ["Queue", "LifoQueue", "PriorityQueue", "JoinableQueue"];
/// R2: modules those queue classes come from.
const QUEUE_MODULES: [&str; 3] = ["queue", "asyncio", "multiprocessing"];

/// A function or method, as the walk found it.
#[derive(Debug)]
struct Function<'a> {
    /// `name`, or `Class.name` for a method.
    name: String,
    /// The bare name calls use.
    short_name: &'a str,
    /// The class it is a method of, by index into `classes`.
    class: Option<usize>,
    line_first: usize,
    line_last: usize,
    is_test: bool,
    assertion_count: usize,
    /// Calls by name: `f()` is (`f`, false), `self.f()` is (`f`, true).
    calls: Vec<(&'a str, bool)>,
    /// The `**kwargs` parameter's name, for S6.
    kwargs: Option<&'a str>,
    /// Whether a statement before this point assigned to an attribute of `self`, for S18.
    changed_self: bool,
    reported_s18: bool,
}

#[derive(Debug)]
struct Class<'a> {
    name: &'a str,
    is_test: bool,
}

/// What a byte range of the file is inside: a function or a class, by index.
#[derive(Debug, Clone, Copy)]
enum Scope {
    Function(usize),
    Class(usize),
}

/// A dict whose values are all functions or lambdas, if the names resolve to functions.
#[derive(Debug)]
struct DispatchCandidate<'a> {
    line: usize,
    column: usize,
    names: Vec<&'a str>,
}

pub struct Checker<'a, 'r> {
    source: &'r Source<'a>,
    imports: Imports<'a>,
    limits: &'r Limits,
    is_test_file: bool,
    pub comments: Vec<Comment<'a>>,
    pub findings: Vec<Finding>,
    functions: Vec<Function<'a>>,
    classes: Vec<Class<'a>>,
    /// The scopes around the node being visited, innermost last, with the byte each ends at.
    scopes: Vec<(Scope, usize)>,
    /// Assertions in non-test code outside any function.
    module_assertion_count: usize,
    /// Exception classes this file defines, with their lines, for S17.
    exception_classes: Vec<(&'a str, usize)>,
    /// The names this file raises.
    raised: Vec<&'a str>,
    dispatch_candidates: Vec<DispatchCandidate<'a>>,
    /// Names already reported for S9 and S10, so each is reported once.
    named: Vec<&'a str>,
}

impl<'a, 'r> Checker<'a, 'r> {
    pub fn new(
        source: &'r Source<'a>,
        imports: Imports<'a>,
        limits: &'r Limits,
        is_test_file: bool,
    ) -> Checker<'a, 'r> {
        Checker {
            source,
            imports,
            limits,
            is_test_file,
            comments: Vec::new(),
            findings: Vec::new(),
            functions: Vec::new(),
            classes: Vec::new(),
            scopes: Vec::new(),
            module_assertion_count: 0,
            exception_classes: Vec::new(),
            raised: Vec::new(),
            dispatch_candidates: Vec::new(),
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
            "function_definition" => self.enter_function(node),
            "class_definition" => self.enter_class(node),
            "assert_statement" => self.check_assert(node),
            "while_statement" => self.check_while(node),
            "call" => self.check_call(node),
            "global_statement" | "nonlocal_statement" => self.check_global(node),
            "expression_statement" => self.check_module_statement(node),
            "except_clause" => self.check_except(node),
            "not_operator" => self.check_not(node),
            "if_statement" => self.check_if_chain(node),
            "identifier" => self.check_any_name(node),
            "attribute" => self.check_any_attribute(node),
            "dictionary" => self.check_dispatch(node),
            "raise_statement" => self.check_raise(node),
            "assignment" | "augmented_assignment" => self.check_assignment(node),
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

    /// Test code: a test file, or anything inside a `test_*` function or a `Test*` class.
    fn in_test_code(&self) -> bool {
        self.is_test_file
            || self.scopes.iter().any(|&(scope, _)| match scope {
                Scope::Function(index) => self.functions[index].is_test,
                Scope::Class(index) => self.classes[index].is_test,
            })
    }

    fn enter_class(&mut self, node: Node<'_>) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node);
        let is_test = self.in_test_code() || name.starts_with("Test");
        if let Some(bases) = node.child_by_field_name("superclasses") {
            self.check_bases(name, Source::line(node), bases);
        }
        self.classes.push(Class { name, is_test });
        let index = self.classes.len() - 1;
        self.scopes.push((Scope::Class(index), node.end_byte()));
    }

    /// R8 for a metaclass; and notes an exception class, for S17.
    fn check_bases(&mut self, name: &'a str, line: usize, bases: Node<'_>) {
        let mut cursor = bases.walk();
        let mut has_base = false;
        for base in bases.named_children(&mut cursor) {
            if base.kind() == "keyword_argument" {
                let keyword = base.child_by_field_name("name").map(|node| self.text(node));
                if keyword == Some("metaclass") {
                    let message = format!("`{name}` has a metaclass; write the class plainly");
                    self.report("R8", base, message);
                }
            } else {
                has_base = true;
            }
        }
        let is_exception = name.ends_with("Error") || name.ends_with("Exception");
        if has_base && is_exception && !self.in_test_code() {
            self.exception_classes.push((name, line));
        }
    }

    fn enter_function(&mut self, node: Node<'_>) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let short_name = self.text(name_node);
        let class = match self.scopes.last() {
            Some(&(Scope::Class(index), _)) => Some(index),
            _ => None,
        };
        let name = match class {
            Some(index) => format!("{}.{short_name}", self.classes[index].name),
            None => short_name.to_owned(),
        };
        let is_test = self.in_test_code() || short_name.starts_with("test_");
        self.functions.push(Function {
            name,
            short_name,
            class,
            line_first: Source::line(node),
            line_last: Source::line_last(node),
            is_test,
            assertion_count: 0,
            calls: Vec::new(),
            kwargs: None,
            changed_self: false,
            reported_s18: false,
        });
        let index = self.functions.len() - 1;
        if class.is_some() && ATTRIBUTE_HOOKS.contains(&short_name) {
            let message = format!("`{short_name}` makes up attributes; declare them");
            self.report("R8", name_node, message);
        }
        self.check_name(short_name, name_node);
        let parameters = node
            .child_by_field_name("parameters")
            .map_or_else(Vec::new, |parameters| {
                super::signature::read(parameters, self.source)
            });
        self.functions[index].kwargs = parameters
            .iter()
            .find(|parameter| parameter.is_kwargs)
            .map(|parameter| parameter.name);
        self.scopes.push((Scope::Function(index), node.end_byte()));
        self.check_signature(node, index, &parameters);
    }

    /// R16, R15, S7, S11 and S9 on a function's parameters and return type.
    fn check_signature(
        &mut self,
        node: Node<'_>,
        index: usize,
        parameters: &[super::signature::Parameter<'a, '_>],
    ) {
        for parameter in parameters {
            self.check_name(parameter.name, parameter.node);
        }
        if self.functions[index].is_test {
            return;
        }
        let function = &self.functions[index];
        let is_method = function.class.is_some();
        let messages = super::signature::problems(
            &function.name,
            function.short_name,
            parameters,
            is_method,
            node.child_by_field_name("return_type").is_some(),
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
        let lower = name.to_ascii_lowercase();
        let lower = lower.trim_matches('_');
        if let Some(word) = lower.split('_').find(|word| ABBREVIATIONS.contains(word)) {
            let message = format!("`{name}`: `{word}` is an abbreviation; write the word out");
            self.report("S9", node, message);
        }
        if lower.starts_with("max_") || lower.starts_with("min_") {
            let message = format!("`{name}`: put `max` or `min` last");
            self.report("S10", node, message);
        }
    }

    fn check_assert(&mut self, node: Node<'_>) {
        let Some(condition) = node.named_child(0) else {
            return;
        };
        let operator = condition
            .child_by_field_name("operator")
            .map(|operator| self.text(operator));
        if condition.kind() == "boolean_operator" && operator == Some("and") {
            let message = "split `assert a and b` into one assertion per condition".to_owned();
            self.report("R12", node, message);
        }
        if let Some(reason) = self.tautology(condition) {
            self.report("R5", node, format!("assertion checks nothing: {reason}"));
            return;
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
        let text = self.text(condition);
        match condition.kind() {
            "true" => Some("`True` is always true"),
            "integer" if text != "0" => Some("a nonzero number is always true"),
            "string" => Some("a string is always true"),
            "comparison_operator" => self.comparison_tautology(condition),
            "boolean_operator" => {
                let right = condition.child_by_field_name("right")?;
                let operator = condition.child_by_field_name("operator")?;
                (self.text(operator) == "or" && right.kind() == "true")
                    .then_some("`or True` is always true")
            }
            _ => None,
        }
    }

    fn comparison_tautology(&self, condition: Node<'_>) -> Option<&'static str> {
        if condition.named_child_count() != 2 {
            return None;
        }
        let left = condition.named_child(0)?;
        let right = condition.named_child(1)?;
        let operator = self.text(condition)
            [left.end_byte() - condition.start_byte()..right.start_byte() - condition.start_byte()]
            .trim();
        let same_sides = self.text(left) == self.text(right);
        if same_sides && ["==", "is", "<=", ">="].contains(&operator) {
            return Some("both sides are the same");
        }
        let is_length = left.kind() == "call"
            && left
                .child_by_field_name("function")
                .is_some_and(|function| self.text(function) == "len");
        (is_length && operator == ">=" && self.text(right) == "0")
            .then_some("a length is never negative")
    }

    fn check_while(&mut self, node: Node<'_>) {
        let Some(condition) = node.child_by_field_name("condition") else {
            return;
        };
        let text = self.text(condition);
        if condition.kind() == "true" || text == "1" {
            let message = format!("`while {text}` never ends; loop over `range(LIMIT)`");
            self.report("R2", node, message);
        }
    }

    fn check_global(&mut self, node: Node<'_>) {
        if self.in_test_code() {
            return;
        }
        let keyword = if node.kind() == "global_statement" {
            "global"
        } else {
            "nonlocal"
        };
        let message = format!("`{keyword}` shares mutable state; pass it in and return it");
        self.report("R6", node, message);
    }

    /// R6: mutable state at module level.
    fn check_module_statement(&mut self, node: Node<'_>) {
        if self.is_test_file || node.parent().is_none_or(|parent| parent.kind() != "module") {
            return;
        }
        let Some(statement) = node.named_child(0) else {
            return;
        };
        let Some(left) = statement.child_by_field_name("left") else {
            return;
        };
        let name = self.text(left);
        if statement.kind() == "augmented_assignment" {
            self.report("R6", node, format!("`{name}` is rebound at module level"));
            return;
        }
        let Some(right) = statement.child_by_field_name("right") else {
            return;
        };
        let is_mutable = MUTABLE_LITERALS.contains(&right.kind())
            || (right.kind() == "call"
                && right
                    .child_by_field_name("function")
                    .is_some_and(|function| MUTABLE_BUILDERS.contains(&self.text(function))));
        if is_mutable && !["__all__", "__slots__"].contains(&name) {
            let message = format!(
                "module-level `{name}` is mutable; use a tuple, frozenset or MappingProxyType"
            );
            self.report("R6", node, message);
        }
    }

    fn check_except(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let Some(block) = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "block")
        else {
            return;
        };
        let Some(caught) = node.child_by_field_name("value") else {
            let message = "bare `except:` catches everything; name the exceptions".to_owned();
            self.report("R7", node, message);
            return;
        };
        if is_empty_body(block, self.source) {
            let message = "the `except` drops the error; handle it".to_owned();
            self.report("R7", node, message);
            return;
        }
        let caught = match caught.kind() {
            "as_pattern" => caught.named_child(0).unwrap_or(caught),
            _ => caught,
        };
        let catches_all = self
            .text(caught)
            .split(|character: char| !(character.is_alphanumeric() || character == '_'))
            .any(|word| word == "Exception" || word == "BaseException");
        if catches_all && !contains_kind(block, "raise_statement") {
            let message = "`except Exception` handles every error, new ones silently; name them";
            self.report("S16", node, message.to_owned());
        }
    }

    fn check_not(&mut self, node: Node<'_>) {
        let is_parenthesized = node
            .child_by_field_name("argument")
            .is_some_and(|argument| argument.kind() == "parenthesized_expression");
        if is_parenthesized {
            let message = "negated condition `not (...)`; state it positively".to_owned();
            self.report("S3", node, message);
        }
    }

    fn check_if_chain(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let elif_count = node
            .children_by_field_name("alternative", &mut cursor)
            .filter(|alternative| alternative.kind() == "elif_clause")
            .count();
        let branch_count = elif_count + 1;
        if branch_count >= 3 {
            let message = format!("`if`/`elif` chain of {branch_count} branches; consider `match`");
            self.report("S4", node, message);
        }
    }

    /// R9: `Any`, imported from `typing` under any name.
    fn check_any_name(&mut self, node: Node<'_>) {
        // In `typing.Any` the attribute is reported whole; `x.Any` is someone else's `Any`.
        let is_skipped = node.parent().is_some_and(|parent| {
            ["dotted_name", "aliased_import", "attribute"].contains(&parent.kind())
        });
        if is_skipped || self.in_test_code() {
            return;
        }
        let origin = self.imports.origin(self.text(node));
        if let Some((module, "Any")) = origin
            && ["typing", "typing_extensions"].contains(&module)
        {
            let message = "`Any` turns type checking off; name the type".to_owned();
            self.report("R9", node, message);
        }
    }

    fn check_any_attribute(&mut self, node: Node<'_>) {
        if self.text(node) == "typing.Any" && !self.in_test_code() {
            let message = "`Any` turns type checking off; name the type".to_owned();
            self.report("R9", node, message);
        }
    }

    /// R9: a dict of functions. Lambdas are certain now; names are checked at the end,
    /// once every function in the file is known.
    fn check_dispatch(&mut self, node: Node<'_>) {
        if self.in_test_code() {
            return;
        }
        let mut cursor = node.walk();
        let values: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|pair| pair.kind() == "pair")
            .filter_map(|pair| pair.child_by_field_name("value"))
            .collect();
        let is_candidate = values.len() >= 2
            && values
                .iter()
                .all(|value| ["lambda", "identifier"].contains(&value.kind()));
        if !is_candidate {
            return;
        }
        let names = values
            .iter()
            .filter(|value| value.kind() == "identifier")
            .map(|&value| self.text(value))
            .collect();
        self.dispatch_candidates.push(DispatchCandidate {
            line: Source::line(node),
            column: self.source.column(node),
            names,
        });
    }

    fn check_raise(&mut self, node: Node<'_>) {
        if let Some(raised) = node.named_child(0) {
            let target = match raised.kind() {
                "call" => raised.child_by_field_name("function").unwrap_or(raised),
                _ => raised,
            };
            let name = self.text(target).rsplit('.').next().unwrap_or("");
            self.raised.push(name);
        }
        let Some(index) = self.current_function() else {
            return;
        };
        let function = &mut self.functions[index];
        if function.changed_self && !function.reported_s18 && !function.is_test {
            function.reported_s18 = true;
            let message = "`raise` after changing `self`; do the work that can fail first";
            self.report("S18", node, message.to_owned());
        }
    }

    fn check_assignment(&mut self, node: Node<'_>) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        match left.kind() {
            "identifier" => self.check_name(self.text(left), left),
            "attribute" => self.check_attribute_assignment(node, left),
            _ => {}
        }
    }

    /// Notes a change to `self`, for S18, and reports monkeypatching (R8).
    fn check_attribute_assignment(&mut self, node: Node<'_>, left: Node<'_>) {
        let Some(object) = left.child_by_field_name("object") else {
            return;
        };
        let object_name = self.text(object);
        if object_name == "self" {
            if let Some(index) = self.current_function() {
                self.functions[index].changed_self = true;
            }
            return;
        }
        if object.kind() == "identifier"
            && self.imports.is_module(object_name)
            && !self.in_test_code()
        {
            let message = format!(
                "assigning to `{}` patches another module; pass it in instead",
                self.text(left)
            );
            self.report("R8", node, message);
        }
    }

    fn check_call(&mut self, node: Node<'_>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        let arguments = node.child_by_field_name("arguments");
        self.note_call(function);
        self.check_kwargs_passthrough(arguments);
        let name = match function.kind() {
            "identifier" | "attribute" => self.text(function),
            _ => return,
        };
        self.check_reflection_call(node, name, arguments);
        self.check_endless_call(node, function, name, arguments);
    }

    /// Records `f()` and `self.f()` for the recursion check.
    fn note_call(&mut self, function: Node<'_>) {
        let Some(index) = self.current_function() else {
            return;
        };
        let call = match function.kind() {
            "identifier" => Some((self.text(function), false)),
            "attribute" => {
                let object = function
                    .child_by_field_name("object")
                    .map(|node| self.text(node));
                let attribute = function
                    .child_by_field_name("attribute")
                    .map(|node| self.text(node));
                match (object, attribute) {
                    (Some("self" | "cls"), Some(attribute)) => Some((attribute, true)),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(call) = call {
            self.functions[index].calls.push(call);
        }
    }

    /// S6: `**kwargs` handed on unnamed.
    fn check_kwargs_passthrough(&mut self, arguments: Option<Node<'_>>) {
        let Some(arguments) = arguments else {
            return;
        };
        let Some(kwargs) = self
            .current_function()
            .and_then(|index| self.functions[index].kwargs)
        else {
            return;
        };
        let mut cursor = arguments.walk();
        let passed = arguments.named_children(&mut cursor).find(|argument| {
            argument.kind() == "dictionary_splat"
                && argument
                    .named_child(0)
                    .is_some_and(|inner| self.source.text_of(inner) == kwargs)
        });
        if let Some(argument) = passed {
            let message = format!("`**{kwargs}` passes options on unnamed; name each one");
            self.report("S6", argument, message);
        }
    }

    /// R8: code and attribute names chosen at run time.
    fn check_reflection_call(&mut self, node: Node<'_>, name: &str, arguments: Option<Node<'_>>) {
        if CODE_RUNNERS.contains(&name) {
            let message = format!("`{name}` runs code built at run time");
            self.report("R8", node, message);
        } else if ATTRIBUTE_BY_NAME.contains(&name) {
            let attribute = arguments.and_then(|arguments| arguments.named_child(1));
            if attribute.is_some_and(|attribute| attribute.kind() != "string") {
                let message = format!("`{name}` with a computed name; write the attribute");
                self.report("R8", node, message);
            }
        } else if name == "importlib.import_module" {
            let module = arguments.and_then(|arguments| arguments.named_child(0));
            if module.is_some_and(|module| module.kind() != "string") {
                let message = "`import_module` with a computed name; import it".to_owned();
                self.report("R8", node, message);
            }
        } else if (name == "globals" || name == "locals") && writes_namespace(node, self.source) {
            let message = format!("writing to `{name}()`; bind the names plainly");
            self.report("R8", node, message);
        }
    }

    /// R2: endless iterators and queues without a bound.
    fn check_endless_call(
        &mut self,
        node: Node<'_>,
        function: Node<'_>,
        name: &'a str,
        arguments: Option<Node<'_>>,
    ) {
        let (module, original) = match function.kind() {
            "attribute" => name.rsplit_once('.').unwrap_or(("", name)),
            _ => self.imports.origin(name).unwrap_or(("", name)),
        };
        let argument_count = arguments.map_or(0, |arguments| positional_count(arguments));
        if module == "itertools" {
            let endless = matches!(original, "count" | "cycle")
                || (original == "repeat" && argument_count < 2);
            // An argument to another call (`zip(items, count())`) is bounded there.
            let is_argument = node
                .parent()
                .is_some_and(|parent| parent.kind() == "argument_list");
            if endless && !is_argument {
                let message = format!("`{original}()` never ends; bound it with `islice`");
                self.report("R2", node, message);
            }
            return;
        }
        if self.in_test_code() {
            return;
        }
        let message = if QUEUE_MODULES.contains(&module) && SIZED_QUEUES.contains(&original) {
            (!has_bound(arguments, "maxsize", self.source))
                .then(|| format!("`{original}()` has no maxsize; give it one"))
        } else if QUEUE_MODULES.contains(&module) && original == "SimpleQueue" {
            Some("`SimpleQueue` has no bound; use a `Queue(maxsize=...)`".to_owned())
        } else if module == "collections" && original == "deque" && argument_count < 2 {
            (!has_bound(arguments, "maxlen", self.source))
                .then(|| "`deque()` has no maxlen; give it one".to_owned())
        } else {
            None
        };
        if let Some(message) = message {
            self.report("R2", node, message);
        }
    }

    /// The judgments that need the whole file.
    pub fn finish(&mut self) {
        self.check_functions();
        self.check_recursion();
        self.check_unraised_errors();
        self.check_dispatch_candidates();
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

    /// R1 within the file: calls by name to module functions, and `self.f()` to methods of
    /// the same class.
    fn check_recursion(&mut self) {
        let edges: Vec<Vec<usize>> = self
            .functions
            .iter()
            .map(|caller| {
                let mut callees: Vec<usize> = Vec::new();
                for &(name, through_self) in &caller.calls {
                    let found = self.functions.iter().position(|callee| {
                        callee.short_name == name
                            && match (through_self, callee.class) {
                                (true, Some(class)) => caller.class == Some(class),
                                (false, None) => true,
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

    /// S17: an exception class this file defines and never raises.
    fn check_unraised_errors(&mut self) {
        for &(name, line) in &self.exception_classes {
            if !self.raised.contains(&name) {
                let message = format!("`{name}` is never raised in this file");
                self.findings.push(Finding::at("S17", line, 1, message));
            }
        }
    }

    /// R9: dicts whose values are all lambdas or this file's functions.
    fn check_dispatch_candidates(&mut self) {
        for candidate in &self.dispatch_candidates {
            let all_functions = candidate.names.iter().all(|name| {
                self.functions
                    .iter()
                    .any(|function| function.class.is_none() && function.short_name == *name)
            });
            if all_functions {
                let message =
                    "a dict of functions is a dispatch table; `match` over an enum".to_owned();
                self.findings
                    .push(Finding::at("R9", candidate.line, candidate.column, message));
            }
        }
    }
}

/// A block of only `pass`, `...` and comments.
fn is_empty_body(block: Node<'_>, source: &Source<'_>) -> bool {
    let mut cursor = block.walk();
    block
        .named_children(&mut cursor)
        .all(|statement| match statement.kind() {
            "pass_statement" | "comment" => true,
            "expression_statement" => source.text_of(statement) == "...",
            _ => false,
        })
}

/// Whether a node of `kind` is anywhere under `node`.
fn contains_kind(node: Node<'_>, kind: &str) -> bool {
    let mut stack = vec![node];
    for _ in 0..=node.descendant_count() {
        let Some(current) = stack.pop() else {
            return false;
        };
        if current.kind() == kind {
            return true;
        }
        let mut cursor = current.walk();
        stack.extend(current.named_children(&mut cursor));
    }
    false
}

fn positional_count(arguments: Node<'_>) -> usize {
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .filter(|argument| {
            ![
                "keyword_argument",
                "dictionary_splat",
                "list_splat",
                "comment",
            ]
            .contains(&argument.kind())
        })
        .count()
}

/// Whether a queue's arguments give it a size: a first positional argument, or the keyword,
/// other than `0` or `None`, which mean no bound.
fn has_bound(arguments: Option<Node<'_>>, keyword: &str, source: &Source<'_>) -> bool {
    let Some(arguments) = arguments else {
        return false;
    };
    let mut cursor = arguments.walk();
    let value = arguments
        .named_children(&mut cursor)
        .find_map(|argument| match argument.kind() {
            "keyword_argument" => {
                let name = argument.child_by_field_name("name")?;
                (source.text_of(name) == keyword)
                    .then(|| argument.child_by_field_name("value"))
                    .flatten()
            }
            _ if keyword == "maxsize" && positional_count(arguments) > 0 => Some(argument),
            _ => None,
        });
    value.is_some_and(|value| !["0", "None"].contains(&source.text_of(value)))
}

/// Whether `globals()` or `locals()` at `call` is written to: assigned through a subscript,
/// or changed by a dict method.
fn writes_namespace(call: Node<'_>, source: &Source<'_>) -> bool {
    let Some(parent) = call.parent() else {
        return false;
    };
    match parent.kind() {
        "subscript" => parent.parent().is_some_and(|grandparent| {
            ["assignment", "augmented_assignment"].contains(&grandparent.kind())
                && grandparent
                    .child_by_field_name("left")
                    .is_some_and(|left| left.id() == parent.id())
        }),
        "attribute" => parent
            .child_by_field_name("attribute")
            .is_some_and(|attribute| NAMESPACE_WRITES.contains(&source.text_of(attribute))),
        _ => false,
    }
}
