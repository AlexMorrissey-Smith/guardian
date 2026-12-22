//! Whole-program checks that per-file linting can't make, from a debug build of each program
//! the tests are made from, where every call is still a call. For functions in the project's
//! own source:
//!
//! - R1: recursion, including across files and through standard-library callbacks.
//! - R3: a single stack array of `stack_array_bytes_max` or more.
//! - S14: a stack array of `stack_array_bytes_near` or more.
//!
//! It also gives the deepest call chain that starts in project code outside the tests, and a
//! stack bound for each entry point ([`stack`]).
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

mod ir;
mod names;
mod stack;

use crate::finding::{Exceptions, Finding};
use crate::graph;
use crate::languages::{Compiled, Program};
use crate::project::Project;
use crate::registry::{Language, Limits, Registry};
use crate::report::{FileFindings, append};
use ir::Module;
use stack::Bounds;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Names shown for one cycle before "...".
const CYCLE_NAMES_SHOWN_MAX: usize = 4;
/// Where guardian writes the IR and assembly, inside the project, while it reads them.
const IR_DIRECTORY: &str = ".guardian/ir";

/// Whether Rust's stack bounds are worked out. Zig's cost nothing more, so they always are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackBounds {
    Always,
    /// When `guardian.toml` asks: each program is built again, whole.
    AsConfigured,
}

/// Said in place of Rust's stack bounds.
const NOT_WORKED_OUT: &str = "stack bounds aren't worked out here: `guardian callgraph` does \
     that, and so does `check` with `stack = true` under [callgraph.rust] in guardian.toml\n";

type Findings = BTreeMap<String, Vec<Finding>>;

/// What the call graph found: findings by project-relative path, and the stack bounds as text.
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
    let outcome = run(
        registry,
        &project,
        &project.build_root(&cwd, &project.languages()?),
        StackBounds::Always,
    )?;
    let rendered = crate::report::render(registry, &outcome.files, crate::report::Show::Both, None);
    print!("{}{}", rendered.text, outcome.chain);
    Ok(if rendered.rules > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Compiles each program the project's tests are made from, from `build_root`, and analyses it.
/// The programs share most of their code, so what several of them find is reported once, and
/// what is in the folders in `ignore` isn't reported.
pub fn run(
    registry: &Registry,
    project: &Project,
    build_root: &Path,
    wanted: StackBounds,
) -> Result<Outcome, String> {
    let directory = empty_directory(project)?;
    let language =
        crate::languages::language_for(project, build_root, crate::languages::Step::CallGraph)?;
    let programs = crate::languages::programs(language, &project.root, build_root)?;
    let numbers: Vec<String> = (0..programs.len())
        .map(|number| number.to_string())
        .collect();
    let analysed = crate::lint::map_files(&numbers, |number| {
        let index: usize = number.parse().expect("it was written as a number");
        analyse_program(
            language,
            &programs[index],
            &directory.join(number),
            build_root,
            &registry.limits,
            project,
        )
    });
    let ignored = crate::config::ignored(&project.root)?;
    let mut findings = Findings::new();
    let mut bounds = Bounds::default();
    let mut failures = Vec::new();
    for (program, result) in programs.iter().zip(analysed) {
        match result {
            Ok((found, bound)) => {
                for (path, list) in found {
                    findings.entry(path).or_default().extend(list);
                }
                bounds.add(bound);
            }
            Err(reason) => failures.push(format!("{}: {reason}", program.name())),
        }
    }
    if failures.len() == programs.len() {
        return Err(failures.join("\n"));
    }
    let compiled = programs.len() - failures.len();
    let whole = match (language, wanted) {
        (Language::Zig, _) => None,
        (Language::Rust, StackBounds::AsConfigured)
            if !crate::config::wants_stack_bounds(build_root)? =>
        {
            Some(NOT_WORKED_OUT.to_owned())
        }
        (Language::Rust, _) => {
            let started = crate::languages::stack_programs(programs);
            Some(whole_bounds(project, &started))
        }
    };
    Ok(Outcome {
        files: tidy(language, project, &ignored, findings),
        chain: summary(&failures, bounds, compiled, whole),
    })
}

/// Where this run's IR goes, without what a stopped run left there.
fn empty_directory(project: &Project) -> Result<PathBuf, String> {
    let directory = project.root.join(IR_DIRECTORY);
    let fail = |error: std::io::Error| format!("{}: {error}", directory.display());
    if directory.is_dir() {
        std::fs::remove_dir_all(&directory).map_err(fail)?;
    }
    std::fs::create_dir_all(&directory).map_err(fail)?;
    assert!(directory.is_absolute(), "compilers run in other folders");
    Ok(directory)
}

/// What failed to build, what the call graph covers, and the stack bounds: those of `whole`
/// where the programs were built again for them, or else those of the same programs.
fn summary(failures: &[String], bounds: Bounds, compiled: usize, whole: Option<String>) -> String {
    let mut chain = String::new();
    for failure in failures {
        append(
            &mut chain,
            format_args!("callgraph doesn't cover {failure}\n"),
        );
    }
    let text = bounds.text(compiled);
    if let Some(whole) = whole {
        // Without LTO a program only declares what it calls in other crates, std's included, so
        // a bound from it would be too low. Only what it covers is said.
        chain.push_str(text.lines().next().unwrap_or_default());
        chain.push('\n');
        chain.push_str(&whole);
    } else {
        chain.push_str(&text);
    }
    chain
}

/// The stack bounds of `programs`, each built as one module. One at a time: the IR and assembly
/// of a large program are hundreds of megabytes.
fn whole_bounds(project: &Project, programs: &[crate::languages::RustProgram]) -> String {
    if programs.is_empty() {
        return "stack bounds need a binary or a library, and there is neither\n".to_owned();
    }
    let mut text = String::new();
    let mut bounds = Bounds::default();
    let mut count = 0;
    for program in programs {
        let found = crate::languages::compile_whole(program)
            .map(|compiled| program_bounds(&compiled, project));
        match found {
            Ok(found) => {
                bounds.add(found);
                count += 1;
            }
            Err(reason) => append(
                &mut text,
                format_args!("no stack bounds for {}: {reason}\n", program.name),
            ),
        }
    }
    if count > 0 {
        let whole = bounds.text(count);
        // Its first line says what it covers, which was said of all of the programs.
        text.extend(whole.lines().skip(1).flat_map(|line| [line, "\n"]));
    }
    text
}

fn program_bounds(compiled: &Compiled, project: &Project) -> Bounds {
    let language = Language::Rust;
    assert!(!compiled.assembly.is_empty(), "frames are read from it");
    let mut module = Module::default();
    for text in compiled.modules(language) {
        module.join(Module::read(
            text,
            &compiled.assembly,
            ir::Arrays::of(language),
        ));
    }
    let is_ours = |function: &ir::Function<'_>| location(language, function, project).is_some();
    let graph = Graph::new(language, module, is_ours);
    let functions = graph.module.functions.iter();
    let locations: Vec<_> = functions
        .map(|function| location(language, function, project))
        .collect();
    stack::bounds(&graph, &locations)
}

fn analyse_program(
    language: Language,
    program: &Program,
    output: &Path,
    build_root: &Path,
    limits: &Limits,
    project: &Project,
) -> Result<(Findings, Bounds), String> {
    let compiled = program.compile(build_root, output)?;
    let arrays = ir::Arrays::of(language);
    let mut module = Module::default();
    for text in compiled.modules(language) {
        module.join(Module::read(text, &compiled.assembly, arrays));
    }
    let graph = Graph::new(language, module, |function| {
        location(language, function, project).is_some()
    });
    Ok(analyse(&graph, limits, project))
}

/// A program's functions, with its calls by index.
#[derive(Debug)]
struct Graph<'a> {
    /// What its names are written in.
    language: Language,
    module: Module<'a>,
    /// Each function's callees that are defined here.
    calls: Vec<Vec<usize>>,
    /// What each function could call through a pointer, of what the project uses: every function
    /// with that signature whose address is in the same place of a struct, or is used in some other
    /// way. Tests are left out, since only the test runner calls those.
    indirect: Vec<Vec<usize>>,
}

impl<'a> Graph<'a> {
    fn new(
        language: Language,
        module: Module<'a>,
        is_ours: impl Fn(&ir::Function<'a>) -> bool,
    ) -> Graph<'a> {
        let index_of: HashMap<&str, usize> = module
            .functions
            .iter()
            .enumerate()
            .map(|(index, function)| (function.name, index))
            .collect();
        let ours: Vec<&str> = module
            .functions
            .iter()
            .filter(|function| is_ours(function) || names::is_start(language, function.name))
            .map(|function| function.name)
            .collect();
        let calls = module
            .functions
            .iter()
            .map(|function| {
                // A callee that is only declared here is defined elsewhere, in C.
                function
                    .calls
                    .iter()
                    .filter_map(|call| index_of.get(call.name).copied())
                    .collect()
            })
            .collect();
        let indirect = pointer_calls(language, &module, &index_of, &ours);
        let mut graph = Graph {
            language,
            module,
            calls,
            indirect,
        };
        graph.follow_catches(&index_of);
        graph
    }

    /// Lets what gives a function to `catch_unwind` call it, with the frame between them as its
    /// own. By type alone, any code that calls a pointer could call what a thread runs.
    fn follow_catches(&mut self, index_of: &HashMap<&str, usize>) {
        assert_eq!(self.calls.len(), self.indirect.len());
        let functions = &mut self.module.functions;
        let catch = functions
            .iter()
            .position(|function| names::is_catch(self.language, function.name));
        let Some(catch) = catch else {
            return;
        };
        self.indirect[catch].clear();
        let between = functions[catch].frame_bytes;
        for (index, function) in functions.iter_mut().enumerate() {
            let given = function.mentions.iter();
            let given = given.filter(|name| names::is_caught(self.language, name));
            self.indirect[index].extend(given.filter_map(|name| index_of.get(name)));
            if self.calls[index].contains(&catch) {
                assert!(index != catch, "it calls only what it is given");
                function.frame_bytes = function.frame_bytes.saturating_add(between);
            }
        }
    }
}

/// What each function could call through a pointer.
fn pointer_calls<'a>(
    language: Language,
    module: &Module<'a>,
    index_of: &HashMap<&'a str, usize>,
    ours: &[&'a str],
) -> Vec<Vec<usize>> {
    let functions = &module.functions;
    let met = Met::from(language, module, index_of, ours, Panics::Followed);
    // What only a panic has the address of, only a panic's own code could call. Rust's prints
    // through pointers of the commonest types there are.
    let without_panics = match language {
        Language::Zig => None,
        Language::Rust => Some(Met::from(language, module, index_of, ours, Panics::LeftOut)),
    };
    // The callers of what `catch_unwind` is given are known: `Graph::follow_catches`.
    let has_catch = functions
        .iter()
        .any(|function| names::is_catch(language, function.name));
    let mut threads: HashSet<usize> = HashSet::new();
    let mut by_signature: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, function) in functions.iter().enumerate() {
        let is_caught = has_catch && names::is_caught(language, function.name);
        if met.pointed_to.contains(function.name) && !is_caught {
            if names::is_boxed_thread(language, function.name) {
                threads.insert(index);
            }
            let same_type = by_signature.entry(&function.signature).or_default();
            same_type.push(index);
        }
    }
    let targets = |function: &ir::Function<'a>| {
        let known = without_panics
            .as_ref()
            .filter(|known| known.functions.contains(function.name));
        let starts_threads = module.threads.contains(function.name);
        let mut targets = Vec::new();
        for call in &function.indirect {
            let same_type = by_signature.get(call.signature.as_str());
            targets.extend(same_type.into_iter().flatten().copied().filter(|&index| {
                let name = functions[index].name;
                module.taken[name].fits(call)
                    && known.is_none_or(|known| known.pointed_to.contains(name))
                    && (starts_threads || !threads.contains(&index))
            }));
        }
        targets.sort_unstable();
        targets.dedup();
        targets
    };
    let found: Vec<Vec<usize>> = functions.iter().map(targets).collect();
    assert_eq!(found.len(), functions.len());
    found
}

/// Whether what a panic calls counts as called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panics {
    Followed,
    LeftOut,
}

/// What the project's own code outside its tests meets, itself or by what it calls and points
/// to. What only the test runner or a test has, the project's code never meets outside a test.
#[derive(Debug, Default)]
struct Met<'a> {
    functions: HashSet<&'a str>,
    /// Those it has the address of.
    pointed_to: HashSet<&'a str>,
}

impl<'a> Met<'a> {
    /// From the functions in `ours`. What starts the program is among them, since it chooses
    /// the allocator and the I/O that `main` is given.
    fn from(
        language: Language,
        module: &Module<'a>,
        index_of: &HashMap<&'a str, usize>,
        ours: &[&'a str],
        panics: Panics,
    ) -> Met<'a> {
        let mut met = Met::default();
        let mut pending: Vec<&str> = ours.to_vec();
        while let Some(name) = pending.pop() {
            let is_left_out = panics == Panics::LeftOut && names::is_panic(language, name);
            if is_left_out || names::is_test(language, name) || !met.functions.insert(name) {
                continue;
            }
            let mut pointers = module.globals.get(name).cloned().unwrap_or_default();
            if let Some(&index) = index_of.get(name) {
                let function = &module.functions[index];
                pending.extend(function.calls.iter().map(|call| call.name));
                pointers.extend(&function.mentions);
            }
            pending.extend(&pointers);
            met.pointed_to.extend(
                pointers
                    .iter()
                    .filter(|pointer| !names::is_test(language, pointer)),
            );
        }
        met
    }
}

/// Parses IR and analyses its call graph without a project: the number of functions, and
/// how many lie on a cycle. What the fuzz targets exercise, since a project would read files.
pub fn shape(ir: &str) -> (usize, usize) {
    let graph = Graph::new(
        Language::Zig,
        Module::read(ir, ir, ir::Arrays::ByType),
        |_| true,
    );
    let count = graph.module.functions.len();
    assert_eq!(graph.calls.len(), count);
    assert!(
        graph
            .calls
            .iter()
            .chain(&graph.indirect)
            .flatten()
            .all(|&callee| callee < count)
    );
    let unplaced = vec![None; count];
    let bounds = stack::bounds(&graph, &unplaced);
    assert_eq!(bounds.functions, 0, "nothing is project code");
    let cyclic = graph::in_cycles(&graph.calls)
        .into_iter()
        .filter(|&cyclic| cyclic)
        .count();
    (count, cyclic)
}

/// R1 looks at direct calls only. Every function of a matching type is too coarse a guess at what
/// a pointer calls to accuse code of recursion by.
fn analyse(graph: &Graph<'_>, limits: &Limits, project: &Project) -> (Findings, Bounds) {
    let functions = &graph.module.functions;
    let locations: Vec<Option<(String, usize)>> = functions
        .iter()
        .map(|function| location(graph.language, function, project))
        .collect();
    let mut findings = Findings::new();
    let mut add = |path: &str, finding: Finding| {
        findings.entry(path.to_owned()).or_default().push(finding);
    };
    for component in graph::components(&graph.calls)
        .iter()
        .filter(|component| graph::is_cycle(&graph.calls, component))
    {
        // A generic function's instances share one short name: each name counts once.
        let mut names: Vec<String> = Vec::with_capacity(component.len());
        for &member in component {
            let name = names::shown(graph.language, functions[member].name);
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
                let name = names::shown(graph.language, functions[member].name);
                let message = format!("{name} is recursive (a cycle of {cycle})");
                add(path, Finding::at("R1", *line, 1, message));
            }
        }
    }
    let maximum = u64::from(limits.stack_array_bytes_max);
    let near = u64::from(limits.stack_array_bytes_near);
    for (function, located) in functions.iter().zip(&locations) {
        let bytes = function.largest_array_bytes;
        let Some((path, line)) = located.as_ref().filter(|_| bytes >= near) else {
            continue;
        };
        let id = if bytes >= maximum { "R3" } else { "S14" };
        let name = names::shown(graph.language, function.name);
        let message = format!("{name} puts a {bytes}-byte array on the stack");
        add(path, Finding::at(id, *line, 1, message));
    }
    (findings, stack::bounds(graph, &locations))
}

/// Each finding once, without those an exception comment waives.
fn tidy(
    language: Language,
    project: &Project,
    ignored: &[String],
    findings: Findings,
) -> Vec<FileFindings> {
    findings
        .into_iter()
        .filter(|(path, _)| !crate::config::is_in(ignored, path))
        .map(|(path, mut findings)| {
            // A generic function's instances share its line and message, and so do a function's
            // copies in several programs. The compiler numbers both differently each time.
            let mut seen = HashSet::new();
            findings.sort_by_key(|finding| finding.line);
            findings.retain(|finding| {
                let message = names::without_numbers(language, &finding.message);
                seen.insert((finding.id, finding.line, message))
            });
            FileFindings {
                notes: Vec::new(),
                unparsed: None,
                findings: waive(project, &path, findings),
                path,
                unfollowed: Vec::new(),
            }
        })
        .collect()
}

/// Drops the findings an exception comment waives.
fn waive(project: &Project, path: &str, findings: Vec<Finding>) -> Vec<Finding> {
    let Ok(text) = std::fs::read_to_string(project.root.join(path)) else {
        return findings;
    };
    let exceptions = Exceptions::new(&text);
    findings
        .into_iter()
        .filter(|finding| !exceptions.waives(finding.id, finding.line))
        .collect()
}

/// The project-relative path and line of a function in the project's own source, or None
/// for code outside it: the standard library, dependencies, generated code.
fn location(
    language: Language,
    function: &ir::Function<'_>,
    project: &Project,
) -> Option<(String, usize)> {
    let (file, line) = function.source.as_ref()?;
    let path = project.relative(Path::new(file))?;
    (crate::languages::detect(&path) == Some(language)).then_some((path, *line))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeded random edits of IR, through parsing and the graph analysis: nothing panics.
    #[test]
    fn fuzz_ir() {
        use crate::testing::{check, ensure};
        const SEED: &str = "define void @a() !dbg !1 {\n  %1 = alloca [64 x [8 x i8]], align 1\n  \
         call void @b(ptr @c)\n}\ndefine void @b() !dbg !2 {\n  call void @a()\n}\n!1 = distinct \
         !DISubprogram(name: \"a\", file: !3, line: 4)\n!3 = !DIFile(filename: \"a.zig\", \
         directory: \"/p\")\n";
        const PIECES: [&str; 9] = [
            "define ", "@", "\"", "[", " x ", "]", "call ", "!dbg !", "}\n",
        ];
        check("IR reader", |generator| {
            let text = generator.mutate(SEED, &PIECES)?;
            let (functions, cyclic) = shape(&text);
            ensure(cyclic <= functions, || {
                format!("{cyclic} of {functions} in {text:?}")
            })
        });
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
        let graph = Graph::new(
            Language::Zig,
            Module::read(ir, "", ir::Arrays::ByType),
            |_| true,
        );
        assert_eq!(graph.module.functions.len(), 3);
        assert_eq!(graph.module.functions[1].largest_array_bytes, 2048);
        assert_eq!(graph::in_cycles(&graph.calls), [true, true, false]);
    }
}
