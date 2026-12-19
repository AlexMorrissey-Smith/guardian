//! R10 across files: source that no build target reaches. The compiler leaves it out, and its
//! tests with it, without a word. Each language says which files its build reaches
//! (`languages::reached`).
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::finding::{Exceptions, Finding};
use crate::languages;
use crate::project::Project;
use crate::registry::Language;
use crate::report::FileFindings;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Adds a finding to each file that its build doesn't reach.
pub fn check(project: &Project, files: &mut [FileFindings]) -> Result<(), String> {
    let mut builds: BTreeMap<(PathBuf, Language), Option<BTreeSet<String>>> = BTreeMap::new();
    let mut sources: Option<Vec<String>> = None;
    for file in files {
        let absolute = project.root.join(&file.path);
        let Some(folder) = absolute.parent().filter(|_| absolute.is_file()) else {
            continue;
        };
        let Some(language) = languages::detect(&file.path).filter(|&found| {
            // Listing every source costs most of a lint in a large project.
            languages::checks_reach(found)
        }) else {
            continue;
        };
        let found_root = project.build_root(folder, &[language]);
        if !languages::is_build_root(&found_root, language) {
            continue;
        }
        let build = (found_root, language);
        let build_root = &build.0;
        if !builds.contains_key(&build) {
            let every = match &sources {
                Some(every) => every,
                None => sources.insert(project.sources(&[".".to_owned()])?),
            };
            let inside: Vec<String> = every
                .iter()
                .filter_map(|path| relative(build_root, &project.root.join(path)))
                .collect();
            let reached = languages::reached(language, build_root, &inside);
            builds.insert(build.clone(), reached);
        }
        let is_missed = builds[&build].as_ref().is_some_and(|seen| {
            relative(build_root, &absolute).is_some_and(|path| !seen.contains(&path))
        });
        if !is_missed {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&absolute) else {
            continue; // Linting it said so.
        };
        if Exceptions::new(&text).waives("R10", 1) {
            continue;
        }
        let message = if languages::has_tests(language, &text) {
            "nothing the build compiles imports this file, so its tests never run"
        } else {
            "nothing the build compiles imports this file"
        };
        let mut finding = Finding::at("R10", 1, 1, message.to_owned());
        finding.whole_file = true;
        file.findings.insert(0, finding);
    }
    Ok(())
}

fn relative(build_root: &Path, path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path
        .strip_prefix(build_root)
        .ok()?
        .iter()
        .map(|part| part.to_str())
        .collect();
    Some(parts?.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    /// A file that nothing imports is found; one that a target imports, that a `{s}` covers,
    /// or that says why not, isn't.
    #[test]
    fn unreached_files_are_found() {
        let dir = TempDir::new("reach");
        dir.write(
            "build.zig",
            "const a = b.path(\"src/root.zig\");\nconst t = b.fmt(\"src/tools/{s}.zig\", .{n});\n",
        );
        dir.write("src/root.zig", "const a = @import(\"deep/a.zig\");\n");
        dir.write("src/deep/a.zig", "const b = @import(\"../b.zig\");\n");
        dir.write("src/b.zig", "// const lost = @import(\"lost.zig\");\n");
        dir.write("src/lost.zig", "test \"x\" {}\n");
        dir.write("src/tools/t.zig", "const c = 1;\n");
        dir.write(
            "src/kept.zig",
            "//! R10 exception: an example for the docs.\n",
        );
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        let mut files: Vec<FileFindings> = project
            .sources(&[".".to_owned()])
            .expect("the directory reads")
            .into_iter()
            .map(|path| FileFindings {
                unfollowed: Vec::new(),
                path,
                findings: Vec::new(),
                notes: Vec::new(),
                unparsed: None,
            })
            .collect();
        check(&project, &mut files).expect("the project reads");
        let found: Vec<&str> = files
            .iter()
            .filter(|file| !file.findings.is_empty())
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(found, ["src/lost.zig"]);

        // A build that looks for files itself can't be judged.
        for unclear in ["var all = dir.iterate();", "_ = name ++ \"/a.zig\";"] {
            dir.write("build.zig", &format!("{unclear}\n_ = \"src/root.zig\";\n"));
            for file in &mut files {
                file.findings.clear();
            }
            check(&project, &mut files).expect("the project reads");
            assert!(
                files.iter().all(|file| file.findings.is_empty()),
                "{unclear}"
            );
        }
    }
}
