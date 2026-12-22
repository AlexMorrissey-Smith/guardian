//! The programs a Zig project's tests are made from, compiled for the call graph: to LLVM IR and
//! assembly, in debug mode, without linking.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::units::{self, Invocation, Log};
use crate::registry::Language;
use std::collections::BTreeSet;
use std::path::Path;

/// The last lines of the compiler's output shown when a program can't be built.
const ERROR_LINES_SHOWN_MAX: usize = 20;
const ROOT_MODULE: &str = "-Mroot=";

/// One program, with the command that compiles it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    compile: Invocation,
}

impl Program {
    /// It shares the project's cache, which is content-addressed: this only adds to it, and
    /// changes nothing the project's own builds use.
    pub fn emit(&self, root: &Path, ir: &Path, assembly: &Path) -> Result<(), String> {
        let mut compile = self.compile.clone();
        compile.argv.extend([
            format!("-femit-llvm-ir={}", ir.display()),
            format!("-femit-asm={}", assembly.display()),
            "-fno-emit-bin".to_owned(),
        ]);
        let output = crate::process::output(&mut compile.command(root))
            .map_err(|error| format!("zig: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        let shown = &lines[lines.len().saturating_sub(ERROR_LINES_SHOWN_MAX)..];
        Err(format!("it didn't compile\n{}", shown.join("\n")))
    }
}

/// From what `zig build` runs, where there is a `build.zig`: the compiler is then given every
/// module the build provides. Otherwise the root file by itself.
pub fn programs(root: &Path) -> Result<Vec<Program>, String> {
    let mut reason = "there is no build.zig".to_owned();
    if root.join("build.zig").is_file() {
        match from_build(root) {
            Ok(programs) => return Ok(programs),
            Err(error) => reason = error,
        }
    }
    let entry = super::TEST_ROOTS
        .into_iter()
        .find(|entry| root.join(entry).is_file())
        .ok_or_else(|| format!("{reason}, and no src/root.zig or src/main.zig to compile"))?;
    let compile = Invocation {
        folder: None,
        environment: Vec::new(),
        argv: ["zig", "test", entry].map(str::to_owned).to_vec(),
    };
    with_mains(root, &[compile])
}

fn from_build(root: &Path) -> Result<Vec<Program>, String> {
    let configured = crate::config::test_command(Language::Zig, root, "mutate")?;
    let command =
        configured.unwrap_or_else(|| ["zig", "build", "test"].map(str::to_owned).to_vec());
    let command = units::verbose(&command);
    let mut process = std::process::Command::new(&command[0]);
    process.args(&command[1..]).current_dir(root);
    let output = crate::process::output(&mut process).map_err(|error| format!("zig: {error}"))?;
    let log = Log::read(&format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    let compiles = chosen(&log.compiles, root);
    if compiles.is_empty() {
        return Err(format!("`{}` compiles no tests", command.join(" ")));
    }
    with_mains(root, &compiles)
}

/// One compile for each of the project's own root files, in debug mode: the same tests in
/// another mode or for another system have the same calls.
fn chosen(compiles: &[Invocation], root: &Path) -> Vec<Invocation> {
    let mut seen = BTreeSet::new();
    let mut chosen = Vec::new();
    for compile in compiles {
        let action = compile.argv[1].as_str();
        let Some(file) = root_file(compile) else {
            continue;
        };
        let path = Path::new(file);
        let is_ours = crate::read::inside(path, root).is_relative()
            && !file.starts_with("..")
            && super::super::detect(file) == Some(Language::Zig);
        if action == "translate-c" || !is_ours || !seen.insert((action == "test", file.to_owned()))
        {
            continue;
        }
        let mut compile = compile.clone();
        compile
            .argv
            .retain(|word| word != units::LISTEN && !word.starts_with("-femit-"));
        for word in &mut compile.argv {
            if let Some(mode) = word.strip_prefix("-O") {
                // Zig 0.17 writes the modes in lower case.
                let is_old = mode.starts_with(|letter: char| letter.is_ascii_uppercase());
                if is_old { "-ODebug" } else { "-Odebug" }.clone_into(word);
            }
        }
        chosen.push(compile);
    }
    chosen
}

/// The file a compile command starts from.
fn root_file(compile: &Invocation) -> Option<&str> {
    let words = &compile.argv[2..];
    let named = words.iter().find_map(|word| word.strip_prefix(ROOT_MODULE));
    let is_source = |word: &str| !word.starts_with('-') && units::is_zig(word);
    named.or_else(|| {
        words
            .iter()
            .map(String::as_str)
            .find(|word| is_source(word))
    })
}

/// Names them, and adds the program itself where a tested file has a `main`: the tests alone
/// leave out `main`, and everything that only it calls.
fn with_mains(root: &Path, compiles: &[Invocation]) -> Result<Vec<Program>, String> {
    let mut programs: Vec<Program> = Vec::new();
    let mut mains = Vec::new();
    for compile in compiles {
        let Some(file) = root_file(compile) else {
            continue;
        };
        let is_test = compile.argv[1] == "test";
        let has_program = compiles
            .iter()
            .any(|other| other.argv[1] == "build-exe" && root_file(other) == Some(file));
        let text = std::fs::read_to_string(root.join(file));
        let text = text.map_err(|error| format!("{file}: {error}"))?;
        if is_test && !has_program && text.lines().any(|line| line.starts_with("pub fn main(")) {
            let mut main = compile.clone();
            "build-exe".clone_into(&mut main.argv[1]);
            mains.push(Program {
                name: file.to_owned(),
                compile: main,
            });
        }
        let name = if is_test {
            format!("the tests of {file}")
        } else {
            file.to_owned()
        };
        programs.push(Program {
            name,
            compile: compile.clone(),
        });
    }
    programs.extend(mains);
    Ok(programs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One debug compile for each root in the project, and none for the build's own programs.
    #[test]
    fn programs_come_from_the_build() {
        let output = "\
info(verbose): /z/zig build-exe --name configurer -Mroot=/z/lib/configurer.zig -M@build=build.zig \
--listen=-
info(verbose): /z/zig test -Osafe --dep core -Mroot=src/a.zig -Osafe -Mcore=src/core.zig --listen=-
info(verbose): /z/zig test -Odebug --dep core -Mroot=src/a.zig -Odebug -Mcore=src/core.zig \
--listen=-
info(verbose): /z/zig test -ODebug -Mroot=/p/src/core.zig --listen=-
info(verbose): /z/zig test -Mroot=../dependency/src/x.zig --listen=-
info(verbose): /z/zig build-exe -Mroot=src/a.zig --listen=-
";
        let chosen = chosen(&Log::read(output).compiles, Path::new("/p"));
        let lines: Vec<String> = chosen
            .iter()
            .map(|compile| compile.argv[1..].join(" "))
            .collect();
        assert_eq!(
            lines,
            [
                "test -Odebug --dep core -Mroot=src/a.zig -Odebug -Mcore=src/core.zig",
                "test -ODebug -Mroot=/p/src/core.zig",
                "build-exe -Mroot=src/a.zig",
            ]
        );
    }
}
