//! Reads one compiled program: its LLVM IR for the functions, their calls and their stack
//! arrays, and its assembly for how much stack each function really takes.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Named types inside named types, before a size is given up on.
const TYPE_DEPTH_MAX: usize = 32;
/// How much of a large frame is taken at a time, so that no guard page is passed over.
const PAGE_BYTES: u64 = 4096;

/// One function defined in the IR.
#[derive(Debug, Default)]
pub struct Function<'a> {
    pub name: &'a str,
    /// The `!dbg` metadata that names its source file and line.
    subprogram: Option<u32>,
    /// Its source file's absolute path and line.
    pub source: Option<(String, usize)>,
    /// What it takes off the stack in the assembly, or without that the sum of its `alloca`s.
    pub frame_bytes: u64,
    pub largest_array_bytes: u64,
    /// Whether anything outside the program can call it by name.
    pub is_exported: bool,
    /// Its return type and its parameters' types.
    pub signature: String,
    pub calls: Vec<Call<'a>>,
    /// Functions and globals whose address it uses other than to call them.
    pub mentions: Vec<&'a str>,
    /// The calls it makes through a pointer.
    pub indirect: Vec<PointerCall>,
    /// Its stack slots and their sizes, and the debug variable each holds, where arrays are
    /// told by their variables.
    slots: Vec<(&'a str, u64)>,
    declared: Vec<(&'a str, u32)>,
}

/// How a stack array is told from other stack slots.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Arrays {
    /// By the slot's type: Zig gives each slot the type of what it holds.
    #[default]
    ByType,
    /// By the type of the variable the debug information puts in it. rustc gives every slot
    /// a byte array's type, `[16 x i8]`, whatever it holds.
    ByVariable,
}

impl Arrays {
    pub fn of(language: crate::registry::Language) -> Arrays {
        match language {
            crate::registry::Language::Zig => Arrays::ByType,
            crate::registry::Language::Rust => Arrays::ByVariable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call<'a> {
    pub name: &'a str,
    /// A guaranteed tail call: the callee's frame takes the place of the caller's.
    pub is_tail: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerCall {
    pub signature: String,
    /// How far into a struct the pointer was loaded from, such as 24 for the fourth function of
    /// a vtable. Two when one struct is inside another. None when that can't be told.
    pub offsets: Option<[u64; 2]>,
}

/// Where a function's address is used other than to call it, so that a pointer could.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Taken {
    /// How far into a constant struct it is, counted from each struct around it.
    offsets: HashSet<u64>,
    /// Somewhere else too, so the pointer could have been put anywhere.
    anywhere: bool,
}

impl Taken {
    pub fn fits(&self, call: &PointerCall) -> bool {
        self.anywhere
            || call
                .offsets
                .is_none_or(|offsets| offsets.iter().any(|offset| self.offsets.contains(offset)))
    }
}

/// What a register of one function holds, as far as calls through pointers need it. One that
/// isn't here is an address with nothing added.
#[derive(Debug, Clone, Copy)]
enum Register {
    /// This far from another address: from the last struct, and from the one it is inside.
    Address([u64; 2]),
    /// Loaded from such an address.
    Loaded([u64; 2]),
    /// A variable that is a pointer itself, or an address worked out while running.
    Unknown,
}

#[derive(Debug, Default)]
pub struct Module<'a> {
    pub functions: Vec<Function<'a>>,
    pub taken: HashMap<&'a str, Taken>,
    /// The functions and globals that each global's value has the address of.
    pub globals: HashMap<&'a str, Vec<&'a str>>,
    /// Functions given to `pthread_create`.
    pub threads: HashSet<&'a str>,
    arrays: Arrays,
}

/// One module's debug metadata, which numbers from `!0` in every module.
#[derive(Debug, Default)]
struct Metadata {
    /// Subprogram metadata: its file's metadata ID, and its line.
    subprograms: HashMap<u32, (u32, usize)>,
    /// File metadata: the absolute path.
    files: HashMap<u32, String>,
    /// Local variable metadata: its type's metadata ID.
    variables: HashMap<u32, u32>,
    /// The metadata IDs of array types.
    array_types: HashSet<u32>,
}

impl<'a> Module<'a> {
    pub fn read(ir: &'a str, assembly: &str, arrays: Arrays) -> Module<'a> {
        let mut module = Module {
            arrays,
            ..Module::default()
        };
        let mut metadata = Metadata::default();
        let mut types = Types::default();
        // Named types come first in what the compiler writes, but nothing promises it.
        for line in ir.lines().filter(|line| line.starts_with('%')) {
            if let Some((name, definition)) = line.split_once(" = type ") {
                types.definitions.insert(name, definition);
            }
        }
        let mut current: Option<Function<'a>> = None;
        let mut registers: HashMap<&'a str, Register> = HashMap::new();
        for line in ir.lines() {
            if let Some(head) = line.strip_prefix("define ") {
                current = Some(read_define(head));
                registers.clear();
            } else if let Some(function) = &mut current {
                if line == "}" {
                    module.functions.extend(current.take());
                } else {
                    module.read_instruction(line, function, &mut types, &mut registers);
                }
            } else if line.starts_with('!') {
                parse_metadata(line, &mut metadata);
            } else if let Some((name, value)) =
                line.split_once(" = ").filter(|_| line.starts_with('@'))
            {
                module.read_global(value, &mut types);
                let name = parse_name(name, 1);
                module.globals.insert(name, addresses(value).collect());
            }
        }
        let frames = frames(assembly);
        for function in &mut module.functions {
            let place = function
                .subprogram
                .and_then(|id| metadata.subprograms.get(&id));
            function.source =
                place.and_then(|&(file, line)| Some((metadata.files.get(&file)?.clone(), line)));
            let real = frames.get(function.name).copied().unwrap_or(0);
            function.frame_bytes = function.frame_bytes.max(real);
            for &(register, variable) in &function.declared {
                let is_array = metadata
                    .variables
                    .get(&variable)
                    .is_some_and(|kind| metadata.array_types.contains(kind));
                let slot = function.slots.iter().find(|slot| slot.0 == register);
                if let Some(&(_, bytes)) = slot.filter(|_| is_array) {
                    function.largest_array_bytes = function.largest_array_bytes.max(bytes);
                }
            }
            function.slots = Vec::new();
            function.declared = Vec::new();
        }
        module
    }

    /// Adds another module of the same program. Its calls into this one are by name.
    pub fn join(&mut self, other: Module<'a>) {
        self.functions.extend(other.functions);
        for (name, addresses) in other.globals {
            self.globals.entry(name).or_default().extend(addresses);
        }
        for (name, taken) in other.taken {
            let joined = self.taken.entry(name).or_default();
            joined.offsets.extend(taken.offsets);
            joined.anywhere |= taken.anywhere;
        }
        self.threads.extend(other.threads);
    }

    fn take_anywhere(&mut self, text: &'a str) {
        for name in addresses(text) {
            self.taken.entry(name).or_default().anywhere = true;
        }
    }

    /// `internal constant %Type { ptr @a, ptr @b }, align 8`
    fn read_global(&mut self, text: &'a str, types: &mut Types<'a>) {
        let words = split(text, ' ');
        let kind = words
            .iter()
            .position(|word| ["constant", "global"].contains(word));
        match kind.map(|at| &words[at + 1..]) {
            Some([type_text, value, ..]) => {
                self.read_constant(type_text, value, &[], types);
            }
            _ => self.take_anywhere(text),
        }
    }

    /// The functions in a constant of this type. `offsets` is how far in it is from each struct
    /// or array around it.
    // R1 exception: it recurses as types nest, at most `TYPE_DEPTH_MAX` deep (PLAN.md).
    fn read_constant(
        &mut self,
        type_text: &'a str,
        value: &'a str,
        offsets: &[u64],
        types: &mut Types<'a>,
    ) {
        let value = value.trim_end_matches(',');
        if !value.contains('@') {
            return;
        }
        let packed = value
            .strip_prefix("<{")
            .and_then(|rest| rest.strip_suffix("}>"));
        let inner = packed.or_else(|| value.strip_prefix(['{', '['])?.strip_suffix(['}', ']']));
        let Some(inner) = inner.filter(|_| offsets.len() <= TYPE_DEPTH_MAX) else {
            match value.strip_prefix('@') {
                Some(_) if type_text == "ptr" => {
                    let taken = self.taken.entry(parse_name(value, 1)).or_default();
                    taken.offsets.extend(offsets);
                    taken.anywhere |= offsets.is_empty();
                }
                _ => self.take_anywhere(value),
            }
            return;
        };
        let mut at = 0_u64;
        for piece in split(inner, ',') {
            let words = split(piece.trim(), ' ');
            let layout = types.layout(words[0], 0);
            let (Some(layout), Some(field)) = (layout, words.get(1)) else {
                self.take_anywhere(inner);
                return;
            };
            if packed.is_none() {
                at = at.next_multiple_of(layout.alignment);
            }
            let mut inside: Vec<u64> = offsets
                .iter()
                .map(|offset| offset.saturating_add(at))
                .collect();
            inside.push(at);
            self.read_constant(words[0], field, &inside, types);
            at = at.saturating_add(layout.bytes);
        }
    }

    /// A stack slot: what it adds to the frame, and whether it is an array.
    fn read_slot(
        &self,
        line: &'a str,
        type_text: &'a str,
        function: &mut Function<'a>,
        types: &mut Types<'a>,
    ) {
        let bytes = types.layout(type_text, 0).map_or(0, |layout| layout.bytes);
        function.frame_bytes = function.frame_bytes.saturating_add(bytes);
        match self.arrays {
            Arrays::ByType if type_text.starts_with('[') => {
                function.largest_array_bytes = function.largest_array_bytes.max(bytes);
            }
            Arrays::ByType => {}
            Arrays::ByVariable => {
                if let Some((register, _)) = line.trim_start().split_once(" = ") {
                    function.slots.push((register, bytes));
                }
            }
        }
    }

    fn read_instruction(
        &mut self,
        line: &'a str,
        function: &mut Function<'a>,
        types: &mut Types<'a>,
        registers: &mut HashMap<&'a str, Register>,
    ) {
        if let Some((name, value)) = line.trim_start().split_once(" = ")
            && let Some(register) = read_register(value, registers, types)
        {
            registers.insert(name, register);
        }
        if let Some((_, type_text)) = line.split_once("= alloca ") {
            self.read_slot(line, split(type_text, ',')[0], function, types);
            return;
        }
        if self.arrays == Arrays::ByVariable
            && let Some(declared) = declared_variable(line)
        {
            function.declared.push(declared);
            return;
        }
        let Some((before, call)) = call_text(line) else {
            function.mentions.extend(addresses(line));
            self.take_anywhere(line);
            return;
        };
        let Some((head, name, arguments)) = callee(call) else {
            function.mentions.extend(addresses(call));
            self.take_anywhere(call);
            return;
        };
        function.mentions.extend(addresses(arguments));
        self.take_anywhere(arguments);
        match name {
            Callee::Direct(name) => {
                if name.trim_start_matches('_').starts_with("pthread_create") {
                    self.threads.extend(addresses(arguments));
                }
                if !name.starts_with("llvm.") {
                    let is_tail = before.trim_end().ends_with("musttail");
                    function.calls.push(Call { name, is_tail });
                }
            }
            Callee::Pointer(name) => function.indirect.push(PointerCall {
                signature: signature(head, arguments),
                offsets: match registers.get(name) {
                    Some(Register::Loaded(offsets)) => Some(*offsets),
                    _ => None,
                },
            }),
        }
    }
}

/// What an instruction's result holds, when it is a pointer variable, a step from an address, or
/// loaded from one.
fn read_register<'a>(
    value: &'a str,
    registers: &HashMap<&'a str, Register>,
    types: &mut Types<'a>,
) -> Option<Register> {
    if let Some(type_text) = value.strip_prefix("alloca ") {
        return (split(type_text, ',')[0] == "ptr").then_some(Register::Unknown);
    }
    let offsets = |address: &str| {
        let name = address.trim().strip_prefix("ptr ")?;
        match registers.get(name) {
            None if name.starts_with('%') => Some([0, 0]),
            Some(Register::Address(offsets)) => Some(*offsets),
            Some(Register::Loaded(_)) => Some([0, 0]),
            None | Some(Register::Unknown) => None,
        }
    };
    if let Some(rest) = value.strip_prefix("load ptr, ") {
        let found = offsets(split(rest, ',')[0]);
        return Some(found.map_or(Register::Unknown, Register::Loaded));
    }
    let rest = value.strip_prefix("getelementptr ")?;
    let parts = split(rest, ',');
    let found = match parts[..] {
        [type_text, address, index, ..] => {
            let type_text = split(type_text, ' ').pop().unwrap_or(type_text);
            let is_one_step = parts
                .get(3)
                .is_none_or(|next| next.trim_start().starts_with('!'));
            let index = index
                .trim()
                .split_once(' ')
                .map(|(_, index)| index.parse::<u64>());
            match (offsets(address), types.layout(type_text, 0), index) {
                (Some([_, outer]), Some(layout), Some(Ok(index))) if is_one_step => {
                    let step = layout.bytes.saturating_mul(index);
                    Some([step, outer.saturating_add(step)])
                }
                _ => None,
            }
        }
        _ => None,
    };
    Some(found.map_or(Register::Unknown, Register::Address))
}

/// `internal fastcc i1 @root.isEven(ptr %0) unnamed_addr #6 !dbg !103 {`
fn read_define(head: &str) -> Function<'_> {
    let mut function = Function {
        subprogram: parse_reference(head, "!dbg !"),
        is_exported: !head.starts_with("internal ") && !head.starts_with("private "),
        ..Function::default()
    };
    if let Some((returns, Callee::Direct(name), parameters)) = callee(head) {
        function.name = name;
        function.signature = signature(returns, parameters);
    }
    function
}

/// What is before and after `call ` or `invoke ` in an instruction.
fn call_text(line: &str) -> Option<(&str, &str)> {
    ["call ", "invoke "].into_iter().find_map(|word| {
        let at = line.find(word)?;
        // The word is the instruction, not part of a name in another one.
        let before = line[..at].trim_start();
        let is_instruction = before.is_empty() || before.ends_with(' ');
        (is_instruction && !before.contains('@')).then_some((before, &line[at + word.len()..]))
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Callee<'a> {
    Direct(&'a str),
    /// Through this register.
    Pointer(&'a str),
}

/// The text up to the callee, the callee, and what is in its parentheses.
fn callee(text: &str) -> Option<(&str, Callee<'_>, &str)> {
    let mut from = 0;
    for word in split(text, ' ') {
        let start = from;
        from += word.len() + 1;
        let is_direct = word.starts_with('@');
        // A return type can be a named type, `%Item`; only the callee has parentheses.
        if !(is_direct || word.starts_with('%')) {
            continue;
        }
        let Some(open) = outside_quotes(word).find(|&(_, letter)| letter == '(') else {
            continue;
        };
        // What follows the parentheses without a space is only the comma before metadata.
        let arguments = word[open.0 + 1..].trim_end_matches(',');
        let arguments = arguments.strip_suffix(')').unwrap_or(arguments);
        let name = if is_direct {
            Callee::Direct(parse_name(word, 1))
        } else {
            Callee::Pointer(&word[..open.0])
        };
        return Some((&text[..start], name, arguments));
    }
    None
}

/// A function's type, from the text before its name and what is in its parentheses: the last
/// word of the one, and the first word of each parameter. The rest are attributes.
fn signature(head: &str, parameters: &str) -> String {
    let returns = split(head.trim_end(), ' ').pop().unwrap_or("");
    let mut text = format!("{returns}(");
    for parameter in split(parameters, ',') {
        text.push_str(split(parameter.trim(), ' ')[0]);
        text.push(',');
    }
    text.push(')');
    text
}

/// The functions and globals named in a piece of IR, other than by the address of a label.
fn addresses(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('@').filter_map(|(at, _)| {
        let is_label = text[..at].ends_with("blockaddress(");
        let name = parse_name(text, at + 1);
        (!is_label && !name.is_empty() && !name.starts_with("llvm.")).then_some(name)
    })
}

/// The characters that aren't in a quoted name.
fn outside_quotes(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut is_quoted = false;
    text.char_indices().filter(move |&(_, letter)| {
        if letter == '"' {
            is_quoted = !is_quoted;
        }
        !is_quoted && letter != '"'
    })
}

/// Splits where `separator` is outside quotes and brackets. Always gives at least one piece.
fn split(text: &str, separator: char) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    for (at, letter) in outside_quotes(text) {
        match letter {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            _ if letter == separator && depth == 0 => {
                pieces.push(&text[start..at]);
                start = at + letter.len_utf8();
            }
            _ => {}
        }
    }
    pieces.push(&text[start..]);
    pieces
}

/// An IR global name starting at `start`: `"quoted name"` or `bare.name(`.
fn parse_name(line: &str, start: usize) -> &str {
    let rest = &line[start.min(line.len())..];
    if let Some(quoted) = rest.strip_prefix('"') {
        return quoted.split('"').next().unwrap_or(quoted);
    }
    let end = rest
        .find(['(', ')', ' ', ',', ']', '}'])
        .unwrap_or(rest.len());
    &rest[..end]
}

/// The number after the last `prefix` in `line`, as in `!dbg !42`.
fn parse_reference(line: &str, prefix: &str) -> Option<u32> {
    let position = line.rfind(prefix)?;
    leading_number(&line[position + prefix.len()..])
}

fn leading_number(text: &str) -> Option<u32> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text[..end].parse().ok()
}

/// The stack slot and the variable a debug declaration puts in it, in either of LLVM's forms:
/// `#dbg_declare(ptr %a, !12, ...)` and `call void @llvm.dbg.declare(metadata ptr %a,
/// metadata !12, ...)`.
fn declared_variable(line: &str) -> Option<(&str, u32)> {
    let text = line.trim_start();
    let rest = text
        .strip_prefix("#dbg_declare(ptr ")
        .or_else(|| text.strip_prefix("call void @llvm.dbg.declare(metadata ptr "))?;
    let (register, after) = rest.split_once(", ")?;
    let after = after.strip_prefix("metadata ").unwrap_or(after);
    Some((register, leading_number(after.strip_prefix('!')?)?))
}

fn parse_metadata(line: &str, metadata: &mut Metadata) {
    let Some(id) = leading_number(&line[1..]) else {
        return;
    };
    if line.contains("= !DILocalVariable(") {
        if let Some(kind) = parse_reference(line, "type: !") {
            metadata.variables.insert(id, kind);
        }
        return;
    }
    if line.contains("!DICompositeType(tag: DW_TAG_array_type") {
        metadata.array_types.insert(id);
        return;
    }
    if line.contains("= distinct !DISubprogram(") {
        let file = parse_reference(line, "file: !");
        let number =
            parse_reference(line, ", line: ").and_then(|number| usize::try_from(number).ok());
        if let (Some(file), Some(number)) = (file, number) {
            metadata.subprograms.insert(id, (file, number));
        }
    } else if line.contains("= !DIFile(") {
        let filename = quoted_field(line, "filename: \"");
        let directory = quoted_field(line, "directory: \"");
        if let (Some(filename), Some(directory)) = (filename, directory) {
            let path = Path::new(directory).join(filename);
            metadata
                .files
                .insert(id, path.to_string_lossy().into_owned());
        }
    }
}

fn quoted_field<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let start = line.find(prefix)? + prefix.len();
    let length = line[start..].find('"')?;
    Some(&line[start..start + length])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    bytes: u64,
    alignment: u64,
}

/// The program's named types, with the layout of each that has been asked for.
#[derive(Debug, Default)]
struct Types<'a> {
    definitions: HashMap<&'a str, &'a str>,
    known: HashMap<&'a str, Option<Layout>>,
}

impl<'a> Types<'a> {
    /// A type's size and alignment on a 64-bit machine. None for one that can't be read.
    // R1 exception: it recurses as types nest, at most `TYPE_DEPTH_MAX` deep (PLAN.md).
    fn layout(&mut self, text: &'a str, depth: usize) -> Option<Layout> {
        if depth > TYPE_DEPTH_MAX {
            return None;
        }
        let text = text.trim();
        if text.starts_with('%') {
            if let Some(known) = self.known.get(text) {
                return *known;
            }
            let definition = *self.definitions.get(text)?;
            let found = self.layout(definition, depth + 1);
            self.known.insert(text, found);
            return found;
        }
        let inner = |open: &str, close: &str| text.strip_prefix(open)?.strip_suffix(close);
        if let Some(fields) = inner("<{", "}>") {
            return self.fields(fields, true, depth);
        }
        if let Some(fields) = inner("{", "}") {
            return self.fields(fields, false, depth);
        }
        if let Some(repeated) = inner("[", "]") {
            let (length, element) = repeated.split_once(" x ")?;
            let element = self.layout(element, depth + 1)?;
            let bytes = element.bytes.saturating_mul(length.trim().parse().ok()?);
            return Some(Layout { bytes, ..element });
        }
        if let Some(repeated) = inner("<", ">") {
            let (length, element) = repeated.split_once(" x ")?;
            let bits = bits(element.trim())?.saturating_mul(length.trim().parse().ok()?);
            let bytes = bits.div_ceil(8).checked_next_power_of_two()?;
            return Some(Layout {
                bytes,
                alignment: bytes.clamp(1, 16),
            });
        }
        let bytes = bits(text)?.div_ceil(8).checked_next_power_of_two()?;
        let alignment = bytes.clamp(1, 16);
        Some(Layout {
            // A wide integer, such as `i256`, is rounded up to its alignment, not doubled.
            bytes: bits(text)?
                .div_ceil(8)
                .checked_next_multiple_of(alignment)?,
            alignment,
        })
    }

    // R1 exception: a type's fields nest as the IR does, and `depth` stops it at a fixed depth.
    fn fields(&mut self, text: &'a str, is_packed: bool, depth: usize) -> Option<Layout> {
        let mut whole = Layout {
            bytes: 0,
            alignment: 1,
        };
        for field in split(text, ',') {
            if field.trim().is_empty() {
                continue;
            }
            let field = self.layout(field, depth + 1)?;
            if !is_packed {
                whole.bytes = whole.bytes.checked_next_multiple_of(field.alignment)?;
                whole.alignment = whole.alignment.max(field.alignment);
            }
            whole.bytes = whole.bytes.saturating_add(field.bytes);
        }
        whole.bytes = whole.bytes.checked_next_multiple_of(whole.alignment)?;
        Some(whole)
    }
}

fn bits(text: &str) -> Option<u64> {
    match text {
        "ptr" | "double" => Some(64),
        "float" => Some(32),
        "half" => Some(16),
        "x86_fp80" | "fp128" => Some(128),
        _ => text.strip_prefix('i')?.parse().ok(),
    }
}

/// What each function takes off the stack, by its name in the IR: what it subtracts from the
/// stack pointer and saves below it, on ARM and on x86-64, where the call's own return
/// address counts too.
fn frames(assembly: &str) -> HashMap<&str, u64> {
    let mut frames: HashMap<&str, u64> = HashMap::new();
    let mut symbol = "";
    let is_intel = assembly.contains("%rsp");
    // Mach-O puts an underscore before every name.
    let is_apple = assembly.contains(".subsections_via_symbols");
    for line in assembly.lines() {
        if !line.starts_with(['\t', ' ']) {
            let label = line.trim_end();
            let Some(label) = label.strip_suffix(':') else {
                continue;
            };
            let label = label.trim_matches('"');
            // A label inside a function, or one the debugger uses.
            if label.starts_with(['L', '.']) || label.starts_with("ltmp") {
                continue;
            }
            symbol = if is_apple {
                label.strip_prefix('_').unwrap_or(label)
            } else {
                label
            };
            continue;
        }
        let line = line.trim_start();
        // Each function has one, so it's where the return address is counted.
        let bytes = if is_intel && line.starts_with(".cfi_startproc") {
            Some(8)
        } else {
            stack_taken(line)
        };
        if let Some(bytes) = bytes {
            let frame = frames.entry(symbol).or_default();
            *frame = frame.saturating_add(bytes);
        }
    }
    frames
}

fn stack_taken(instruction: &str) -> Option<u64> {
    let (name, operands) = instruction.split_once(['\t', ' '])?;
    let number = |text: &str| {
        let end = text.find(|letter: char| !letter.is_ascii_digit());
        text[..end.unwrap_or(text.len())].parse::<u64>().ok()
    };
    match name {
        // rustc's large frames are taken a page at a time, in a loop that ends at this address:
        // `sub x9, sp, #24, lsl #12`. The loop's own `sub` is read as one of the pages.
        "sub" if operands.trim_start().starts_with("x9, sp, #") && operands.contains("lsl #12") => {
            let pages = number(operands.split_once('#')?.1)?;
            Some(pages.saturating_sub(1) << 12)
        }
        "leaq" if operands.trim_end().ends_with("(%rsp), %r11") => {
            let bytes = number(operands.trim_start().strip_prefix('-')?)?;
            Some(bytes.saturating_sub(PAGE_BYTES))
        }
        // `sub sp, sp, #1, lsl #12`
        "sub" => {
            let amount = operands.trim_start().strip_prefix("sp, sp, #")?;
            let shift = if amount.contains("lsl #12") { 12 } else { 0 };
            Some(number(amount)? << shift)
        }
        // `stp x29, x30, [sp, #-16]!`
        "stp" | "str" => number(operands.split_once("[sp, #-")?.1),
        "subq" if operands.trim_end().ends_with(", %rsp") => {
            number(operands.trim_start().strip_prefix('$')?)
        }
        "pushq" => Some(8),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_sizes() {
        let mut types = Types::default();
        types
            .definitions
            .insert("%\"a, {b\"", "{ i8, %Inner, i32 }");
        types.definitions.insert("%Inner", "{ ptr, i16 }");
        types.definitions.insert("%Loop", "{ %Loop }");
        let sizes = [
            ("i32", Some(4)),
            ("i1", Some(1)),
            ("i24", Some(4)),
            ("i129", Some(32)),
            ("ptr", Some(8)),
            ("[8192 x i8]", Some(8192)),
            ("[64 x [2 x i32]]", Some(512)),
            ("{ i32, i1 }", Some(8)),
            ("<{ i32, i1 }>", Some(5)),
            ("<4 x i32>", Some(16)),
            ("<16 x i1>", Some(2)),
            ("[2 x %\"a, {b\"]", Some(64)),
            ("%Loop", None),
            ("%Unknown", None),
        ];
        for (text, bytes) in sizes {
            let found = types.layout(text, 0).map(|layout| layout.bytes);
            assert_eq!(found, bytes, "{text}");
        }
    }

    #[test]
    fn names_and_references() {
        let define = "define internal fastcc i1 @root.isEven(ptr %0) unnamed_addr #6 !dbg !103 {";
        let at = define.find('@').expect("a define names its function") + 1;
        assert_eq!(parse_name(define, at), "root.isEven");
        assert_eq!(parse_reference(define, "!dbg !"), Some(103));
        assert_eq!(
            leading_number("5352 = !DIFile(filename: \"a\")"),
            Some(5352)
        );
        let quoted = "call void @\"debug.FullPanic((x)).y\"(ptr %0)";
        let quoted_at = quoted.find('@').expect("a call names its callee") + 1;
        assert_eq!(parse_name(quoted, quoted_at), "debug.FullPanic((x)).y");
    }

    #[test]
    fn calls_are_read() {
        let direct = "i1 @\"f (x)\"(ptr sret({ i8, i8 }) %1, i64 2), !dbg !7";
        let (head, name, arguments) = callee(direct).expect("it names a callee");
        assert_eq!(name, Callee::Direct("f (x)"));
        assert_eq!(signature(head, arguments), "i1(ptr,i64,)");
    }

    #[test]
    fn calls_through_pointers_are_read() {
        let pointer = "fastcc %Pair %5(ptr nonnull @g), !dbg !7";
        let (head, name, arguments) = callee(pointer).expect("it names a callee");
        assert_eq!(name, Callee::Pointer("%5"));
        assert_eq!(signature(head, arguments), "%Pair(ptr,)");
        assert_eq!(addresses(arguments).collect::<Vec<_>>(), ["g"]);
    }

    /// A function in a vtable fits a call through a pointer loaded from the same place.
    #[test]
    fn vtable_places_are_matched() {
        let ir = "\
%VTable = type { i8, ptr, ptr }
@table = constant { i64, %VTable } { i64 1, %VTable { i8 0, ptr @first, ptr @second } }, align 8
define void @caller(ptr %0) {
  %1 = load ptr, ptr %0
  %2 = getelementptr inbounds i8, ptr %1, i64 16, !dbg !4
  %3 = load ptr, ptr %2
  call void %3(ptr @passed)
  %4 = alloca ptr, align 8
  %5 = load ptr, ptr %4
  call void %5()
}
";
        let module = Module::read(ir, "", Arrays::ByType);
        let calls = &module.functions[0].indirect;
        assert_eq!(calls[0].offsets, Some([16, 16]));
        assert_eq!(calls[1].offsets, None);
        assert_eq!(module.taken["first"].offsets, HashSet::from([8, 16]));
        assert_eq!(module.taken["second"].offsets, HashSet::from([16, 24]));
        assert!(module.taken["second"].fits(&calls[0]));
        assert!(module.taken["passed"].fits(&calls[0]));
        assert!(module.taken["passed"].anywhere);
        assert!(module.taken["first"].fits(&calls[1]));
    }

    /// A source comes from the function's own metadata.
    #[test]
    fn sources_are_found() {
        let ir = "define void @a() !dbg !1 {\n}\n\
            !1 = distinct !DISubprogram(name: \"a\", file: !2, line: 3)\n\
            !2 = !DIFile(filename: \"src/a.zig\", directory: \"/p\")\n";
        let module = Module::read(ir, "", Arrays::ByType);
        let source = Some(("/p/src/a.zig".to_owned(), 3));
        assert_eq!(module.functions[0].source, source);
    }

    #[test]
    fn frames_are_read_from_assembly() {
        let arm = "\"a.b(c)\":\nLfunc_begin1:\n\tsub\tsp, sp, #2, lsl #12\n\
            \tsub\tsp, sp, #144\n\tstp\tx29, x30, [sp, #128]\n\tadd\tsp, sp, #144\n\
            small:\n\tstp\tx29, x30, [sp, #-16]!\n";
        let found = frames(arm);
        assert_eq!(found["a.b(c)"], 8192 + 144);
        assert_eq!(found["small"], 16);
        let intel = "f:\n\t.cfi_startproc\n\tpushq\t%rbp\n\tsubq\t$48, %rsp\n";
        assert_eq!(frames(intel)["f"], 64);
        let probed = "big:\n\tsub\tx9, sp, #24, lsl #12\nLBB0_1:\n\tsub\tsp, sp, #1, lsl #12\n\
            \tcmp\tsp, x9\n\tb.ne\tLBB0_1\n\tsub\tsp, sp, #1744\n";
        assert_eq!(frames(probed)["big"], 24 * 4096 + 1744);
        let intel_probed = "big:\n\t.cfi_startproc\n\tleaq\t-98304(%rsp), %r11\n.LBB0_1:\n\
            \tsubq\t$4096, %rsp\n\tcmpq\t%r11, %rsp\n\tsubq\t$24, %rsp\n";
        assert_eq!(frames(intel_probed)["big"], 98304 + 24 + 8);
        let apple = "\"_a.b\":\n\tsub\tsp, sp, #32\n.subsections_via_symbols\n";
        assert_eq!(frames(apple)["a.b"], 32);
    }
}
