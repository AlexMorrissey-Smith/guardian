//! One function as a graph of what it does to memory: each step takes, releases, uses or hands
//! on what a name holds, with an edge to every step that can come next. `defer` and `errdefer`
//! are written out at each way out of their block, as the compiler does.
//!
//! There are no types here. A name is a local variable, or a path of fields from one, such as
//! `self.items`. What can't be followed is [`Value::Unknown`], which no check accuses.
//!
//! R1 exception: lowering follows the nesting of the source by recursion, at most
//! [`DEPTH_MAX`] deep. It is listed in `PLAN.md`: an explicit stack would need every rule below
//! split at each operand.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::syntax::{children, line_of};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Deeper nesting than this, and the function isn't analysed.
const DEPTH_MAX: usize = 60;
/// More steps than this, and the function isn't analysed.
const STEPS_MAX: usize = 4_000;

const ALLOCATING: [&str; 8] = [
    "alloc",
    "allocSentinel",
    "alignedAlloc",
    "allocWithOptions",
    "dupe",
    "dupeZ",
    "dupeSentinel",
    "create",
];
/// Functions of `std` that allocate what they return with their first argument.
const ALLOCATING_STD: [&str; 6] = [
    "allocPrint",
    "allocPrintSentinel",
    "concat",
    "join",
    "joinZ",
    "replaceOwned",
];
const OPENING: [&str; 6] = [
    "openFile",
    "createFile",
    "openDir",
    "openFileAbsolute",
    "createFileAbsolute",
    "openDirAbsolute",
];
/// Parts of `std` that only look at what they are given.
const LOOKING: [&str; 9] = [
    "std.mem.",
    "std.debug.",
    "std.fmt.",
    "std.log.",
    "std.math.",
    "std.testing.",
    "std.ascii.",
    "std.unicode.",
    "log.",
];
/// Functions of `std.mem` that give back a part of what they are given.
const NARROWING: [&str; 8] = [
    "trim",
    "trimStart",
    "trimEnd",
    "trimLeft",
    "trimRight",
    "sliceTo",
    "span",
    "asBytes",
];
/// Methods that only look at their arguments, whatever they belong to.
const LOOKING_METHODS: [&str; 9] = [
    "print",
    "writeAll",
    "writeSliceEndian",
    "writeInt",
    "readSliceAll",
    "readNoEof",
    "readAll",
    "update",
    "eql",
];
const SAME_POINTER: [&str; 6] = [
    "@ptrCast",
    "@alignCast",
    "@constCast",
    "@volatileCast",
    "@as",
    "@addrSpaceCast",
];
/// An allocator with one of these in its name frees everything at once.
const FREES_AT_ONCE: [&str; 5] = ["arena", "scratch", "fixedbuffer", "fba", "temp"];

/// An index into [`Graph::places`].
pub type Place = usize;
/// An index into [`Graph::steps`].
pub type Step = usize;

/// How something is given back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Release {
    Free,
    Destroy,
    Close,
    Deinit,
}

/// What an expression gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Unknown,
    Null,
    Bool(bool),
    Place(Place),
    /// New memory or an open file, with the argument or variable it was made with.
    Owned {
        how: Release,
        allocator: String,
    },
    /// Something that holds each of these.
    Holds(Vec<Place>),
    /// What the call at this step returned.
    Returned(Step),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Assign {
        place: Place,
        value: Value,
    },
    Use(Place),
    Release {
        place: Place,
        how: Release,
        allocator: String,
    },
    /// Something guardian can't follow has it now.
    Lose(Place),
    /// This gets a new value through a pointer, or a field of it does.
    Renew(Place),
    Call {
        /// As written, such as `geometry.Rect.init` or `self.grow`.
        path: String,
        arguments: Vec<Value>,
        /// What is before the last `.`, when it is a variable.
        receiver: Option<Place>,
    },
    AssumeNull(Place, bool),
    /// This variable is true, or false.
    AssumeIs(Place, bool),
    /// A condition made only of names, by its text.
    Assume(String, bool),
    Return(Value),
    Exit {
        is_error: bool,
    },
}

#[derive(Debug)]
pub struct Stage {
    pub action: Action,
    pub line: usize,
    /// The line of the `defer` this was written out from.
    pub deferred: Option<usize>,
    pub next: Vec<Step>,
}

#[derive(Debug, Default)]
pub struct Graph {
    pub steps: Vec<Stage>,
    pub places: Vec<String>,
    pub parameters: Vec<Place>,
}

impl Graph {
    /// Whether what is at `place` outlasts the function: a field of a parameter.
    pub fn is_outside(&self, place: Place) -> bool {
        let path = &self.places[place];
        path.split_once('.').is_some_and(|(root, _)| {
            self.parameters
                .iter()
                .any(|&parameter| self.places[parameter] == root)
        })
    }
}

/// None when it is too long or too deep to analyse.
pub fn graph(function: Node<'_>, text: &str) -> Option<Graph> {
    let body = function.child_by_field_name("body")?;
    let mut lowering = Lowering {
        text,
        graph: Graph::default(),
        known: HashMap::new(),
        at: None,
        scopes: Vec::new(),
        errors: HashSet::new(),
        arenas: HashSet::new(),
        changing: HashSet::new(),
        addressed: HashSet::new(),
        line: line_of(function),
        deferred: None,
        depth: 0,
        has_failed: false,
    };
    let start = lowering.step(Action::Nothing);
    lowering.at = Some(start);
    for parameter in children(function)
        .into_iter()
        .filter(|child| child.kind() == "parameters")
        .flat_map(children)
        .filter(|child| child.kind() == "parameter")
    {
        let name = parameter.child_by_field_name("name");
        let name = name.map_or("_", |name| &text[name.byte_range()]);
        let place = lowering.declare(name);
        lowering.graph.parameters.push(place);
    }
    lowering.find_changing(body);
    lowering.block(body);
    lowering.line = function.end_position().row + 1;
    lowering.leave(false);
    (!lowering.has_failed).then_some(lowering.graph)
}

#[derive(Debug, Clone, Default)]
struct Scope<'t> {
    label: Option<String>,
    is_loop: bool,
    /// Where `break` goes, with the place for its value, and where `continue` goes.
    exit: Option<(Step, Option<Place>)>,
    again: Option<Step>,
    /// Each deferred statement, and whether only an error runs it.
    deferred: Vec<(Node<'t>, bool)>,
}

struct Lowering<'a, 't> {
    text: &'a str,
    graph: Graph,
    /// Each local name, and each path from one, that has been seen.
    known: HashMap<String, Place>,
    /// The last step, or None after one that nothing follows.
    at: Option<Step>,
    scopes: Vec<Scope<'t>>,
    /// Names that hold an error.
    errors: HashSet<&'a str>,
    /// Names of allocators that free everything at once, and of what makes them.
    arenas: HashSet<&'a str>,
    /// Names assigned to after they are declared, or whose address is taken.
    changing: HashSet<&'a str>,
    /// Names whose address is taken, so that they can change unseen.
    addressed: HashSet<&'a str>,
    line: usize,
    deferred: Option<usize>,
    depth: usize,
    has_failed: bool,
}

impl<'a, 't> Lowering<'a, 't> {
    fn word(&self, node: Node<'_>) -> &'a str {
        &self.text[node.byte_range()]
    }

    /// A step that nothing leads to yet.
    fn step(&mut self, action: Action) -> Step {
        if self.graph.steps.len() >= STEPS_MAX {
            self.has_failed = true;
            return 0;
        }
        self.graph.steps.push(Stage {
            action,
            line: self.line,
            deferred: self.deferred,
            next: Vec::new(),
        });
        self.graph.steps.len() - 1
    }

    /// The next step. Code that can't be reached adds none.
    fn push(&mut self, action: Action) -> Option<Step> {
        let from = self.at?;
        let step = self.step(action);
        self.graph.steps[from].next.push(step);
        self.at = Some(step);
        self.at
    }

    fn join(&mut self) -> Step {
        self.step(Action::Nothing)
    }

    /// Goes on from `to`, as well as from wherever else leads there.
    fn link(&mut self, to: Step) {
        if let Some(from) = self.at.take() {
            self.graph.steps[from].next.push(to);
        }
    }

    fn place(&mut self, path: &str) -> Place {
        if let Some(&place) = self.known.get(path) {
            return place;
        }
        self.graph.places.push(path.to_owned());
        let place = self.graph.places.len() - 1;
        self.known.insert(path.to_owned(), place);
        place
    }

    fn declare(&mut self, name: &str) -> Place {
        let place = self.place(name);
        self.push(Action::Assign {
            place,
            value: Value::Unknown,
        });
        place
    }

    /// A place for a value that has no name. No name in Zig starts with a `$`.
    fn temporary(&mut self) -> Place {
        let name = format!("${}", self.graph.places.len());
        self.place(&name)
    }

    fn assign(&mut self, place: Place, value: Value) {
        self.push(Action::Assign { place, value });
    }

    /// The value is looked at and goes no further.
    fn consume(&mut self, value: Value) {
        match value {
            Value::Place(place) => {
                self.push(Action::Use(place));
            }
            Value::Holds(places) => {
                for place in places {
                    self.push(Action::Use(place));
                }
            }
            Value::Unknown
            | Value::Null
            | Value::Bool(_)
            | Value::Owned { .. }
            | Value::Returned(_) => {}
        }
    }

    /// Names whose value a condition can't be remembered for.
    fn find_changing(&mut self, body: Node<'_>) {
        let mut stack = vec![body];
        while let Some(node) = stack.pop() {
            let parts = children(node);
            let changed = match node.kind() {
                "assignment_expression" => node.child_by_field_name("left"),
                "unary_expression" if self.word(node).starts_with('&') => {
                    node.child_by_field_name("argument")
                }
                "variable_declaration" if !is_declaration(&parts) => parts.first().copied(),
                _ => None,
            };
            if let Some(changed) = changed.filter(|changed| changed.kind() == "identifier") {
                self.changing.insert(self.word(changed));
                if node.kind() == "unary_expression" {
                    self.addressed.insert(self.word(changed));
                }
            }
            stack.extend(parts);
        }
    }

    fn block(&mut self, block: Node<'t>) {
        self.scopes.push(Scope::default());
        self.statements(block);
        self.close_scope();
    }

    fn statements(&mut self, block: Node<'t>) {
        for statement in children(block).into_iter().filter(is_part) {
            let value = self.expression(statement);
            self.consume(value);
        }
    }

    /// The end of a block, reached by going on past its last statement.
    fn close_scope(&mut self) {
        self.run_deferred(self.scopes.len() - 1, false);
        self.scopes.pop();
    }

    /// Writes out what is deferred in each scope from the innermost to the one at `down_to`.
    fn run_deferred(&mut self, down_to: usize, is_error: bool) {
        let scopes = self.scopes.clone();
        let outer = (self.deferred, self.line);
        for index in (down_to..scopes.len()).rev() {
            let deferred = &scopes[index].deferred;
            for (done, &(node, only_errors)) in deferred.iter().enumerate().rev() {
                if only_errors && !is_error || self.at.is_none() {
                    continue;
                }
                self.scopes.truncate(index + 1);
                self.scopes[index].deferred.truncate(done);
                // A deferred statement can't leave the scopes around it.
                self.deferred = outer.0.or(Some(line_of(node)));
                let body = children(node).into_iter().rfind(is_part);
                if let Some(body) = body {
                    self.scopes.push(Scope::default());
                    let value = self.expression(body);
                    self.consume(value);
                    let inner = self.scopes.len() - 1;
                    // Its own deferred statements are in a block of its own, closed already.
                    self.scopes.truncate(inner);
                }
            }
        }
        (self.deferred, self.line) = outer;
        self.scopes = scopes;
    }

    /// Out of the function.
    fn leave(&mut self, is_error: bool) {
        self.run_deferred(0, is_error);
        self.push(Action::Exit { is_error });
        self.at = None;
    }

    fn expression(&mut self, node: Node<'t>) -> Value {
        if self.depth >= DEPTH_MAX {
            self.has_failed = true;
        }
        if self.has_failed || self.at.is_none() {
            return Value::Unknown;
        }
        self.depth += 1;
        let outer = self.line;
        if self.deferred.is_none() {
            self.line = line_of(node);
        }
        let value = self.lower(node);
        self.line = outer;
        self.depth -= 1;
        value
    }

    fn lower(&mut self, node: Node<'t>) -> Value {
        match node.kind() {
            "identifier" => self
                .known
                .get(self.word(node))
                .map_or(Value::Unknown, |&place| Value::Place(place)),
            "null" => Value::Null,
            "boolean" => Value::Bool(self.word(node) == "true"),
            "field_expression" => self.field(node),
            "index_expression" => self.index(node),
            "dereference_expression" | "null_coercion_expression" => {
                let value = self.first(node);
                if node.kind() == "null_coercion_expression"
                    && let Value::Place(place) = value
                {
                    self.push(Action::AssumeNull(place, false));
                    return value;
                }
                self.consume(value);
                Value::Unknown
            }
            "parenthesized_expression"
            | "expression_statement"
            | "block_expression"
            | "nosuspend_expression"
            | "nosuspend_statement" => self.first(node),
            "unary_expression" => self.unary(node),
            "block" => {
                self.block(node);
                Value::Unknown
            }
            "labeled_statement" | "labeled_type_expression" => self.labelled(node),
            "variable_declaration" => {
                self.variable(node);
                Value::Unknown
            }
            "assignment_expression" => {
                self.assignment(node);
                Value::Unknown
            }
            "defer_statement" | "errdefer_statement" => {
                let only_errors = node.kind() == "errdefer_statement";
                if let Some(scope) = self.scopes.last_mut() {
                    scope.deferred.push((node, only_errors));
                }
                Value::Unknown
            }
            "call_expression" => self.call(node),
            "builtin_function" => self.builtin(node),
            "try_expression" => {
                let value = self.first(node);
                let before = self.at;
                self.leave(true);
                self.at = before;
                value
            }
            "catch_expression" | "binary_expression" => self.binary(node),
            "if_statement" | "if_expression" => self.branch(node, None),
            "switch_expression" => self.switch(node, false),
            "while_statement" | "while_expression" => self.loop_while(node, None),
            "for_statement" | "for_expression" => self.loop_for(node, None),
            "return_expression" => {
                self.give_back(node);
                Value::Unknown
            }
            "break_expression" | "continue_expression" => {
                self.jump(node);
                Value::Unknown
            }
            "unreachable" => {
                self.at = None;
                Value::Unknown
            }
            "struct_initializer" | "anonymous_struct_initializer" | "initializer_list" => {
                self.initializer(node)
            }
            // `!ready`, which the grammar takes for a type.
            "error_union_type" => {
                let value = self.first(node);
                self.consume(value);
                Value::Unknown
            }
            "range_expression" | "arguments" => {
                for child in named(node) {
                    let value = self.expression(child);
                    self.consume(value);
                }
                Value::Unknown
            }
            // Types, literals, and what runs in the compiler.
            _ => Value::Unknown,
        }
    }

    fn first(&mut self, node: Node<'t>) -> Value {
        named(node)
            .first()
            .map_or(Value::Unknown, |&child| self.expression(child))
    }

    fn field(&mut self, node: Node<'t>) -> Value {
        let (Some(object), Some(member)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("member"),
        ) else {
            return Value::Unknown;
        };
        let value = self.expression(object);
        let Value::Place(place) = value else {
            self.consume(value);
            return Value::Unknown;
        };
        match self.word(member) {
            // A slice's own length and pointer are still there when its memory isn't.
            "ptr" => Value::Place(place),
            "len" => Value::Unknown,
            member => {
                self.push(Action::Use(place));
                let path = format!("{}.{member}", self.graph.places[place]);
                Value::Place(self.place(&path))
            }
        }
    }

    fn index(&mut self, node: Node<'t>) -> Value {
        let Some(object) = node.child_by_field_name("object") else {
            return Value::Unknown;
        };
        let value = self.expression(object);
        let index = node.child_by_field_name("index");
        if let Some(index) = index {
            let at = self.expression(index);
            self.consume(at);
        }
        self.consume(value.clone());
        let is_slice = index.is_some_and(|index| index.kind() == "range_expression");
        if is_slice { value } else { Value::Unknown }
    }

    fn unary(&mut self, node: Node<'t>) -> Value {
        let Some(argument) = node.child_by_field_name("argument") else {
            return Value::Unknown;
        };
        let value = self.expression(argument);
        if self.word(node).starts_with('&') {
            return match value {
                // Whoever has the address can change the variable, or keep it.
                Value::Place(place) => {
                    self.push(Action::Use(place));
                    self.push(Action::Lose(place));
                    Value::Unknown
                }
                Value::Holds(_)
                | Value::Unknown
                | Value::Null
                | Value::Bool(_)
                | Value::Owned { .. }
                | Value::Returned(_) => value,
            };
        }
        self.consume(value);
        Value::Unknown
    }

    fn initializer(&mut self, node: Node<'t>) -> Value {
        let mut held = Vec::new();
        for child in named(node) {
            // `.name = value` in a list is written as an assignment.
            let child = match child.kind() {
                "assignment_expression" | "field_initializer" => child
                    .child_by_field_name("right")
                    .or_else(|| named(child).pop()),
                _ => Some(child),
            };
            let Some(child) = child else {
                continue;
            };
            let value = self.expression(child);
            held.extend(self.held(value));
        }
        if held.is_empty() {
            Value::Unknown
        } else {
            Value::Holds(held)
        }
    }

    /// The places in a value. What was just made gets one.
    fn held(&mut self, value: Value) -> Vec<Place> {
        match value {
            Value::Unknown | Value::Null | Value::Bool(_) => Vec::new(),
            Value::Place(place) => vec![place],
            Value::Holds(places) => places,
            Value::Owned { .. } | Value::Returned(_) => {
                let place = self.temporary();
                self.assign(place, value);
                vec![place]
            }
        }
    }

    fn variable(&mut self, node: Node<'t>) {
        let parts = children(node);
        let Some(equals) = parts.iter().position(|part| part.kind() == "=") else {
            return;
        };
        let Some(&source) = parts[equals + 1..].iter().find(|part| is_part(part)) else {
            return;
        };
        let value = self.expression(source);
        let is_new = is_declaration(&parts);
        let targets: Vec<Node<'t>> = parts[..equals]
            .iter()
            .enumerate()
            .filter(|&(index, part)| {
                // Not the type, after a `:`.
                is_part(part) && (index == 0 || parts[index - 1].kind() != ":")
            })
            .map(|(_, &part)| part)
            .filter(|part| !matches!(part.kind(), "byte_alignment" | "link_section"))
            .collect();
        match targets[..] {
            [target] if is_new => {
                let name = self.word(target);
                let initial = self.word(source).to_lowercase();
                let is_at_once = FREES_AT_ONCE.iter().any(|word| initial.contains(word))
                    || initial
                        .split('.')
                        .next()
                        .is_some_and(|root| self.arenas.contains(root));
                if is_at_once {
                    self.arenas.insert(name);
                }
                let place = self.place(name);
                self.assign(place, value);
            }
            [target] => self.store(target, value),
            _ => {
                // `const a, const b = pair;`
                for held in self.held(value) {
                    self.push(Action::Lose(held));
                }
                for target in targets {
                    if target.kind() == "identifier" {
                        self.declare(self.word(target));
                    }
                }
            }
        }
    }

    fn assignment(&mut self, node: Node<'t>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let value = self.expression(right);
        let operator = node.child_by_field_name("operator");
        if operator.is_some_and(|operator| operator.kind() == "=") {
            self.store(left, value);
        } else {
            self.consume(value);
            let old = self.expression(left);
            self.consume(old);
        }
    }

    fn store(&mut self, target: Node<'t>, value: Value) {
        if self.word(target) == "_" {
            return self.consume(value); // `_ = value;`
        }
        if target.kind() == "dereference_expression" {
            // `self.* = undefined` gives every field a new value.
            let held = self.held(value);
            if let Some(&pointer) = named(target).first()
                && let Value::Place(place) = self.expression(pointer)
            {
                self.push(Action::Renew(place));
            }
            for place in held {
                self.push(Action::Lose(place));
            }
            return;
        }
        let object = target.child_by_field_name("object");
        let into = if let Some(object) = object.filter(|_| target.kind() == "field_expression") {
            let holder = self.expression(object);
            if let Value::Place(place) = holder {
                self.push(Action::Renew(place));
                let member = target.child_by_field_name("member");
                let member = member.map_or("", |member| self.word(member));
                let path = format!("{}.{member}", self.graph.places[place]);
                Value::Place(self.place(&path))
            } else {
                self.consume(holder);
                Value::Unknown
            }
        } else if target.kind() == "identifier" {
            self.expression(target)
        } else {
            let into = self.expression(target);
            self.consume(into);
            Value::Unknown
        };
        if let Value::Place(place) = into {
            self.assign(place, value);
        } else {
            for place in self.held(value) {
                self.push(Action::Lose(place));
            }
        }
    }

    fn call(&mut self, node: Node<'t>) -> Value {
        let Some(function) = node.child_by_field_name("function") else {
            return Value::Unknown;
        };
        let path = self.word(function);
        let name = path.rsplit('.').next().unwrap_or(path);
        let object = function
            .child_by_field_name("object")
            .filter(|_| function.kind() == "field_expression");
        let receiver = match object.map(|object| self.expression(object)) {
            Some(Value::Place(place)) => Some(place),
            Some(value) => {
                self.consume(value);
                None
            }
            None => None,
        };
        let mut arguments = Vec::new();
        let mut words = Vec::new();
        for argument in named(node).into_iter().skip(1) {
            words.push(self.word(argument));
            let value = self.expression(argument);
            arguments.push(match value {
                // What an argument makes is in the caller's hands until the call has it.
                Value::Owned { .. } | Value::Returned(_) => Value::Holds(self.held(value)),
                Value::Unknown
                | Value::Null
                | Value::Bool(_)
                | Value::Place(_)
                | Value::Holds(_) => value,
            });
        }
        if self.at.is_none() {
            return Value::Unknown;
        }
        let giver = path.strip_suffix(name).unwrap_or("").trim_end_matches('.');
        if let Some(value) = self.known_call(node, name, giver, receiver, &arguments, &words) {
            return value;
        }
        let is_looking = LOOKING.iter().any(|prefix| path.starts_with(prefix))
            || object.is_some() && LOOKING_METHODS.contains(&name);
        if is_looking {
            let narrowed = NARROWING.contains(&name);
            let mut places = Vec::new();
            for argument in arguments {
                places.extend(self.held(argument.clone()));
                self.consume(argument);
            }
            return if narrowed && !places.is_empty() {
                Value::Holds(places)
            } else {
                Value::Unknown
            };
        }
        if matches!(
            path,
            "std.process.exit" | "std.process.fatal" | "std.debug.panic"
        ) {
            self.at = None;
            return Value::Unknown;
        }
        let call = self.push(Action::Call {
            path: path.to_owned(),
            arguments,
            receiver,
        });
        call.map_or(Value::Unknown, Value::Returned)
    }

    /// Calls known by their names: those that make something, and those that give it back.
    fn known_call(
        &mut self,
        node: Node<'t>,
        name: &str,
        giver: &str,
        receiver: Option<Place>,
        arguments: &[Value],
        words: &[&'a str],
    ) -> Option<Value> {
        let frees_at_once = |allocator: &str, arenas: &HashSet<&str>| {
            let root = allocator.split('.').next().unwrap_or("");
            frees_at_once(allocator) || arenas.contains(root)
        };
        let owned = |how, allocator: &str| Value::Owned {
            how,
            allocator: allocator.to_owned(),
        };
        if is_allocator(giver) {
            if ALLOCATING.contains(&name) {
                for argument in arguments {
                    self.consume(argument.clone());
                }
                let is_tracked = !frees_at_once(giver, &self.arenas);
                let how = if name == "create" {
                    Release::Destroy
                } else {
                    Release::Free
                };
                return Some(if is_tracked {
                    owned(how, giver)
                } else {
                    Value::Unknown
                });
            }
            if matches!(name, "free" | "destroy") {
                if let (Some(Value::Place(place)), false) =
                    (arguments.first(), frees_at_once(giver, &self.arenas))
                {
                    let how = if name == "free" {
                        Release::Free
                    } else {
                        Release::Destroy
                    };
                    self.push(Action::Release {
                        place: *place,
                        how,
                        allocator: giver.to_owned(),
                    });
                }
                return Some(Value::Unknown);
            }
        }
        let first = words.first().copied().unwrap_or("");
        if giver.starts_with("std.") && ALLOCATING_STD.contains(&name) && is_allocator(first) {
            for argument in arguments {
                self.consume(argument.clone());
            }
            return Some(if frees_at_once(first, &self.arenas) {
                Value::Unknown
            } else {
                owned(Release::Free, first)
            });
        }
        if OPENING.contains(&name) && node.parent().is_some_and(|p| p.kind() == "try_expression") {
            return Some(owned(Release::Close, ""));
        }
        let how = match name {
            "deinit" => Release::Deinit,
            "close" if words.iter().all(|word| word.ends_with("io")) => Release::Close,
            _ => return None,
        };
        let place = receiver?;
        self.push(Action::Release {
            place,
            how,
            allocator: String::new(),
        });
        Some(Value::Unknown)
    }

    fn builtin(&mut self, node: Node<'t>) -> Value {
        let parts = named(node);
        let Some(&name) = parts.first() else {
            return Value::Unknown;
        };
        let name = self.word(name);
        let arguments = parts.get(1).map_or_else(Vec::new, |&list| named(list));
        if name == "@panic" || name == "@compileError" {
            self.at = None;
            return Value::Unknown;
        }
        let mut last = Value::Unknown;
        for argument in arguments {
            self.consume(std::mem::replace(&mut last, Value::Unknown));
            last = self.expression(argument);
        }
        if SAME_POINTER.contains(&name) {
            return last;
        }
        if name == "@call" || name == "@fieldParentPtr" {
            for place in self.held(last) {
                self.push(Action::Lose(place));
            }
            return Value::Unknown;
        }
        self.consume(last);
        Value::Unknown
    }

    fn give_back(&mut self, node: Node<'t>) {
        let Some(&returned) = named(node).first() else {
            self.leave(false);
            return;
        };
        let is_error = returned.kind() == "error_type"
            || returned.kind() == "identifier" && self.errors.contains(self.word(returned));
        // `return if (full) error.Full else item;` leaves by each branch.
        let value = self.expression(returned);
        self.push(Action::Return(value));
        self.leave(is_error);
    }

    fn jump(&mut self, node: Node<'t>) {
        let mut label = None;
        let mut value = Value::Unknown;
        for child in named(node) {
            if child.kind() == "break_label" {
                label = named(child).first().map(|&name| self.word(name));
            } else {
                value = self.expression(child);
            }
        }
        let target = self.scopes.iter().rposition(|scope| match label {
            Some(label) => scope.label.as_deref() == Some(label),
            None => scope.is_loop,
        });
        let Some(target) = target else {
            self.has_failed = true; // A labelled switch's `continue :state`.
            return;
        };
        if node.kind() == "continue_expression" {
            let Some(again) = self.scopes[target].again else {
                self.has_failed = true;
                return;
            };
            self.run_deferred(target + 1, false);
            return self.link(again);
        }
        let Some((exit, place)) = self.scopes[target].exit else {
            self.has_failed = true;
            return;
        };
        match place {
            Some(place) => self.assign(place, value),
            None => self.consume(value),
        }
        // A block's own deferred statements run too; a loop's body is a scope inside it.
        let from = if self.scopes[target].is_loop {
            target + 1
        } else {
            target
        };
        self.run_deferred(from, false);
        self.link(exit);
    }

    /// `name: { ... break :name value; }`, and the statements the grammar wraps the same way.
    fn labelled(&mut self, node: Node<'t>) -> Value {
        let mut label = None;
        let mut value = Value::Unknown;
        for child in named(node) {
            match child.kind() {
                "block_label" => {
                    label = named(child).first().map(|&name| self.word(name).to_owned());
                }
                "block" if label.is_some() => {
                    let exit = self.join();
                    let result = self.temporary();
                    self.scopes.push(Scope {
                        label: label.take(),
                        exit: Some((exit, Some(result))),
                        ..Scope::default()
                    });
                    self.statements(child);
                    self.close_scope();
                    self.link(exit);
                    self.arrive(exit);
                    value = Value::Place(result);
                }
                "while_statement" | "while_expression" => {
                    value = self.loop_while(child, label.take());
                }
                "for_statement" | "for_expression" => value = self.loop_for(child, label.take()),
                "switch_expression" => value = self.switch(child, label.take().is_some()),
                _ => value = self.expression(child),
            }
        }
        value
    }

    /// Goes on from a join, if anything leads to it.
    fn arrive(&mut self, join: Step) {
        let is_reached = self
            .graph
            .steps
            .iter()
            .any(|step| step.next.contains(&join));
        self.at = is_reached.then_some(join);
    }

    /// Lowers `node` from here on into `result`, and goes on at `join`.
    fn arm(&mut self, node: Node<'t>, result: Place, join: Step) {
        let value = self.expression(node);
        if value != Value::Unknown {
            self.assign(result, value);
        }
        self.link(join);
    }

    fn binary(&mut self, node: Node<'t>) -> Value {
        let parts = children(node);
        let operator = parts
            .iter()
            .position(|part| node.kind() == "catch_expression" && part.kind() == "catch");
        let operator = operator.or_else(|| {
            let named = node.child_by_field_name("operator")?;
            parts.iter().position(|part| part.id() == named.id())
        });
        let Some(operator) = operator else {
            return Value::Unknown;
        };
        let kind = parts[operator].kind();
        if matches!(kind, "and" | "or") {
            let join = self.join();
            for side in self.condition(node).into_iter().flatten() {
                self.at = Some(side);
                self.link(join);
            }
            self.arrive(join);
            return Value::Unknown;
        }
        let Some(&left) = parts[..operator].iter().find(|part| is_part(part)) else {
            return Value::Unknown;
        };
        let Some(&right) = parts.iter().rfind(|part| is_part(part)) else {
            return Value::Unknown;
        };
        let value = self.expression(left);
        if !matches!(kind, "catch" | "orelse") {
            // Comparing a pointer, with `null` or another, doesn't use what it points to.
            let is_comparison = matches!(kind, "==" | "!=");
            if !is_comparison {
                self.consume(value);
            }
            let other = self.expression(right);
            if !is_comparison {
                self.consume(other);
            }
            return Value::Unknown;
        }
        self.otherwise(value, right, &parts[operator..], kind == "orelse")
    }

    /// What follows `catch` or `orelse`, beside the value there is without it.
    fn otherwise(
        &mut self,
        value: Value,
        right: Node<'t>,
        parts: &[Node<'t>],
        is_optional: bool,
    ) -> Value {
        let fork = self.at;
        let tested = if let Value::Place(place) = value {
            is_optional.then_some(place)
        } else {
            None
        };
        if let Some(place) = tested {
            self.push(Action::AssumeNull(place, true));
        }
        if let Some(payload) = parts.iter().find(|part| part.kind() == "payload") {
            self.captures(*payload, &Value::Unknown, !is_optional);
        }
        let other = self.expression(right);
        let after = self.at;
        self.at = fork;
        if let Some(place) = tested {
            self.push(Action::AssumeNull(place, false));
        }
        let Some(after) = after else {
            return value;
        };
        let result = self.temporary();
        let join = self.join();
        self.assign(result, value);
        self.link(join);
        self.at = Some(after);
        self.assign(result, other);
        self.link(join);
        self.at = Some(join);
        Value::Place(result)
    }

    fn captures(&mut self, payload: Node<'t>, value: &Value, is_error: bool) {
        let names: Vec<Node<'t>> = named(payload)
            .into_iter()
            .filter(|name| name.kind() == "identifier")
            .collect();
        let is_pointer = self.word(payload).contains('*');
        for (index, &name) in names.iter().enumerate() {
            let word = self.word(name);
            if word == "_" {
                continue;
            }
            if is_error {
                self.errors.insert(word);
            }
            let place = self.place(word);
            let value = if index == 0 && !is_pointer {
                value.clone()
            } else {
                Value::Unknown
            };
            self.assign(place, value);
        }
    }

    /// Where a condition leads when it is true, and when it is false.
    fn condition(&mut self, node: Node<'t>) -> [Option<Step>; 2] {
        let inner = named(node);
        match node.kind() {
            "parenthesized_expression" if inner.len() == 1 => return self.condition(inner[0]),
            "error_union_type" if inner.len() == 1 && self.word(node).starts_with('!') => {
                let [yes, no] = self.condition(inner[0]);
                return [no, yes];
            }
            "boolean" => {
                let at = self.at;
                return if self.word(node) == "true" {
                    [at, None]
                } else {
                    [None, at]
                };
            }
            "binary_expression" if inner.len() == 2 => {
                let operator = node.child_by_field_name("operator");
                match operator.map_or("", |operator| operator.kind()) {
                    joined @ ("and" | "or") => {
                        let is_and = joined == "and";
                        let [yes, no] = self.condition(inner[0]);
                        let (goes_on, stops) = if is_and { (yes, no) } else { (no, yes) };
                        self.at = goes_on;
                        let [second_yes, second_no] = if goes_on.is_some() {
                            self.condition(inner[1])
                        } else {
                            [None, None]
                        };
                        let (same, other) = if is_and {
                            (second_no, second_yes)
                        } else {
                            (second_yes, second_no)
                        };
                        let join = self.join();
                        for side in [stops, same] {
                            self.at = side;
                            self.link(join);
                        }
                        self.arrive(join);
                        let either = self.at;
                        return if is_and {
                            [other, either]
                        } else {
                            [either, other]
                        };
                    }
                    equality @ ("==" | "!=") if inner[1].kind() == "null" => {
                        if let Value::Place(place) = self.expression(inner[0]) {
                            let is_null = self.sides(
                                Action::AssumeNull(place, true),
                                Action::AssumeNull(place, false),
                            );
                            return if equality == "==" {
                                is_null
                            } else {
                                [is_null[1], is_null[0]]
                            };
                        }
                        return [self.at, self.at];
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let value = self.expression(node);
        if let Value::Place(place) = value
            && node.kind() == "identifier"
            && !self.addressed.contains(self.word(node))
        {
            return self.sides(
                Action::AssumeIs(place, true),
                Action::AssumeIs(place, false),
            );
        }
        self.consume(value);
        match self.remembered(node) {
            Some(text) => self.sides(
                Action::Assume(text.clone(), true),
                Action::Assume(text, false),
            ),
            None => [self.at, self.at],
        }
    }

    fn sides(&mut self, yes: Action, no: Action) -> [Option<Step>; 2] {
        let fork = self.at;
        let yes = self.push(yes);
        self.at = fork;
        let no = self.push(no);
        [yes, no]
    }

    /// The text of a condition that means the same each time: only names that don't change,
    /// numbers, enum values and operators.
    fn remembered(&self, node: Node<'_>) -> Option<String> {
        let mut stack = vec![node];
        while let Some(next) = stack.pop() {
            match next.kind() {
                "identifier" if self.changing.contains(self.word(next)) => return None,
                "identifier" | "integer" | "boolean" => {}
                // `.windows`, and `builtin.link_libc`, which is settled when compiling.
                "field_expression"
                    if next.child_by_field_name("object").is_none()
                        || self.word(next).starts_with("builtin.") => {}
                "binary_expression" => stack.extend(named(next)),
                _ => return None,
            }
        }
        Some(self.word(node).to_owned())
    }

    /// An `if`, whose branches both lead on.
    fn branch(&mut self, node: Node<'t>, _label: Option<String>) -> Value {
        let parts = children(node);
        let Some(condition) = node.child_by_field_name("condition") else {
            return Value::Unknown;
        };
        let close = parts.iter().position(|part| part.id() == condition.id());
        let after = &parts[close.map_or(parts.len(), |at| at + 1)..];
        let otherwise = after
            .iter()
            .position(|part| matches!(part.kind(), "else" | "else_clause"));
        let (first, second) = after.split_at(otherwise.unwrap_or(after.len()));
        let payload = first.iter().find(|part| part.kind() == "payload").copied();
        let body = node
            .child_by_field_name("body")
            .or_else(|| first.iter().rfind(|part| is_part(part)).copied());
        let second: Vec<Node<'t>> = second
            .iter()
            .flat_map(|part| {
                if part.kind() == "else_clause" {
                    children(*part)
                } else {
                    vec![*part]
                }
            })
            .collect();
        let other = second
            .iter()
            .rfind(|part| is_part(part) && part.kind() != "payload")
            .copied();
        let other_payload = second.iter().find(|part| part.kind() == "payload").copied();

        let mut captured = Value::Unknown;
        let [yes, no] = if payload.is_some() {
            captured = self.expression(condition);
            // An error union has no `null` to rule out, but is never known to hold one.
            if let Value::Place(place) = captured {
                self.sides(
                    Action::AssumeNull(place, false),
                    Action::AssumeNull(place, true),
                )
            } else {
                [self.at, self.at]
            }
        } else {
            self.condition(condition)
        };
        let result = self.temporary();
        let join = self.join();
        self.at = yes;
        if let Some(payload) = payload {
            self.captures(payload, &captured, false);
        }
        match body {
            Some(body) => self.arm(body, result, join),
            None => self.link(join),
        }
        self.at = no;
        if let Some(error) = other_payload {
            self.captures(error, &Value::Unknown, true);
        }
        match other {
            Some(other) => self.arm(other, result, join),
            None => self.link(join),
        }
        self.arrive(join);
        Value::Place(result)
    }

    fn switch(&mut self, node: Node<'t>, is_labelled: bool) -> Value {
        if is_labelled {
            // Its `continue` goes to another prong, which needs the values of types.
            self.has_failed = true;
            return Value::Unknown;
        }
        let parts = named(node);
        let Some(&subject) = parts.first() else {
            return Value::Unknown;
        };
        let value = self.expression(subject);
        let is_error = subject.kind() == "identifier" && self.errors.contains(self.word(subject));
        self.consume(value);
        let fork = self.at;
        let result = self.temporary();
        let join = self.join();
        for case in parts.iter().filter(|part| part.kind() == "switch_case") {
            self.at = fork;
            let pieces = children(*case);
            let arrow = pieces.iter().position(|part| part.kind() == "=>");
            let after = &pieces[arrow.map_or(pieces.len(), |at| at + 1)..];
            if let Some(payload) = after.iter().find(|part| part.kind() == "payload") {
                self.captures(*payload, &Value::Unknown, is_error);
            }
            let body = after
                .iter()
                .find(|part| is_part(part) && part.kind() != "payload");
            match body {
                Some(&body) => self.arm(body, result, join),
                None => self.link(join),
            }
        }
        self.arrive(join);
        Value::Place(result)
    }

    fn loop_while(&mut self, node: Node<'t>, label: Option<String>) -> Value {
        let parts = children(node);
        let Some(condition) = node.child_by_field_name("condition") else {
            return Value::Unknown;
        };
        let payload = parts.iter().find(|part| part.kind() == "payload").copied();
        let colon = parts.iter().position(|part| part.kind() == ":");
        let step = colon.and_then(|at| parts[at..].iter().find(|part| is_part(part)).copied());
        let head = self.join();
        self.link(head);
        self.at = Some(head);
        let mut captured = Value::Unknown;
        let [yes, no] = if payload.is_some() {
            captured = self.expression(condition);
            [self.at, self.at]
        } else {
            self.condition(condition)
        };
        let again = self.join();
        let body = loop_body(node, &parts);
        self.at = yes;
        if let Some(payload) = payload {
            self.captures(payload, &captured, false);
        }
        let value = self.around(node, label, body, again, no);
        let after = self.at;
        self.arrive(again);
        if let Some(step) = step {
            let stepped = self.expression(step);
            self.consume(stepped);
        }
        self.link(head);
        self.at = after;
        value
    }

    fn loop_for(&mut self, node: Node<'t>, label: Option<String>) -> Value {
        let parts = children(node);
        let close = parts.iter().position(|part| part.kind() == ")");
        let (inputs, after) = parts.split_at(close.unwrap_or(0));
        for &input in inputs.iter().filter(|part| is_part(part)) {
            let value = self.expression(input);
            self.consume(value);
        }
        let head = self.join();
        self.link(head);
        self.at = Some(head);
        if let Some(payload) = after.iter().find(|part| part.kind() == "payload") {
            self.captures(*payload, &Value::Unknown, false);
        }
        let body = loop_body(node, after);
        self.around(node, label, body, head, Some(head))
    }

    /// The body from here on, then back to `again`; and from `done`, what `else` does. Goes on
    /// after the loop.
    fn around(
        &mut self,
        node: Node<'t>,
        label: Option<String>,
        body: Option<Node<'t>>,
        again: Step,
        done: Option<Step>,
    ) -> Value {
        let exit = self.join();
        let result = self.temporary();
        self.scopes.push(Scope {
            label,
            is_loop: true,
            exit: Some((exit, Some(result))),
            again: Some(again),
            deferred: Vec::new(),
        });
        if let Some(body) = body {
            let value = self.expression(body);
            self.consume(value);
        }
        self.link(again);
        self.scopes.pop();
        self.at = done;
        let otherwise = children(node)
            .into_iter()
            .skip_while(|part| !matches!(part.kind(), "else" | "else_clause"));
        let otherwise = otherwise
            .flat_map(|part| {
                if part.kind() == "else_clause" {
                    children(part)
                } else {
                    vec![part]
                }
            })
            .filter(|part| is_part(part) && part.kind() != "payload")
            .last();
        match otherwise {
            Some(other) => self.arm(other, result, exit),
            None => self.link(exit),
        }
        self.arrive(exit);
        Value::Place(result)
    }
}

/// `const name = ...` rather than `name = ...`, which the grammar gives the same node.
fn is_declaration(parts: &[Node<'_>]) -> bool {
    parts
        .iter()
        .take_while(|part| part.kind() != "=")
        .any(|part| matches!(part.kind(), "const" | "var"))
}

fn named(node: Node<'_>) -> Vec<Node<'_>> {
    let mut kept = children(node);
    kept.retain(|child| is_part(child));
    kept
}

/// What a loop repeats.
fn loop_body<'t>(node: Node<'t>, parts: &[Node<'t>]) -> Option<Node<'t>> {
    let otherwise = parts
        .iter()
        .position(|part| matches!(part.kind(), "else" | "else_clause"));
    node.child_by_field_name("body").or_else(|| {
        let before = &parts[..otherwise.unwrap_or(parts.len())];
        before.iter().rfind(|part| is_part(part)).copied()
    })
}

/// Neither punctuation nor a comment. The grammar doesn't name the keywords that are values.
fn is_part(node: &Node<'_>) -> bool {
    let is_value = matches!(node.kind(), "null" | "unreachable" | "undefined");
    (node.is_named() || is_value) && node.kind() != "comment"
}

/// Whether a name is for an allocator: `gpa`, `self.allocator`, `std.heap.page_allocator`.
pub fn is_allocator(path: &str) -> bool {
    let last = path.rsplit('.').next().unwrap_or("").to_lowercase();
    last.contains("alloc") && !last.contains('(')
        || ["gpa", "arena", "scratch"].contains(&last.as_str())
}

/// Whether an allocator's name says that it frees everything at once.
pub fn frees_at_once(path: &str) -> bool {
    let lower = path.to_lowercase();
    FREES_AT_ONCE.iter().any(|word| lower.contains(word))
}
