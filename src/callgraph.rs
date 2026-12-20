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
use crate::languages::Program;
use crate::project::Project;
use crate::registry::{Language, Limits, Registry};
use crate::report::{FileFindings, append};
use ir::Module;
use stack::Bounds;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::ExitCode;

/// Names shown for one cycle before "...".
const CYCLE_NAMES_SHOWN_MAX: usize = 4;
/// Where guardian writes the IR and assembly, inside the project, while it reads them.
const IR_DIRECTORY: &str = ".guardian/ir";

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
/// The programs share most of their code, so what several of them find is reported once.
pub fn run(registry: &Registry, project: &Project, build_root: &Path) -> Result<Outcome, String> {
    let directory = project.root.join(IR_DIRECTORY);
    // What a stopped run left behind.
    if directory.is_dir() {
        std::fs::remove_dir_all(&directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?;
    }
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let language = crate::languages::language_for(build_root, crate::languages::Step::CallGraph)?;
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
    Ok(Outcome {
        files: tidy(language, project, findings),
        chain: summary(language, &failures, bounds, compiled),
    })
}

/// What failed to build, what the call graph covers, and the stack bounds.
fn summary(language: Language, failures: &[String], bounds: Bounds, compiled: usize) -> String {
    let mut chain = String::new();
    for failure in failures {
        append(
            &mut chain,
            format_args!("callgraph doesn't cover {failure}\n"),
        );
    }
    let text = bounds.text(compiled);
    match language {
        Language::Zig => chain.push_str(&text),
        // Without LTO a program only declares what it calls in other crates, std's included,
        // so a bound from it would be too low. Only what it covers is said.
        Language::Rust => {
            chain.push_str(text.lines().next().unwrap_or_default());
            chain.push_str("\nstack bounds aren't built for Rust yet\n");
        }
    }
    chain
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
        let pointed_to = pointed_to(language, &module, &index_of, is_ours);
        let mut by_signature: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, function) in module.functions.iter().enumerate() {
            if pointed_to.contains(function.name) {
                by_signature
                    .entry(&function.signature)
                    .or_default()
                    .push(index);
            }
        }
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
        let indirect =
            module
                .functions
                .iter()
                .map(|function| {
                    let mut targets = Vec::new();
                    for call in &function.indirect {
                        let same_type = by_signature.get(call.signature.as_str());
                        targets.extend(same_type.into_iter().flatten().copied().filter(|&index| {
                            module.taken[module.functions[index].name].fits(call)
                        }));
                    }
                    targets.sort_unstable();
                    targets.dedup();
                    targets
                })
                .collect();
        Graph {
            language,
            module,
            calls,
            indirect,
        }
    }
}

/// The functions that the project's own code outside its tests has the address of, itself or by
/// what it calls and points to. Those that only the test runner or a test has, the project's
/// code never meets outside a test. What starts the program counts as the project's, since it
/// chooses the allocator and the I/O that `main` is given.
fn pointed_to<'a>(
    language: Language,
    module: &Module<'a>,
    index_of: &HashMap<&'a str, usize>,
    is_ours: impl Fn(&ir::Function<'a>) -> bool,
) -> HashSet<&'a str> {
    let mut pointed_to = HashSet::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&str> = module
        .functions
        .iter()
        .filter(|function| is_ours(function) || names::is_start(language, function.name))
        .map(|function| function.name)
        .collect();
    while let Some(name) = pending.pop() {
        if names::is_test(language, name) || !seen.insert(name) {
            continue;
        }
        let mut pointers = module.globals.get(name).cloned().unwrap_or_default();
        if let Some(&index) = index_of.get(name) {
            let function = &module.functions[index];
            pending.extend(function.calls.iter().map(|call| call.name));
            pointers.extend(&function.mentions);
        }
        pending.extend(&pointers);
        pointed_to.extend(
            pointers
                .iter()
                .filter(|pointer| !names::is_test(language, pointer)),
        );
    }
    pointed_to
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
fn tidy(language: Language, project: &Project, findings: Findings) -> Vec<FileFindings> {
    findings
        .into_iter()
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
