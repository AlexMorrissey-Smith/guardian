//! The project being checked: its root, whether it opted in to guardian's hooks, and its
//! source files. Paths inside guardian are relative to the root, with `/` separators.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::git;
use crate::languages;
use crate::registry::Language;
use std::path::{Path, PathBuf};

/// More files than this in one walk means the walk started in the wrong place.
const FILES_MAX: usize = 200_000;
/// How far up the tree guardian looks for a project root.
const ANCESTORS_MAX: usize = 64;

#[derive(Debug)]
pub struct Project {
    pub root: PathBuf,
    /// The root holds a git repository, so changed lines and ignore rules are available.
    pub git: bool,
}

impl Project {
    /// The project containing `start`: the nearest ancestor with a `.git`, else `start`.
    pub fn containing(start: &Path) -> Project {
        let found = start
            .ancestors()
            .take(ANCESTORS_MAX)
            .find(|dir| dir.join(".git").exists());
        match found {
            Some(root) => Project {
                root: root.to_path_buf(),
                git: true,
            },
            None => Project {
                root: start.to_path_buf(),
                git: false,
            },
        }
    }

    /// The opted-in project containing `start`, for the hooks, which run in every session.
    /// A project opts in with a `guardian.toml`, or an AGENTS.md that guardian generated.
    pub fn opted_in(start: &Path) -> Option<Project> {
        let root = start
            .ancestors()
            .take(ANCESTORS_MAX)
            .find(|dir| is_opted_in(dir))?;
        Some(Project {
            root: root.to_path_buf(),
            git: root.join(".git").exists(),
        })
    }

    /// The languages the project wants checked: those it chose, else the first its root has a
    /// build file for, else Zig. A Zig project's `.rs` files are left alone unless it names Rust.
    /// Source in another language is only checked when its file is named.
    pub fn languages(&self) -> Result<Vec<Language>, String> {
        if let Some(chosen) = self.chosen_languages()? {
            return Ok(chosen);
        }
        let mut all = Language::ALL.into_iter();
        let built = all.find(|&language| languages::is_build_root(&self.root, language));
        Ok(vec![built.unwrap_or(Language::Zig)])
    }

    /// Those `guardian.toml` lists, else those the first line of guardian's AGENTS.md names. None
    /// when the project says nothing.
    pub fn chosen_languages(&self) -> Result<Option<Vec<Language>>, String> {
        if let Some(listed) = crate::config::languages(&self.root)? {
            assert!(!listed.is_empty(), "an empty list is an error");
            return Ok(Some(listed));
        }
        let title = agents_title(&self.root).unwrap_or_default().to_lowercase();
        let named: Vec<Language> = Language::ALL
            .into_iter()
            .filter(|language| {
                title
                    .split(|letter: char| !letter.is_alphanumeric())
                    .any(|word| word == language.name())
            })
            .collect();
        Ok((!named.is_empty()).then_some(named))
    }

    /// The folder whose build `start` belongs to: the nearest one, from `start` up to the
    /// root, with a build file of one of these languages; else the project root.
    pub fn build_root(&self, start: &Path, languages: &[Language]) -> std::path::PathBuf {
        let inside: Vec<&Path> = start
            .ancestors()
            .take(ANCESTORS_MAX)
            .take_while(|dir| dir.starts_with(&self.root))
            .collect();
        inside
            .iter()
            .find(|dir| {
                languages
                    .iter()
                    .any(|&language| languages::is_build_root(dir, language))
            })
            .map_or_else(|| self.root.clone(), |found| found.to_path_buf())
    }

    /// `path` relative to the root, or None when it lies outside the project.
    pub fn relative(&self, path: &Path) -> Option<String> {
        let relative = path.strip_prefix(&self.root).ok()?;
        let parts: Vec<&str> = relative.iter().filter_map(|part| part.to_str()).collect();
        Some(if parts.is_empty() {
            ".".to_owned()
        } else {
            parts.join("/")
        })
    }

    /// Whether the root-relative `path` is in a folder `guardian.toml` leaves out.
    pub fn is_ignored(&self, path: &str) -> Result<bool, String> {
        let ignored = crate::config::ignored(&self.root)?;
        Ok(crate::config::is_in(&ignored, path))
    }

    /// The source files under each root-relative pathspec, in the project's languages and not in
    /// Cargo's output, and each file that a pathspec names, in any. In a git repository that is
    /// tracked and untracked files, minus ignored ones; elsewhere, a walk of the tree.
    pub fn sources(&self, pathspecs: &[String]) -> Result<Vec<String>, String> {
        let wanted = self.languages()?;
        let ignored = crate::config::ignored(&self.root)?;
        let mut paths = Vec::new();
        for pathspec in pathspecs {
            // A file named plainly is that file, whatever git says of it: git would list it,
            // or, ignoring it, leave it to the walk below. Asking git costs 5 ms in a large
            // repository, most of what linting one file takes.
            if is_plain_file(&self.root, pathspec) {
                paths.push(pathspec.clone());
                continue;
            }
            let mut found = if self.git {
                self.listed(pathspec)?
            } else {
                Vec::new()
            };
            // A path git lists nothing under (an ignored directory, or no git) is walked:
            // it was named on purpose.
            if found.is_empty() {
                found = self.walk(std::slice::from_ref(pathspec))?;
            }
            paths.extend(found);
        }
        // A tracked file deleted from the working tree is still listed by git.
        paths.retain(|path| {
            languages::detect(path)
                .is_some_and(|language| wanted.contains(&language) || pathspecs.contains(path))
                && self.root.join(path).is_file()
                && (pathspecs.contains(path)
                    || !languages::is_in_cargo_output(&self.root, path)
                        && !crate::config::is_in(&ignored, path))
        });
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// Every file of the project, whatever it holds: what git tracks or would, else all but
    /// build outputs. In order, each once.
    pub fn files(&self) -> Result<Vec<String>, String> {
        let everywhere = ".".to_owned();
        let mut files = if self.git {
            self.listed(&everywhere)?
        } else {
            self.walk(std::slice::from_ref(&everywhere))?
        };
        files.sort();
        files.dedup(); // One with a conflict is listed for each side.
        Ok(files)
    }

    /// Tracked and untracked files under the pathspec, minus ignored ones.
    fn listed(&self, pathspec: &str) -> Result<Vec<String>, String> {
        let arguments = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            pathspec,
        ];
        let listed = git::run(&self.root, &arguments)?;
        Ok(listed
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }

    fn walk(&self, pathspecs: &[String]) -> Result<Vec<String>, String> {
        let mut pending: Vec<PathBuf> = pathspecs.iter().map(|spec| self.root.join(spec)).collect();
        let mut files = Vec::new();
        for _ in 0..FILES_MAX {
            let Some(path) = pending.pop() else {
                return Ok(files);
            };
            if path.is_file() {
                files.extend(self.relative(&path));
                continue;
            }
            let entries =
                std::fs::read_dir(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            for entry in entries.flatten() {
                if !languages::is_build_output(&path, &entry.file_name()) {
                    pending.push(entry.path());
                }
            }
        }
        Err(format!(
            "more than {FILES_MAX} files under {}",
            self.root.display()
        ))
    }
}

fn is_opted_in(dir: &Path) -> bool {
    if dir.join("guardian.toml").is_file() {
        return true;
    }
    agents_title(dir).is_some()
}

/// The first line of the AGENTS.md that guardian generated in `dir`, if it has one.
fn agents_title(dir: &Path) -> Option<String> {
    let agents = std::fs::read_to_string(dir.join("AGENTS.md")).ok()?;
    let first = agents.lines().next()?;
    first.contains("(guardian)").then(|| first.to_owned())
}

/// Whether `pathspec` names a file under `root` in the form git gives paths: relative, with
/// no `.`, `..` or pattern in it.
fn is_plain_file(root: &Path, pathspec: &str) -> bool {
    let path = Path::new(pathspec);
    let is_plain = path
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)));
    let is_pattern = pathspec.contains(['*', '?', '[', ':']) || pathspec.ends_with('/');
    is_plain && !is_pattern && root.join(path).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    /// The walk without git finds checked files and skips build outputs.
    #[test]
    fn walk_skips_build_outputs() {
        let dir = TempDir::new("walk");
        dir.write("src/a.zig", "");
        dir.write("src/notes.md", "");
        dir.write("zig-out/b.zig", "");
        dir.write(".zig-cache/c.zig", "");
        dir.write("build.zig", "");
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        assert_eq!(
            project.sources(&[".".to_owned()]),
            Ok(vec!["src/a.zig".to_owned()])
        );
    }

    /// A directory git ignores is still checked when named: it was asked for.
    #[test]
    fn named_ignored_directories_are_walked() {
        let dir = TempDir::new("ignored");
        dir.git(&["init", "-q"]);
        dir.write(".gitignore", "vendor/\n");
        dir.write("src/a.zig", "");
        dir.write("vendor/lib/b.zig", "");
        let project = Project::containing(dir.path());
        assert_eq!(
            project.sources(&[".".to_owned()]),
            Ok(vec!["src/a.zig".to_owned()])
        );
        assert_eq!(
            project.sources(&["vendor".to_owned()]),
            Ok(vec!["vendor/lib/b.zig".to_owned()])
        );
    }

    /// A project opts in with guardian.toml or a guardian AGENTS.md, and is found from below.
    #[test]
    fn opt_in_is_found_from_a_nested_file() {
        let dir = TempDir::new("opt-in");
        dir.write("src/deep/a.zig", "");
        assert!(Project::opted_in(&dir.path().join("src/deep")).is_none());
        dir.write(
            "AGENTS.md",
            "# AGENTS.md: Zig engineering rules (guardian)\n",
        );
        let project = Project::opted_in(&dir.path().join("src/deep")).expect("opted in");
        assert_eq!(project.root, dir.path());
        assert_eq!(
            project
                .relative(&dir.path().join("src/deep/a.zig"))
                .as_deref(),
            Some("src/deep/a.zig")
        );
    }

    /// The languages come from guardian.toml, then the AGENTS.md title, and are Zig when neither
    /// names one that guardian has rules for.
    #[test]
    fn languages_come_from_the_opt_in() {
        let dir = TempDir::new("languages");
        let project = Project::containing(dir.path());
        assert_eq!(project.languages(), Ok(vec![Language::Zig]));
        dir.write("Cargo.toml", "[workspace]\n");
        assert_eq!(project.languages(), Ok(vec![Language::Rust]));
        assert_eq!(project.chosen_languages(), Ok(None));
        dir.write("build.zig", "");
        assert_eq!(project.languages(), Ok(vec![Language::Zig]));
        for name in ["Cargo.toml", "build.zig"] {
            std::fs::remove_file(dir.path().join(name)).expect("it was written above");
        }
        for title in ["Zig", "COBOL"] {
            let line = format!("# AGENTS.md: {title} engineering rules (guardian)\n");
            dir.write("AGENTS.md", &line);
            assert_eq!(project.languages(), Ok(vec![Language::Zig]));
        }
        dir.write(
            "AGENTS.md",
            "# AGENTS.md: Rust engineering rules (guardian)\n",
        );
        assert_eq!(project.languages(), Ok(vec![Language::Rust]));
        dir.write("guardian.toml", "languages = [\"zig\", \"rust\"]\n");
        assert_eq!(project.languages(), Ok(vec![Language::Zig, Language::Rust]));
        dir.write("guardian.toml", "languages = [\"zig\", \"zig\"]\n");
        assert_eq!(project.languages(), Ok(vec![Language::Zig]));
        for wrong in ["[]", "\"zig\"", "[\"cobol\"]", "[1]"] {
            dir.write("guardian.toml", &format!("languages = {wrong}\n"));
            assert!(project.languages().is_err(), "{wrong}");
        }
    }

    #[test]
    fn other_agents_files_do_not_opt_in() {
        let dir = TempDir::new("no-opt-in");
        dir.write("AGENTS.md", "# AGENTS.md: house rules\n");
        assert!(Project::opted_in(dir.path()).is_none());
    }
}
