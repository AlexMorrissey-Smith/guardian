//! Ownership and lifetime, for R24. Each function's [`flow`] graph is walked path by path, with
//! what each name holds at each step: new memory, a parameter, something released, or `null`.
//!
//! - S20: a field that still points to released memory when the function ends.
//! - S31: memory or a file used, released or returned after it was released.
//! - S32: memory or a file that one path releases and another forgets.
//!
//! A function is walked once, after those it calls, into a [`Summary`] of what it does to its
//! parameters and returns, as Infer's Pulse does. A caller uses the summary and doesn't look
//! inside again, so the checks see across files. What a call that can't be resolved is given is
//! forgotten: nothing more is said about it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::super::Followed;
use super::flow::{self, Action, Graph, Place, Release, Step, Value};
use super::symbols::Symbols;
use super::syntax;
use crate::finding::Finding;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

/// Steps times paths walked in one function, before it counts as having too many.
const WALKED_MAX: usize = 20_000;
/// Parts of the names of functions that leave nothing to use.
const ENDING_NAMES: [&str; 4] = ["deinit", "destroy", "free", "close"];
/// Names that stand for other names, followed to find one function.
const ALIASES_MAX: usize = 8;

/// What a function does to one of its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// Only looks at it.
    Borrows,
    /// Releases it on every path.
    Releases(Release),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Summary {
    parameters: Vec<Effect>,
    result: Returned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Returned {
    Unknown,
    /// Something new that the caller must release, made with the allocator in this parameter.
    New(Release, usize),
    Parameter(usize),
}

/// Something a name can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Object {
    Made(Step),
    Parameter(usize),
    /// First seen when it was released.
    Other(Step),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Status {
    /// Made here, and nothing else has it.
    Owned,
    /// Someone else has it too, so it isn't this function's to release.
    Shared,
    Released(Step, Release),
    Returned(Step),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Held {
    Null,
    Bool(bool),
    Object(Object),
}

/// What is known at one step of one path. A place that isn't here could hold anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct State {
    places: BTreeMap<Place, Held>,
    objects: BTreeMap<Object, Status>,
    conditions: BTreeMap<String, bool>,
    result: Option<Object>,
}

/// How one path ended.
#[derive(Debug)]
struct Ending {
    state: State,
    is_error: bool,
}

/// The summary of what a call calls, and whether what is before the `.` is its first parameter.
type Found<'s> = Option<(&'s Summary, bool)>;

struct Walk<'g, F> {
    graph: &'g Graph,
    /// Finds what a call by this path calls, as a `Found`.
    find: &'g F,
    findings: BTreeSet<(&'static str, usize, String)>,
    /// What was made but not released when a path ended, with the line it ended on.
    leaked: BTreeMap<Step, usize>,
    released: HashSet<Object>,
    endings: Vec<Ending>,
    /// The function's name says that its first parameter isn't used again.
    ends_lives: bool,
}

impl<'s, F: Fn(&str) -> Found<'s>> Walk<'_, F> {
    /// False when there are too many paths to follow.
    fn run(&mut self) -> bool {
        let mut seen: HashSet<(Step, State)> = HashSet::new();
        let mut pending = vec![(0, State::default())];
        let mut start = State::default();
        for (index, &place) in self.graph.parameters.iter().enumerate() {
            let object = Object::Parameter(index);
            start.places.insert(place, Held::Object(object));
            start.objects.insert(object, Status::Shared);
        }
        // The parameters are declared by the first steps, which mustn't forget them.
        let first = self.graph.parameters.len();
        pending[0] = (first, start);
        while let Some((step, state)) = pending.pop() {
            if seen.len() >= WALKED_MAX {
                return false;
            }
            let state = if step == first {
                Some(state)
            } else {
                self.apply(step, state)
            };
            let Some(state) = state else {
                continue; // This path can't happen.
            };
            if !seen.insert((step, state.clone())) {
                continue;
            }
            for &next in &self.graph.steps[step].next {
                pending.push((next, state.clone()));
            }
        }
        true
    }

    fn line(&self, step: Step) -> usize {
        let stage = &self.graph.steps[step];
        stage.deferred.unwrap_or(stage.line)
    }

    fn name(&self, place: Place) -> &str {
        &self.graph.places[place]
    }

    fn find_fault(&mut self, id: &'static str, step: Step, message: String) {
        self.findings.insert((id, self.line(step), message));
    }

    fn apply(&mut self, step: Step, mut state: State) -> Option<State> {
        match &self.graph.steps[step].action {
            Action::Nothing => {}
            Action::Assign { place, value } => {
                let held = self.evaluate(step, &mut state, value);
                self.assign(step, &mut state, *place, held);
            }
            Action::Use(place) => self.look(step, &mut state, *place),
            Action::Release {
                place,
                how,
                allocator,
            } => {
                self.check_allocator(step, &state, *place, allocator);
                self.release(step, &mut state, *place, *how);
            }
            Action::Lose(place) => self.lose(&mut state, *place),
            Action::Renew(place) => {
                if matches!(
                    Self::object(&state, *place),
                    Some((_, Status::Released(_, Release::Deinit | Release::Close)))
                ) {
                    self.lose(&mut state, *place); // Only its contents were released.
                } else {
                    self.look(step, &mut state, *place);
                }
            }
            Action::Call {
                path,
                arguments,
                receiver,
            } => self.call(step, &mut state, path, arguments, *receiver),
            Action::AssumeNull(place, is_null) => {
                match (state.places.get(place), is_null) {
                    (Some(Held::Null), false) | (Some(Held::Object(Object::Made(_))), true) => {
                        return None;
                    }
                    _ => {}
                }
                if *is_null {
                    state.places.insert(*place, Held::Null);
                }
            }
            Action::AssumeIs(place, is_true) => match state.places.get(place) {
                Some(Held::Bool(known)) if known != is_true => return None,
                // What a condition tests is a `bool`, whoever it came from.
                Some(Held::Object(Object::Parameter(_))) | None => {
                    state.places.insert(*place, Held::Bool(*is_true));
                }
                Some(_) => {}
            },
            Action::Assume(text, is_true) => {
                // `os == .windows` rules out `os == .linux`.
                if let (Some((name, value)), true) = (text.split_once(" == "), is_true)
                    && state.conditions.iter().any(|(known, &is_known)| {
                        let other = known.split_once(" == ");
                        is_known
                            && other.is_some_and(|(other, than)| other == name && than != value)
                    })
                {
                    return None;
                }
                let known = *state.conditions.entry(text.clone()).or_insert(*is_true);
                if known != *is_true {
                    return None;
                }
            }
            Action::Return(value) => self.give_back(step, &mut state, value),
            Action::Exit { is_error } => self.end(step, &state, *is_error),
        }
        Some(state)
    }

    fn object(state: &State, place: Place) -> Option<(Object, Status)> {
        match state.places.get(&place) {
            Some(Held::Object(object)) => Some((*object, state.objects[object])),
            _ => None,
        }
    }

    /// What a value is, making it if it is new.
    fn evaluate(&mut self, step: Step, state: &mut State, value: &Value) -> Option<Held> {
        match value {
            Value::Unknown => None,
            Value::Null => Some(Held::Null),
            Value::Bool(is_true) => Some(Held::Bool(*is_true)),
            Value::Place(place) => state.places.get(place).copied(),
            Value::Holds(places) => {
                // Whatever holds them is a value of its own, which isn't followed.
                for place in places {
                    self.lose(state, *place);
                }
                None
            }
            Value::Owned { .. } => Some(self.make(step, state)),
            Value::Returned(call) => {
                let Action::Call {
                    path,
                    arguments,
                    receiver,
                } = &self.graph.steps[*call].action
                else {
                    return None;
                };
                let (summary, has_receiver) = (self.find)(path)?;
                let argument = |index: usize| -> Option<Place> {
                    if has_receiver && index == 0 {
                        return *receiver;
                    }
                    match arguments.get(index - usize::from(has_receiver)) {
                        Some(Value::Place(place)) => Some(*place),
                        Some(_) | None => None,
                    }
                };
                match summary.result {
                    Returned::Unknown => None,
                    Returned::Parameter(index) => state.places.get(&argument(index)?).copied(),
                    // With an allocator this function can name, and that frees one at a time.
                    Returned::New(_, index) => {
                        let allocator = self.name(argument(index)?);
                        let is_single =
                            flow::is_allocator(allocator) && !flow::frees_at_once(allocator);
                        is_single.then(|| self.make(step, state))
                    }
                }
            }
        }
    }

    fn make(&mut self, step: Step, state: &mut State) -> Held {
        let object = Object::Made(step);
        if state.objects.get(&object) == Some(&Status::Owned) {
            // Round a loop, with the last one still here.
            let line = self.line(step);
            self.leaked.entry(step).or_insert(line);
        }
        state.places.retain(|_, held| *held != Held::Object(object));
        state.objects.insert(object, Status::Owned);
        Held::Object(object)
    }

    fn assign(&mut self, step: Step, state: &mut State, place: Place, held: Option<Held>) {
        self.touch(state, place);
        let old = state.places.remove(&place);
        if let Some(Held::Object(object @ Object::Made(made))) = old
            && held != old
            && state.objects.get(&object) == Some(&Status::Owned)
            && !state
                .places
                .values()
                .any(|other| *other == Held::Object(object))
        {
            let line = self.line(step);
            self.leaked.entry(made).or_insert(line);
            state.objects.remove(&object);
        }
        let Some(held) = held else {
            return;
        };
        state.places.insert(place, held);
        if let Held::Object(object) = held
            && self.name(place).contains('.')
            && state.objects.get(&object) == Some(&Status::Owned)
        {
            state.objects.insert(object, Status::Shared);
        }
    }

    fn look(&mut self, step: Step, state: &mut State, place: Place) {
        let Some((object, Status::Released(at, _))) = Self::object(state, place) else {
            return;
        };
        let message = format!(
            "`{}` is used after line {} released it",
            self.name(place),
            self.line(at)
        );
        self.find_fault("S31", step, message);
        Self::forget(state, object);
    }

    fn release(&mut self, step: Step, state: &mut State, place: Place, how: Release) {
        if state.places.get(&place) == Some(&Held::Null) {
            return;
        }
        let name = self.name(place).to_owned();
        let object = match Self::object(state, place) {
            // First what it holds, and then the thing itself.
            Some((object, Status::Released(_, Release::Deinit | Release::Close)))
                if matches!(how, Release::Free | Release::Destroy) =>
            {
                object
            }
            Some((object, Status::Released(at, _))) => {
                let message = format!("`{name}` was already released on line {}", self.line(at));
                self.find_fault("S31", step, message);
                Self::forget(state, object);
                return;
            }
            Some((object, Status::Returned(at))) => {
                let message = format!(
                    "this releases `{name}`, which line {} returns",
                    self.graph.steps[at].line
                );
                self.find_fault("S31", step, message);
                Self::forget(state, object);
                return;
            }
            Some((object, _)) => object,
            None => {
                let object = Object::Other(step);
                state.places.retain(|_, held| *held != Held::Object(object));
                state.places.insert(place, Held::Object(object));
                object
            }
        };
        self.released.insert(object);
        state.objects.insert(object, Status::Released(step, how));
        self.touch(state, place);
    }

    /// Two allocators that are both parameters are surely not the same one.
    fn check_allocator(&mut self, step: Step, state: &State, place: Place, allocator: &str) {
        let Some((Object::Made(made), _)) = Self::object(state, place) else {
            return;
        };
        let Action::Assign {
            value: Value::Owned { allocator: own, .. },
            ..
        } = &self.graph.steps[made].action
        else {
            return;
        };
        let is_parameter = |name: &str| {
            let mut parameters = self.graph.parameters.iter();
            parameters.any(|&parameter| self.name(parameter) == name)
        };
        if own != allocator && is_parameter(own) && is_parameter(allocator) {
            let message = format!(
                "`{}` was made with `{own}`, and this releases it with `{allocator}`",
                self.name(place)
            );
            self.find_fault("S31", step, message);
        }
    }

    fn forget(state: &mut State, object: Object) {
        state.places.retain(|_, held| *held != Held::Object(object));
        state.objects.remove(&object);
    }

    fn lose(&mut self, state: &mut State, place: Place) {
        self.touch(state, place);
        if let Some(Held::Object(object)) = state.places.remove(&place) {
            Self::forget(state, object);
        }
    }

    /// Forgets the fields of a place.
    fn touch(&self, state: &mut State, place: Place) {
        let path = self.name(place);
        state.places.retain(|&other, _| {
            self.name(other)
                .strip_prefix(path)
                .is_none_or(|rest| !rest.starts_with('.'))
        });
    }

    fn call(
        &mut self,
        step: Step,
        state: &mut State,
        path: &str,
        arguments: &[Value],
        receiver: Option<Place>,
    ) {
        let found = (self.find)(path);
        let effect = |index: usize| {
            found.map_or(Effect::Unknown, |(summary, _)| {
                let effect = summary.parameters.get(index);
                effect.copied().unwrap_or(Effect::Unknown)
            })
        };
        let has_receiver = found.is_some_and(|(_, has_receiver)| has_receiver);
        let name = path.rsplit('.').next().unwrap_or(path);
        if let Some(receiver) = receiver {
            if name.starts_with("init") || name.starts_with("reset") {
                self.lose(state, receiver); // It is made anew.
            } else {
                self.look(step, state, receiver);
                self.touch(state, receiver);
            }
            if let (true, Effect::Releases(how)) = (has_receiver, effect(0)) {
                self.release(step, state, receiver, how);
            }
        }
        for (index, argument) in arguments.iter().enumerate() {
            match argument {
                Value::Place(place) => match effect(index + usize::from(has_receiver)) {
                    Effect::Releases(how) => self.release(step, state, *place, how),
                    Effect::Borrows => {
                        self.look(step, state, *place);
                        self.touch(state, *place);
                    }
                    Effect::Unknown => {
                        self.look(step, state, *place);
                        self.lose(state, *place);
                    }
                },
                Value::Holds(places) => {
                    for place in places {
                        self.look(step, state, *place);
                        self.lose(state, *place);
                    }
                }
                Value::Unknown
                | Value::Null
                | Value::Bool(_)
                | Value::Owned { .. }
                | Value::Returned(_) => {}
            }
        }
    }

    fn give_back(&mut self, step: Step, state: &mut State, value: &Value) {
        let places: &[Place] = match value {
            Value::Place(place) => std::slice::from_ref(place),
            Value::Holds(places) => places,
            Value::Owned { .. } | Value::Returned(_) => {
                if let Some(Held::Object(object)) = self.evaluate(step, state, value) {
                    let status = state.objects[&object];
                    if status == Status::Owned {
                        state.objects.insert(object, Status::Returned(step));
                    }
                    state.result = Some(object);
                }
                return;
            }
            Value::Unknown | Value::Null | Value::Bool(_) => return,
        };
        for &place in places {
            self.look(step, state, place);
            if let Some((object, _)) = Self::object(state, place) {
                state.objects.insert(object, Status::Returned(step));
                if matches!(value, Value::Place(_)) {
                    state.result = Some(object);
                }
            }
        }
    }

    fn end(&mut self, step: Step, state: &State, is_error: bool) {
        let ends_lives = self.ends_lives;
        let fields = state.places.iter().filter(|_| !ends_lives);
        for (&place, held) in fields {
            if let Held::Object(object) = held
                && let Status::Released(at, Release::Free | Release::Destroy) =
                    state.objects[object]
                && self.graph.is_outside(place)
            {
                let message = format!(
                    "`{}` still points to what this released, when the function ends",
                    self.name(place)
                );
                self.find_fault("S20", at, message);
            }
        }
        if !is_error {
            for (object, status) in &state.objects {
                if let (Object::Made(made), Status::Owned) = (object, status) {
                    let line = self.graph.steps[step].line;
                    self.leaked.entry(*made).or_insert(line);
                }
            }
        }
        self.endings.push(Ending {
            state: state.clone(),
            is_error,
        });
    }

    fn summary(&self) -> Summary {
        let effect = |index: usize| {
            let object = Object::Parameter(index);
            let mut statuses = self
                .endings
                .iter()
                .map(|ending| ending.state.objects.get(&object));
            let is_released =
                |status: Option<&Status>| matches!(status, Some(Status::Released(..)));
            let is_kept = |status: Option<&Status>| {
                matches!(status, Some(Status::Shared | Status::Returned(_)))
            };
            let name = self.name(self.graph.parameters[index]);
            let is_stored = self.endings.iter().any(|ending| {
                ending.state.places.iter().any(|(&place, held)| {
                    *held == Held::Object(object) && self.name(place) != name && {
                        let path = self.name(place);
                        path.contains('.')
                    }
                })
            });
            let is_held = self.endings.iter().any(|ending| {
                matches!(ending.state.objects.get(&object), Some(Status::Returned(_)))
                    && ending.state.result != Some(object)
            });
            if self.endings.is_empty() || is_stored || is_held {
                Effect::Unknown
            } else if statuses.clone().all(is_released) {
                Effect::Releases(Release::Free)
            } else if statuses.all(is_kept) {
                Effect::Borrows
            } else {
                Effect::Unknown
            }
        };
        let mut results = self
            .endings
            .iter()
            .filter(|ending| !ending.is_error)
            .map(|ending| self.returned(ending));
        let first = results.next().unwrap_or(Returned::Unknown);
        let result = if results.all(|other| other == first) {
            first
        } else {
            Returned::Unknown
        };
        Summary {
            parameters: (0..self.graph.parameters.len()).map(effect).collect(),
            result,
        }
    }

    fn returned(&self, ending: &Ending) -> Returned {
        match ending.state.result {
            Some(Object::Parameter(index)) => Returned::Parameter(index),
            Some(object @ Object::Made(made))
                if matches!(ending.state.objects.get(&object), Some(Status::Returned(_))) =>
            {
                self.maker(made).unwrap_or(Returned::Unknown)
            }
            _ => Returned::Unknown,
        }
    }

    /// How the object made at this step is released, and which parameter made it.
    fn maker(&self, made: Step) -> Option<Returned> {
        let (Action::Assign { value, .. } | Action::Return(value)) = &self.graph.steps[made].action
        else {
            return None;
        };
        let parameter = |name: &str| {
            let mut parameters = self.graph.parameters.iter();
            parameters.position(|&parameter| self.name(parameter) == name)
        };
        match value {
            Value::Owned { how, allocator } => Some(Returned::New(*how, parameter(allocator)?)),
            Value::Returned(call) => {
                let Action::Call {
                    path, arguments, ..
                } = &self.graph.steps[*call].action
                else {
                    return None;
                };
                let (summary, has_receiver) = (self.find)(path)?;
                let Returned::New(how, index) = summary.result else {
                    return None;
                };
                let index = index.checked_sub(usize::from(has_receiver))?;
                let Some(Value::Place(place)) = arguments.get(index) else {
                    return None;
                };
                Some(Returned::New(how, parameter(self.name(*place))?))
            }
            Value::Unknown | Value::Null | Value::Bool(_) | Value::Holds(_) | Value::Place(_) => {
                None
            }
        }
    }

    /// S32. Memory that no path releases could belong to an arena that the caller has, so only
    /// what one path releases and another doesn't is a fault.
    fn leaks(&mut self) {
        for (&made, &line) in &self.leaked {
            if !self.released.contains(&Object::Made(made)) {
                continue;
            }
            let name = if let Action::Assign { place, .. } = &self.graph.steps[made].action
                && !self.name(*place).starts_with('$')
            {
                format!("`{}`", self.name(*place))
            } else {
                "this".to_owned()
            };
            let message = format!(
                "{name} isn't released on the path that ends on line {line}, as it is on another"
            );
            self.findings.insert(("S32", self.line(made), message));
        }
    }
}

/// What a source file declares, and what each of its functions does.
#[derive(Debug, Default)]
struct File {
    /// None for one that is too long to analyse, and for a test: its own allocator finds its
    /// leaks, and each test is one path.
    functions: BTreeMap<String, Option<Graph>>,
    /// Functions too long or too deep to follow.
    unfollowed: Vec<String>,
    /// Each import's name here, with its path from the project's root.
    imports: HashMap<String, String>,
    aliases: HashMap<String, String>,
    unused: Vec<(String, usize)>,
}

impl File {
    fn new(path: &str, text: &str) -> File {
        let Some(tree) = syntax::parse(text) else {
            return File::default();
        };
        let symbols = Symbols::new(tree.root_node(), text);
        // A use in a part that couldn't be read would be missed.
        let unused = if tree.root_node().has_error() {
            Vec::new()
        } else {
            symbols.unused()
        };
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let owned = |(name, value): (&str, String)| (name.to_owned(), value);
        let mut unfollowed = Vec::new();
        let mut functions = BTreeMap::new();
        for (name, function) in &symbols.functions {
            let has_body = function.node.child_by_field_name("body").is_some();
            let graph = (has_body && !function.is_test).then(|| flow::graph(function.node, text));
            if graph.as_ref().is_some_and(Option::is_none) {
                unfollowed.push(name.clone());
            }
            functions.insert(name.clone(), graph.flatten());
        }
        unfollowed.sort_unstable();
        File {
            functions,
            unfollowed,
            imports: symbols
                .imports
                .iter()
                .filter(|(_, to)| Path::new(to).extension().is_some_and(|kind| kind == "zig"))
                .map(|(name, to)| owned((name, super::normalize(folder, to))))
                .collect(),
            aliases: symbols
                .aliases
                .iter()
                .map(|(name, alias)| owned((name, (*alias).to_owned())))
                .collect(),
            unused: unused
                .into_iter()
                .map(|(name, line)| (name.to_owned(), line))
                .collect(),
        }
    }
}

/// A function of the project: its file, and its name there.
type Key = (String, String);

/// What a call names.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// This function, and whether what is before the last `.` is its first parameter.
    Function(Key, bool),
    /// Something in a file that hasn't been read yet.
    Unread(String),
    Unknown,
}

/// The functions to analyse, and what each of them calls.
#[derive(Default)]
struct Program {
    files: BTreeMap<String, File>,
    /// In the order they were met.
    keys: Vec<Key>,
    calls: Vec<Vec<usize>>,
}

impl Program {
    /// The functions of the wanted files, and all they call. A file is read only once a call
    /// leads to it: most of what a file imports is types.
    fn new(wanted: &[String], read: &(impl Fn(&str) -> Option<String> + Sync)) -> Program {
        let mut program = Program::default();
        program.read(wanted, read);
        for path in wanted {
            if let Some(file) = program.files.get(path) {
                let names = file.functions.keys();
                program
                    .keys
                    .extend(names.map(|name| (path.clone(), name.clone())));
            }
        }
        let mut index_of: HashMap<Key, usize> = program
            .keys
            .iter()
            .enumerate()
            .map(|(index, key)| (key.clone(), index))
            .collect();
        // Each round reads the files that the functions met in the last one call into.
        let mut round: Vec<usize> = (0..program.keys.len()).collect();
        program.calls = vec![Vec::new(); program.keys.len()];
        while !round.is_empty() {
            let mut unread: BTreeSet<String> = BTreeSet::new();
            let mut waiting = Vec::new();
            let mut met = Vec::new();
            for &caller in &round {
                let mut callees = Vec::new();
                let mut is_waiting = false;
                for path in program.paths_called(caller) {
                    match program.resolve(&program.keys[caller], path) {
                        Target::Function(key, _) => callees.push(key),
                        Target::Unread(path) => {
                            unread.insert(path);
                            is_waiting = true;
                        }
                        Target::Unknown => {}
                    }
                }
                if is_waiting {
                    waiting.push(caller);
                    continue;
                }
                for key in callees {
                    let index = *index_of.entry(key.clone()).or_insert_with(|| {
                        program.keys.push(key);
                        program.calls.push(Vec::new());
                        met.push(program.keys.len() - 1);
                        program.keys.len() - 1
                    });
                    program.calls[caller].push(index);
                }
            }
            let unread: Vec<String> = unread.into_iter().collect();
            program.read(&unread, read);
            round = waiting;
            round.extend(met);
        }
        program
    }

    /// One that can't be read has nothing in it, so that it isn't asked for again.
    fn read(&mut self, paths: &[String], read: &(impl Fn(&str) -> Option<String> + Sync)) {
        let files = crate::lint::map_files(paths, |path| {
            read(path).map_or_else(File::default, |text| File::new(path, &text))
        });
        self.files.extend(paths.iter().cloned().zip(files));
    }

    fn graph(&self, index: usize) -> Option<&Graph> {
        let (file, name) = &self.keys[index];
        self.files[file].functions[name].as_ref()
    }

    fn paths_called(&self, index: usize) -> Vec<&str> {
        let steps = self.graph(index).into_iter().flat_map(|graph| &graph.steps);
        let paths = steps.filter_map(|stage| {
            if let Action::Call { path, .. } = &stage.action {
                Some(path.as_str())
            } else {
                None
            }
        });
        let paths: BTreeSet<&str> = paths.collect();
        paths.into_iter().collect()
    }

    /// The function that a call in `from` names.
    fn resolve(&self, (file, caller): &Key, path: &str) -> Target {
        let container = caller.rsplit_once('.').map_or("", |(outer, _)| outer);
        for (prefix, has_receiver) in [("self.", true), ("Self.", false)] {
            if let Some(name) = path.strip_prefix(prefix) {
                let name = within(container, name);
                return if self.files[file].functions.contains_key(&name) {
                    Target::Function((file.clone(), name), has_receiver)
                } else {
                    Target::Unknown
                };
            }
        }
        let mut file_path = file;
        let mut container = container;
        let mut path = path.to_owned();
        for _ in 0..ALIASES_MAX {
            let Some(declared) = self.files.get(file_path) else {
                return Target::Unread(file_path.clone());
            };
            // The innermost container first, then those around it.
            let mut scope = Some(container);
            while let Some(around) = scope {
                let name = within(around, &path);
                if declared.functions.contains_key(&name) {
                    return Target::Function((file_path.clone(), name), false);
                }
                scope = match around.rsplit_once('.') {
                    Some((outer, _)) => Some(outer),
                    None if around.is_empty() => None,
                    None => Some(""),
                };
            }
            let (first, rest) = path.split_once('.').unwrap_or((&path, ""));
            if let Some(imported) = declared.imports.get(first).filter(|_| !rest.is_empty()) {
                file_path = imported;
                container = "";
                path = rest.to_owned();
            } else if let Some(alias) = declared.aliases.get(first).filter(|alias| *alias != first)
            {
                path = if rest.is_empty() {
                    alias.clone()
                } else {
                    format!("{alias}.{rest}")
                };
            } else {
                return Target::Unknown;
            }
        }
        Target::Unknown
    }
}

fn within(container: &str, name: &str) -> String {
    if container.is_empty() {
        name.to_owned()
    } else {
        format!("{container}.{name}")
    }
}

/// The findings in each of `wanted`, by its index there. `read` gives a file's text by its path
/// from the project's root, and is asked for those that the wanted ones call into too.
pub fn check(wanted: &[String], read: impl Fn(&str) -> Option<String> + Sync) -> Vec<Followed> {
    let program = Program::new(wanted, &read);
    let index_of: HashMap<&Key, usize> = program
        .keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key, index))
        .collect();
    let place_of: HashMap<&str, usize> = wanted
        .iter()
        .enumerate()
        .map(|(place, path)| (path.as_str(), place))
        .collect();
    let mut summaries: Vec<Option<Summary>> = vec![None; program.keys.len()];
    let mut found: Vec<Followed> = vec![Followed::default(); wanted.len()];
    // Callees first. In a cycle, which R1 forbids, the first has no summary for the others.
    for index in crate::graph::components(&program.calls)
        .into_iter()
        .flatten()
    {
        let Some(graph) = program.graph(index) else {
            continue;
        };
        let key = &program.keys[index];
        // A call by the same path always names the same function.
        let targets: HashMap<&str, (usize, bool)> = program
            .paths_called(index)
            .into_iter()
            .filter_map(|path| match program.resolve(key, path) {
                Target::Function(callee, has_receiver) => {
                    Some((path, (index_of[&callee], has_receiver)))
                }
                Target::Unread(_) | Target::Unknown => None,
            })
            .collect();
        let find = |path: &str| {
            let &(callee, has_receiver) = targets.get(path)?;
            Some((summaries[callee].as_ref()?, has_receiver))
        };
        let name = key.1.to_lowercase();
        let mut walk = Walk {
            graph,
            find: &find,
            findings: BTreeSet::new(),
            leaked: BTreeMap::new(),
            released: HashSet::new(),
            endings: Vec::new(),
            ends_lives: ENDING_NAMES.iter().any(|ending| name.contains(ending)),
        };
        let place = place_of.get(key.0.as_str());
        if !walk.run() {
            if let Some(&place) = place {
                found[place].unfollowed.push(key.1.clone());
            }
            continue;
        }
        walk.leaks();
        let summary = walk.summary();
        if let Some(&place) = place {
            let findings = walk.findings.into_iter();
            found[place]
                .findings
                .extend(findings.map(|(id, line, message)| Finding::at(id, line, 1, message)));
        }
        summaries[index] = Some(summary);
    }
    for (path, followed) in wanted.iter().zip(&mut found) {
        let file = &program.files[path];
        followed.unfollowed.extend(file.unfollowed.iter().cloned());
        for (name, line) in &file.unused {
            let message = format!("nothing uses `{name}`, and nothing outside this file can");
            followed
                .findings
                .push(Finding::at("S30", *line, 1, message));
        }
        followed.findings.sort_by_key(|finding| finding.line);
    }
    found
}

/// The findings in each of these files of a project on disk.
pub fn check_files(root: &Path, wanted: &[String]) -> Vec<Followed> {
    check(wanted, |path| std::fs::read_to_string(root.join(path)).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The findings in the first of these files, as `<line> <id> <message>`.
    fn faults(files: &[(&str, &str)]) -> Vec<String> {
        let read = |path: &str| {
            let file = files.iter().find(|(name, _)| *name == path);
            file.map(|(_, text)| (*text).to_owned())
        };
        let found = check(&[files[0].0.to_owned()], read);
        found[0]
            .findings
            .iter()
            .filter(|finding| finding.id != "S30")
            .map(|finding| format!("{} {} {}", finding.line, finding.id, finding.message))
            .collect()
    }

    fn faults_in(source: &str) -> Vec<String> {
        faults(&[("a.zig", source)])
    }

    #[test]
    fn released_memory_is_followed() {
        let source = "\
fn twice(gpa: Allocator) !void {
    const p = try gpa.alloc(u8, 4);
    defer gpa.free(p);
    if (p[0] == 1) {
        gpa.free(p);
    }
}
fn after(gpa: Allocator, node: *Node) void {
    gpa.destroy(node);
    log(node.next);
}
fn returned(gpa: Allocator) ![]u8 {
    const p = try gpa.alloc(u8, 4);
    defer gpa.free(p);
    const q = p[1..];
    return q;
}
fn fine(gpa: Allocator, node: *Node) !usize {
    var p = try gpa.alloc(u8, 4);
    gpa.free(p);
    const n = p.len;
    p = try gpa.alloc(u8, 8);
    defer gpa.free(p);
    while (node.next()) |item| gpa.destroy(item);
    return n + p[0];
}
";
        assert_eq!(
            faults_in(source),
            [
                "3 S31 `p` was already released on line 5",
                "10 S31 `node` is used after line 9 released it",
                "14 S31 this releases `p`, which line 16 returns",
            ]
        );
    }

    #[test]
    fn a_path_that_forgets_is_found() {
        let source = "\
fn early(gpa: Allocator, full: bool) !void {
    const p = try gpa.alloc(u8, 4);
    if (full) return;
    gpa.free(p);
}
fn matched(gpa: Allocator, full: bool) !void {
    var p: ?[]u8 = null;
    if (full) p = try gpa.alloc(u8, 4);
    work();
    if (p) |memory| gpa.free(memory);
}
fn remembered(gpa: Allocator, full: bool) !void {
    const p = if (full) try gpa.alloc(u8, 4) else no_memory;
    if (full) gpa.free(p);
}
fn handed(gpa: Allocator, list: *List) !void {
    const p = try gpa.alloc(u8, 4);
    errdefer gpa.free(p);
    try list.append(p);
}
fn arena(arena: Allocator, full: bool) !void {
    const p = try arena.alloc(u8, 4);
    if (full) return;
    arena.free(p);
}
fn again(gpa: Allocator, n: usize) !void {
    for (0..n) |i| {
        const p = try gpa.alloc(u8, i);
        if (i == 3) continue;
        gpa.free(p);
    }
}
";
        assert_eq!(
            faults_in(source),
            [
                "2 S32 `p` isn't released on the path that ends on line 3, as it is on another",
                "28 S32 `p` isn't released on the path that ends on line 32, as it is on another",
            ]
        );
    }

    #[test]
    fn fields_outlast_the_function() {
        let source = "\
const List = struct {
    fn clear(self: *List) void {
        self.gpa.free(self.items);
        self.count = 0;
    }
    fn reset(self: *List) void {
        self.gpa.free(self.items);
        self.items = &.{};
    }
    fn deinit(self: *List) void {
        self.gpa.free(self.items);
        self.* = undefined;
    }
    fn keep(self: *List, gpa: Allocator) !void {
        const p = try gpa.alloc(u8, 4);
        defer gpa.free(p);
        self.items = p;
    }
};
";
        assert_eq!(
            faults_in(source),
            [
                "3 S20 `self.items` still points to what this released, when the function ends",
                "16 S20 `self.items` still points to what this released, when the function ends",
            ]
        );
    }

    /// Summaries: what is released, made and passed on by a function in another file.
    #[test]
    fn calls_are_followed_across_files() {
        let main = "\
const pool = @import(\"sub/pool.zig\");
const drop = pool.drop;
fn one(gpa: Allocator) !void {
    const p = try pool.make(gpa, 4);
    drop(gpa, p);
    pool.look(p);
}
fn two(gpa: Allocator, full: bool) !void {
    const p = try pool.make(gpa, 4);
    const q = pool.same(p);
    if (full) return;
    gpa.free(q);
}
fn three(gpa: Allocator) !void {
    const p = try pool.make(gpa, 4);
    pool.unknown(p);
    gpa.free(p);
    gpa.free(p);
}
";
        let pool = "\
pub fn make(gpa: Allocator, n: usize) ![]u8 {
    const p = try gpa.alloc(u8, n);
    errdefer gpa.free(p);
    try fill(p);
    return p;
}
pub fn drop(gpa: Allocator, p: []u8) void { gpa.free(p); }
pub fn look(p: []const u8) void { std.debug.print(\"{}\", .{p.len}); }
pub fn same(p: []u8) []u8 { return p; }
fn fill(p: []u8) !void { p[0] = 1; if (p[1] == 2) return error.Bad; }
";
        assert_eq!(
            faults(&[("a.zig", main), ("sub/pool.zig", pool)]),
            [
                "6 S31 `p` is used after line 5 released it",
                "9 S32 `p` isn't released on the path that ends on line 11, as it is on another",
                "18 S31 `p` was already released on line 17",
            ]
        );
    }

    /// Random edits of code with every kind of flow: the walk ends, and nothing panics.
    #[test]
    fn fuzz_ownership() {
        const SEED: &str = "fn f(gpa: Allocator, o: ?u8) ![]u8 {\n    const p = try gpa.alloc(u8, \
         3);\n    errdefer gpa.free(p);\n    const r = blk: { if (o) |x| break :blk p[0..x]; \
         break :blk p; };\n    while (it.next()) |n| : (i += 1) { if (n) break; defer i += 2; } \
         else return p;\n    const s = g(p) catch |e| switch (e) { error.A => return p, else => \
         |z| return z };\n    return .{ .a = r, .b = s orelse unreachable };\n}\n";
        const PIECES: [&str; 12] = [
            "defer ",
            "errdefer ",
            "{",
            "}",
            "if (o) ",
            "else ",
            "while (a and !b) ",
            "break;",
            "return p;",
            "gpa.free(p);",
            "for (p) |x| ",
            "orelse ",
        ];
        crate::testing::check("ownership", |generator| {
            let text = generator.mutate(SEED, &PIECES)?;
            faults_in(&text);
            Ok(())
        });
    }
}
