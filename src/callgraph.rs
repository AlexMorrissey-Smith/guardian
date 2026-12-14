//! Whole-program checks that per-file linting can't make, from the LLVM IR of a debug build,
//! where every call is still a call. Ported from the legacy `tools/callgraph.zig`. For
//! functions in the project's own source:
//!
//! - R1: recursion, including across files and through standard-library callbacks.
//! - R3: a single stack array of `stack_array_bytes_max` or more.
//! - S14: a stack array of `stack_array_bytes_near` or more.
//!
//! It also finds the deepest call chain that starts in project code outside the tests, with
//! an estimate of its stack use. Debug frames are larger than release ones, so the figure is
//! an upper estimate. The IR is LLVM's, so this serves any language that compiles through it;
//! only producing the IR is per language.
//!
//! Python has no IR: its graph is read from the source (`languages::python::calls`), has no
//! stack arrays, and its deepest chain is counted in calls.

use crate::finding::{Exceptions, Finding};
use crate::graph;
use crate::project::Project;
use crate::registry::{Limits, Registry};
use crate::report::{FileFindings, append};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::ExitCode;

/// Names shown for one cycle, and for the deepest chain, before "...".
const CYCLE_NAMES_SHOWN_MAX: usize = 4;
const CHAIN_NAMES_SHOWN_MAX: usize = 8;
/// A depth that recursion makes unbounded.
const UNBOUNDED: u64 = u64::MAX;
/// Where guardian writes the IR, inside the project: one `.ll` file per compiled crate or
/// root file, and for Rust the target directory that builds it, apart from the project's.
pub const IR_DIRECTORY: &str = ".guardian/ir";

/// One function defined in the IR.
#[derive(Debug, Default)]
struct IrFunction<'a> {
    name: &'a str,
    /// The `!dbg` metadata that names its source file and line, within its module.
    subprogram: Option<u32>,
    /// Its source file's absolute path and line, resolved within its module.
    source: Option<(String, usize)>,
    /// The sum of its `alloca` sizes, where the type's size is known.
    frame_bytes: u64,
    largest_array_bytes: u64,
    callee_names: Vec<&'a str>,
}

/// Every module's functions, with calls joined across modules by symbol name.
#[derive(Debug, Default)]
struct Program<'a> {
    functions: Vec<IrFunction<'a>>,
    /// Each function's callees that are defined here, by index.
    calls: Vec<Vec<usize>>,
    /// What a frame's size counts.
    unit: FrameUnit,
}

/// What the deepest chain measures: bytes of debug frames from IR, or calls from source.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum FrameUnit {
    #[default]
    Bytes,
    Calls,
}

/// One module's debug metadata, which numbers from `!0` in every module.
#[derive(Debug, Default)]
struct Metadata {
    /// Subprogram metadata: its file's metadata ID, and its line.
    subprograms: HashMap<u32, (u32, usize)>,
    /// File metadata: the absolute path.
    files: HashMap<u32, String>,
}

/// What the call graph found: findings by project-relative path, and the deepest chain.
#[derive(Debug, Default)]
pub struct Outcome {
    pub files: Vec<FileFindings>,
    pub chain: String,
}

pub fn command(registry: &Registry, arguments: &[String]) -> Result<ExitCode, String> {
    if !arguments.is_empty() {
        return Err("usage: guardian callgraph".to_owned());
    }
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize());
    let cwd = cwd.map_err(|error| format!("working directory: {error}"))?;
    let project = Project::containing(&cwd);
    let outcome = run(registry, &project, &project.build_root(&cwd))?;
    let rendered = crate::report::render(registry, &outcome.files, crate::report::Show::Both, None);
    print!("{}{}", rendered.text, outcome.chain);
    Ok(if rendered.rules > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Builds the IR of the project's test build, from `build_root`, and analyzes it.
pub fn run(registry: &Registry, project: &Project, build_root: &Path) -> Result<Outcome, String> {
    let directory = project.root.join(IR_DIRECTORY);
    // Each language's `emit_ir` lists the files this run wrote; only those are read, so a
    // file left from an earlier run never joins the graph.
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let language = crate::languages::language_for(build_root, crate::languages::Step::CallGraph)?;
    match language {
        crate::registry::Language::Python => return python(registry, project, build_root),
        crate::registry::Language::TypeScript => {
            return typescript(registry, project, build_root);
        }
        crate::registry::Language::Swift => return swift(registry, project, build_root),
        crate::registry::Language::Zig | crate::registry::Language::Rust => {}
    }
    let paths = crate::languages::emit_ir(language, build_root, &directory)?;
    let mut modules = Vec::with_capacity(paths.len());
    for path in &paths {
        modules.push(
            std::fs::read_to_string(path)
                .map_err(|error| format!("{}: {error}", path.display()))?,
        );
    }
    let program = parse(&modules);
    Ok(analyze(&program, &registry.limits, project))
}

/// Python's graph, from the project's source under `build_root`. Each function is one frame.
fn python(registry: &Registry, project: &Project, build_root: &Path) -> Result<Outcome, String> {
    use crate::languages::python::{calls, tools};
    let paths = tools::build_sources(project, build_root)?;
    let files = read_sources(build_root, paths)?;
    let graph = calls::build(&files);
    let program = source_program(build_root, &graph.names, &graph.sources, graph.calls);
    Ok(analyze(&program, &registry.limits, project))
}

/// Each path relative to `build_root`, with its text.
fn read_sources(build_root: &Path, paths: Vec<String>) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let absolute = build_root.join(&path);
        let text = std::fs::read_to_string(&absolute)
            .map_err(|error| format!("{}: {error}", absolute.display()))?;
        files.push((path, text));
    }
    Ok(files)
}

/// A graph read from source as a program: one frame per function, counted in calls.
fn source_program<'a>(
    build_root: &Path,
    names: &'a [String],
    sources: &[(String, usize)],
    calls: Vec<Vec<usize>>,
) -> Program<'a> {
    let functions = names
        .iter()
        .zip(sources)
        .map(|(name, (path, line))| IrFunction {
            name,
            source: Some((build_root.join(path).to_string_lossy().into_owned(), *line)),
            frame_bytes: 1,
            ..IrFunction::default()
        })
        .collect();
    Program {
        functions,
        calls,
        unit: FrameUnit::Calls,
    }
}

/// TypeScript's and JavaScript's graph, from the build's source. Each function is one frame.
fn typescript(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
) -> Result<Outcome, String> {
    use crate::languages::typescript::{calls, tools};
    let paths = tools::sources(project, build_root)?;
    let files = read_sources(build_root, paths)?;
    let graph = calls::build(&files);
    let program = source_program(build_root, &graph.names, &graph.sources, graph.calls);
    Ok(analyze(&program, &registry.limits, project))
}

/// Swift's graph, from the package's source. Each function is one frame.
fn swift(registry: &Registry, project: &Project, build_root: &Path) -> Result<Outcome, String> {
    use crate::languages::swift::calls;
    let paths =
        crate::languages::build_sources(project, build_root, crate::registry::Language::Swift)?;
    let files = read_sources(build_root, paths)?;
    let graph = calls::build(&files);
    let program = source_program(build_root, &graph.names, &graph.sources, graph.calls);
    Ok(analyze(&program, &registry.limits, project))
}

/// Parses IR and analyzes its call graph without a project: the number of functions, and
/// how many lie on a cycle. What the fuzz targets exercise, since a project would read files.
pub fn shape(ir: &str) -> (usize, usize) {
    let modules = [ir.to_owned()];
    let program = parse(&modules);
    assert_eq!(program.calls.len(), program.functions.len());
    assert!(
        program
            .calls
            .iter()
            .flatten()
            .all(|&callee| callee < program.functions.len())
    );
    let components = graph::components(&program.calls);
    let unplaced = vec![None; program.functions.len()];
    assert_eq!(
        deepest_chain(&program, &components, &unplaced),
        "",
        "nothing is project code"
    );
    let cyclic = graph::in_cycles(&program.calls)
        .into_iter()
        .filter(|&cyclic| cyclic)
        .count();
    (program.functions.len(), cyclic)
}

/// Parses each module, resolving its functions' sources against its own metadata, then joins
/// calls across modules by symbol name.
fn parse(modules: &[String]) -> Program<'_> {
    let mut program = Program::default();
    for ir in modules {
        program.functions.extend(parse_module(ir));
    }
    resolve_calls(&mut program);
    program
}

fn parse_module(ir: &str) -> Vec<IrFunction<'_>> {
    let mut functions = Vec::new();
    let mut metadata = Metadata::default();
    let mut current: Option<IrFunction<'_>> = None;
    for line in ir.lines() {
        if line.starts_with("define ") {
            let at = line.find('@').map_or(line.len(), |at| at + 1);
            current = Some(IrFunction {
                name: parse_name(line, at),
                subprogram: parse_reference(line, "!dbg !"),
                ..IrFunction::default()
            });
        } else if let Some(function) = &mut current {
            if line == "}" {
                functions.extend(current.take());
            } else {
                parse_instruction(line, function);
            }
        } else if line.starts_with('!') {
            parse_metadata(line, &mut metadata);
        }
    }
    for function in &mut functions {
        let place = function
            .subprogram
            .and_then(|id| metadata.subprograms.get(&id));
        function.source =
            place.and_then(|&(file, line)| Some((metadata.files.get(&file)?.clone(), line)));
    }
    functions
}

fn parse_instruction<'a>(line: &'a str, function: &mut IrFunction<'a>) {
    if let Some(position) = line.find("= alloca ") {
        let type_text = &line[position + "= alloca ".len()..];
        let type_text = type_text.split(", align").next().unwrap_or(type_text);
        let bytes = type_size(type_text);
        function.frame_bytes = function.frame_bytes.saturating_add(bytes);
        if type_text.starts_with('[') {
            function.largest_array_bytes = function.largest_array_bytes.max(bytes);
        }
        return;
    }
    let Some(call) = line.find("call ").or_else(|| line.find("invoke ")) else {
        return;
    };
    let Some(at) = line[call..].find('@').map(|at| call + at) else {
        return;
    };
    // An indirect call (`call void %5(...)`) has its callee before any `@`, which is then an
    // argument. Those calls go through a pointer, which R9 already forbids.
    if let Some(percent) = line[call..at].find('%')
        && line[call + percent..at].contains('(')
    {
        return;
    }
    let name = parse_name(line, at + 1);
    if !name.starts_with("llvm.") {
        function.callee_names.push(name);
    }
}

/// An IR global name starting at `start`: `"quoted name"` or `bare.name(`.
fn parse_name(line: &str, start: usize) -> &str {
    let rest = &line[start.min(line.len())..];
    if let Some(quoted) = rest.strip_prefix('"') {
        return quoted.split('"').next().unwrap_or(quoted);
    }
    let end = rest.find(['(', ' ', ',']).unwrap_or(rest.len());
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

fn parse_metadata(line: &str, metadata: &mut Metadata) {
    let Some(id) = leading_number(&line[1..]) else {
        return;
    };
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

/// Bytes of an IR type such as `i32`, `ptr` or `[64 x [8 x i8]]`. Struct types count as 0,
/// so frame sizes are an estimate.
fn type_size(type_text: &str) -> u64 {
    let mut text = type_text.trim();
    let mut count: u64 = 1;
    for _ in 0..type_text.len() {
        let Some(inner) = text.strip_prefix('[') else {
            break;
        };
        let Some((length, element)) = inner.split_once(" x ") else {
            return 0;
        };
        let Ok(length) = length.parse::<u64>() else {
            return 0;
        };
        count = count.saturating_mul(length);
        text = element
            .strip_suffix(']')
            .unwrap_or(element)
            .trim_end_matches(']');
    }
    count.saturating_mul(element_size(text))
}

fn element_size(text: &str) -> u64 {
    match text {
        "ptr" | "double" => 8,
        "float" => 4,
        // Structs and other named types: unknown.
        _ => text
            .strip_prefix('i')
            .and_then(|bits| bits.parse::<u64>().ok())
            .map_or(0, |bits| bits.div_ceil(8)),
    }
}

fn resolve_calls(program: &mut Program<'_>) {
    let index_of: HashMap<&str, usize> = program
        .functions
        .iter()
        .enumerate()
        .map(|(index, function)| (function.name, index))
        .collect();
    program.calls = program
        .functions
        .iter()
        .map(|function| {
            // A callee that is only declared here is defined elsewhere: not part of the graph.
            function
                .callee_names
                .iter()
                .filter_map(|name| index_of.get(name).copied())
                .collect()
        })
        .collect();
}

/// True for a test, the test runner, or a test helper: a part of the qualified name is
/// `test`, or starts with `test` or `Test` (`table.test.full`, `Store.TestContext.open`,
/// Rust's `crate::tests::works`).
fn is_test_name(name: &str) -> bool {
    display_name(name)
        .split(['.', ':'])
        .any(|part| part.starts_with("test") || part.starts_with("Test"))
}

/// A name short enough to read in a message: generic arguments dropped, and Rust's
/// `<Type as Trait>::method` written `Type::method`. `<demo::Visitor as syn::Visit>::visit_expr`
/// becomes `demo::Visitor::visit_expr`.
fn short_name(name: &str) -> String {
    let full = display_name(name);
    let mut text = full.as_str();
    let qualified;
    if let Some(inner) = text.strip_prefix('<')
        && let Some(close) = matching_close(inner)
    {
        let self_type = inner[..close]
            .split(" as ")
            .next()
            .unwrap_or(&inner[..close]);
        qualified = format!("{self_type}{}", &inner[close + 1..]);
        text = &qualified;
    }
    let mut short = String::with_capacity(text.len());
    let mut depth: usize = 0;
    for character in text.chars() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => short.push(character),
            _ => {}
        }
    }
    // A turbofish (`f::<T>`) leaves `f::` behind once its arguments are gone.
    short
        .replace("::::", "::")
        .trim_end_matches("::")
        .to_owned()
}

/// The index of the `>` that closes a `<` just before `text` starts.
fn matching_close(text: &str) -> Option<usize> {
    let mut depth: usize = 1;
    for (index, character) in text.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// A symbol as people write it: Rust's mangled names (`_RNv...`, `_ZN...`) demangled without
/// their hash, as `irdemo::even`; every other name as it is.
fn display_name(name: &str) -> String {
    if name.starts_with("_R") || name.starts_with("_ZN") {
        format!("{:#}", rustc_demangle::demangle(name))
    } else {
        name.to_owned()
    }
}

fn analyze(program: &Program<'_>, limits: &Limits, project: &Project) -> Outcome {
    let locations: Vec<Option<(String, usize)>> = program
        .functions
        .iter()
        .map(|function| location(function, project))
        .collect();
    let components = graph::components(&program.calls);
    let mut findings: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    for component in components
        .iter()
        .filter(|component| graph::is_cycle(&program.calls, component))
    {
        // A generic function's instances share one short name: each name counts once.
        let mut names: Vec<String> = Vec::with_capacity(component.len());
        for &member in component {
            let name = short_name(program.functions[member].name);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let count = names.len();
        if count > CYCLE_NAMES_SHOWN_MAX {
            names.truncate(CYCLE_NAMES_SHOWN_MAX);
            names.push(format!("and {} more", count - CYCLE_NAMES_SHOWN_MAX));
        }
        let cycle = format!("{count} function(s): {}", names.join(", "));
        for &member in component {
            if let Some((path, line)) = &locations[member] {
                let message = format!(
                    "{} is recursive (a cycle of {cycle})",
                    short_name(program.functions[member].name)
                );
                findings
                    .entry(path.clone())
                    .or_default()
                    .push(Finding::at("R1", *line, 1, message));
            }
        }
    }
    let maximum = u64::from(limits.stack_array_bytes_max);
    let near = u64::from(limits.stack_array_bytes_near);
    for (function, located) in program.functions.iter().zip(&locations) {
        let bytes = function.largest_array_bytes;
        let Some((path, line)) = located.as_ref().filter(|_| bytes >= near) else {
            continue;
        };
        let id = if bytes >= maximum { "R3" } else { "S14" };
        let message = format!(
            "{} puts a {bytes}-byte array on the stack",
            short_name(function.name)
        );
        findings
            .entry(path.clone())
            .or_default()
            .push(Finding::at(id, *line, 1, message));
    }
    let files = findings
        .into_iter()
        .map(|(path, mut findings)| {
            // A generic function's instances share its line and message: report it once.
            let mut seen = Vec::with_capacity(findings.len());
            findings.retain(|finding| {
                let key = (finding.id, finding.line, finding.message.clone());
                let fresh = !seen.contains(&key);
                seen.push(key);
                fresh
            });
            FileFindings {
                notes: Vec::new(),
                findings: waive(project, &path, findings),
                path,
            }
        })
        .collect();
    Outcome {
        files,
        chain: deepest_chain(program, &components, &locations),
    }
}

/// Drops the findings an exception comment waives.
fn waive(project: &Project, path: &str, findings: Vec<Finding>) -> Vec<Finding> {
    let Ok(text) = std::fs::read_to_string(project.root.join(path)) else {
        return findings;
    };
    let exceptions = match crate::languages::detect(path) {
        Some(crate::registry::Language::Python) => Exceptions::python(&text),
        Some(crate::registry::Language::TypeScript) => Exceptions::typescript(&text),
        Some(
            crate::registry::Language::Zig
            | crate::registry::Language::Rust
            | crate::registry::Language::Swift,
        )
        | None => Exceptions::new(&text),
    };
    findings
        .into_iter()
        .filter(|finding| !exceptions.waives(finding.id, finding.line))
        .collect()
}

/// The project-relative path and line of a function in the project's own source, or None
/// for code outside it: the standard library, dependencies, generated code.
fn location(function: &IrFunction<'_>, project: &Project) -> Option<(String, usize)> {
    let (file, line) = function.source.as_ref()?;
    let line = *line;
    let path = project.relative(Path::new(file))?;
    crate::languages::detect(&path)
        .is_some()
        .then_some((path, line))
}

/// The longest path by estimated frame size, computed callees first, starting in project
/// code outside the tests.
fn deepest_chain(
    program: &Program<'_>,
    components: &[Vec<usize>],
    locations: &[Option<(String, usize)>],
) -> String {
    let functions = &program.functions;
    let mut depth = vec![0_u64; functions.len()];
    let mut next: Vec<Option<usize>> = vec![None; functions.len()];
    for component in components {
        // Recursion inside the standard library (panic and format paths) isn't the
        // project's to fix, so it counts as one frame. Project recursion is unbounded.
        let cyclic = graph::is_cycle(&program.calls, component);
        let project_cyclic = cyclic && component.iter().any(|&member| locations[member].is_some());
        for &member in component {
            if cyclic {
                depth[member] = if project_cyclic {
                    UNBOUNDED
                } else {
                    functions[member].frame_bytes
                };
                continue;
            }
            // The first deepest callee, as the legacy tool chose it.
            let mut below = 0;
            for &callee in &program.calls[member] {
                if depth[callee] > below {
                    below = depth[callee];
                    next[member] = Some(callee);
                }
            }
            depth[member] = if below == UNBOUNDED {
                UNBOUNDED
            } else {
                below.saturating_add(functions[member].frame_bytes)
            };
        }
    }
    // The first deepest function, as the legacy tool chose it.
    let mut start: Option<usize> = None;
    for index in 0..functions.len() {
        let counts = locations[index].is_some() && !is_test_name(functions[index].name);
        if counts && start.is_none_or(|best| depth[index] > depth[best]) {
            start = Some(index);
        }
    }
    let Some(first) = start else {
        return String::new();
    };
    let mut text = String::new();
    if depth[first] == UNBOUNDED {
        append(
            &mut text,
            format_args!(
                "stack depth is unbounded: {} reaches recursion\n",
                display_name(functions[first].name)
            ),
        );
    } else if program.unit == FrameUnit::Calls {
        let depth = depth[first];
        append(
            &mut text,
            format_args!("deepest call chain outside the tests, {depth} function(s) deep:\n"),
        );
    } else {
        append(
            &mut text,
            format_args!(
                "deepest chain outside the tests, about {} bytes in debug frames:\n",
                depth[first]
            ),
        );
    }
    let mut cursor = Some(first);
    for _ in 0..CHAIN_NAMES_SHOWN_MAX {
        let Some(index) = cursor else {
            break;
        };
        let name = display_name(functions[index].name);
        match program.unit {
            FrameUnit::Bytes => {
                let bytes = functions[index].frame_bytes;
                append(&mut text, format_args!("  {name} ({bytes} bytes)\n"));
            }
            FrameUnit::Calls => append(&mut text, format_args!("  {name}\n")),
        }
        cursor = next[index];
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeded random edits of IR, through parsing and the graph analysis: nothing panics.
    #[test]
    fn fuzz_ir() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        const SEED: &str = "define void @a() !dbg !1 {\n  %1 = alloca [64 x [8 x i8]], align 1\n  call void @b(ptr @c)\n}\ndefine void @b() !dbg !2 {\n  call void @a()\n}\n!1 = distinct !DISubprogram(name: \"a\", file: !3, line: 4)\n!3 = !DIFile(filename: \"a.zig\", directory: \"/p\")\n";
        const PIECES: [&str; 9] = [
            "define ", "@", "\"", "[", " x ", "]", "call ", "!dbg !", "}\n",
        ];
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let (functions, cyclic) = shape(&Random::new(seed).mutate(SEED, &PIECES));
            assert!(cyclic <= functions, "GUARDIAN_SEED={seed}");
        }
    }

    #[test]
    fn type_sizes() {
        assert_eq!(type_size("i32"), 4);
        assert_eq!(type_size("i1"), 1);
        assert_eq!(type_size("ptr"), 8);
        assert_eq!(type_size("[8192 x i8]"), 8192);
        assert_eq!(type_size("[64 x [2 x i32]]"), 512);
        assert_eq!(type_size("{ i32, i1 }"), 0);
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

    /// Recursion across functions is found, and only direct calls count: a function passed
    /// as an argument to an indirect call isn't called.
    #[test]
    fn recursion_across_functions_is_found() {
        let ir = "\
define void @a() !dbg !1 {
  call void @b(ptr @c)
}
define void @b() !dbg !2 {
  %1 = alloca [2048 x i8], align 1
  call void @a()
}
define void @c() !dbg !3 {
  %1 = load ptr, ptr %0
  call void %1(ptr @a)
}
";
        let modules = [ir.to_owned()];
        let program = parse(&modules);
        assert_eq!(program.functions.len(), 3);
        assert_eq!(program.functions[1].largest_array_bytes, 2048);
        assert_eq!(graph::in_cycles(&program.calls), [true, true, false]);
    }

    /// Each module resolves its sources against its own metadata, which numbers from `!0`
    /// in every module; calls then join across modules by symbol name.
    #[test]
    fn modules_keep_their_own_metadata() {
        let first = "define void @a() !dbg !1 {\n  call void @b()\n}\n\
            !1 = distinct !DISubprogram(name: \"a\", file: !2, line: 3)\n\
            !2 = !DIFile(filename: \"src/a.rs\", directory: \"/p\")\n";
        let second = "define void @b() !dbg !1 {\n  call void @a()\n}\n\
            !1 = distinct !DISubprogram(name: \"b\", file: !2, line: 7)\n\
            !2 = !DIFile(filename: \"src/b.rs\", directory: \"/p\")\n";
        let modules = [first.to_owned(), second.to_owned()];
        let program = parse(&modules);
        let sources: Vec<_> = program
            .functions
            .iter()
            .map(|function| function.source.clone())
            .collect();
        assert_eq!(
            sources,
            [
                Some(("/p/src/a.rs".to_owned(), 3)),
                Some(("/p/src/b.rs".to_owned(), 7))
            ]
        );
        assert_eq!(graph::in_cycles(&program.calls), [true, true]);
    }

    /// Long Rust names shorten to type and method, without generic arguments.
    #[test]
    fn names_shorten_for_messages() {
        assert_eq!(
            short_name("<xtask::errors::ErrorVisitor as syn::gen::visit::Visit>::visit_meta_list"),
            "xtask::errors::ErrorVisitor::visit_meta_list"
        );
        assert_eq!(
            short_name("syn::gen::visit::visit_meta_list::<xtask::errors::ErrorVisitor>"),
            "syn::gen::visit::visit_meta_list"
        );
        assert_eq!(short_name("root.Pool.init"), "root.Pool.init");
    }

    #[test]
    fn test_code_is_recognized_by_name() {
        assert!(is_test_name("table.test.table: random operations"));
        assert!(is_test_name("tests.testOutcome"));
        assert!(is_test_name("Store.TestContext.open"));
        assert!(is_test_name("test_runner.fuzz__func_1152"));
        assert!(!is_test_name("Store.replay"));
        assert!(!is_test_name("parse.Scanner.run"));
    }
}
