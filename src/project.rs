//! The project being checked: its root, whether it opted in to guardian's hooks, and its
//! source files. Paths inside guardian are relative to the root, with `/` separators.

use crate::git;
use crate::languages;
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

    /// The folder whose build `start` belongs to: the nearest one, from `start` up to the
    /// root, with a build file (`build.zig`, `Cargo.toml`, `package.json`, ...). A package
    /// inside a workspace belongs to the workspace, which builds and tests as one: for Cargo,
    /// the nearest `Cargo.toml` above it with a `[workspace]` table; for npm, Yarn and Bun, the
    /// nearest `package.json` with a `workspaces` field; for pnpm, `pnpm-workspace.yaml`. A
    /// Swift package is its own build: one it depends on by path builds as part of it, but is
    /// checked from its own `Package.swift`.
    pub fn build_root(&self, start: &Path) -> std::path::PathBuf {
        let inside: Vec<&Path> = start
            .ancestors()
            .take(ANCESTORS_MAX)
            .take_while(|dir| dir.starts_with(&self.root))
            .collect();
        let Some(&found) = inside.iter().find(|dir| {
            languages::BUILD_FILES
                .iter()
                .any(|file| dir.join(file).is_file())
        }) else {
            return self.root.clone();
        };
        let is_workspace: fn(&Path) -> bool = match languages::language_of_build(found) {
            Some(crate::registry::Language::Rust) => is_cargo_workspace,
            Some(crate::registry::Language::TypeScript) => is_node_workspace,
            _ => return found.to_path_buf(),
        };
        let workspace = inside
            .iter()
            .skip_while(|dir| **dir != found)
            .find(|dir| is_workspace(dir));
        workspace.copied().unwrap_or(found).to_path_buf()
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

    /// The checked source files under each root-relative pathspec. In a git repository that
    /// is tracked and untracked files, minus ignored ones; elsewhere, a walk of the tree.
    pub fn sources(&self, pathspecs: &[String]) -> Result<Vec<String>, String> {
        let mut paths = Vec::new();
        for pathspec in pathspecs {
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
        paths.retain(|path| languages::detect(path).is_some() && self.root.join(path).is_file());
        paths.sort();
        paths.dedup();
        Ok(paths)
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
                let name = entry.file_name();
                if !languages::GENERATED_DIRECTORIES
                    .iter()
                    .any(|skipped| name == *skipped)
                {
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
    let Ok(agents) = std::fs::read_to_string(dir.join("AGENTS.md")) else {
        return false;
    };
    agents
        .lines()
        .next()
        .is_some_and(|first| first.contains("(guardian)"))
}

/// A `Cargo.toml` with a `[workspace]` table.
fn is_cargo_workspace(directory: &Path) -> bool {
    std::fs::read_to_string(directory.join("Cargo.toml"))
        .is_ok_and(|manifest| manifest.lines().any(|line| line.trim() == "[workspace]"))
}

/// A `package.json` with a `workspaces` field (npm, Yarn, Bun), or a `pnpm-workspace.yaml`.
fn is_node_workspace(directory: &Path) -> bool {
    if directory.join("pnpm-workspace.yaml").is_file() {
        return true;
    }
    let Ok(text) = std::fs::read_to_string(directory.join("package.json")) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&text)
        .is_ok_and(|manifest| manifest.get("workspaces").is_some())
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

    /// A Cargo package's build root is its workspace, when it has one; otherwise itself.
    #[test]
    fn cargo_packages_build_in_their_workspace() {
        let dir = TempDir::new("cargo");
        dir.write("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n");
        dir.write("crates/a/Cargo.toml", "[package]\nname = \"a\"\n");
        dir.write("crates/a/src/lib.rs", "");
        dir.write("alone/Cargo.toml", "[package]\nname = \"alone\"\n");
        dir.write("zig/build.zig", "");
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        assert_eq!(
            project.build_root(&dir.path().join("crates/a/src")),
            dir.path()
        );
        assert_eq!(
            project.build_root(&dir.path().join("zig")),
            dir.path().join("zig")
        );
        let lone = Project {
            root: dir.path().join("alone"),
            git: false,
        };
        assert_eq!(
            lone.build_root(&dir.path().join("alone")),
            dir.path().join("alone")
        );
    }

    /// A package's build root is its npm or pnpm workspace, when it has one; otherwise
    /// itself. A `package.json` without `workspaces` is just a package.
    #[test]
    fn node_packages_build_in_their_workspace() {
        let dir = TempDir::new("node");
        dir.write(
            "package.json",
            "{\"private\": true, \"workspaces\": [\"packages/*\"]}",
        );
        dir.write("packages/a/package.json", "{\"name\": \"a\"}");
        dir.write("packages/a/src/index.ts", "");
        dir.write("pnpm/pnpm-workspace.yaml", "packages:\n  - \"apps/*\"\n");
        dir.write("pnpm/package.json", "{\"name\": \"root\"}");
        dir.write("pnpm/apps/web/package.json", "{\"name\": \"web\"}");
        dir.write("lone/package.json", "{\"name\": \"lone\"}");
        dir.write("lone/inner/package.json", "{\"name\": \"inner\"}");
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        let root = |path: &str| project.build_root(&dir.path().join(path));
        assert_eq!(root("packages/a/src"), dir.path());
        assert_eq!(root("pnpm/apps/web"), dir.path().join("pnpm"));
        // The outer workspace holds `lone` too, but not through `lone`'s own package.json.
        assert_eq!(root("lone/inner"), dir.path());
        let alone = Project {
            root: dir.path().join("lone"),
            git: false,
        };
        assert_eq!(
            alone.build_root(&dir.path().join("lone/inner")),
            dir.path().join("lone/inner")
        );
    }

    /// A Swift package builds from its own `Package.swift`, even inside an app folder or
    /// another package.
    #[test]
    fn swift_packages_build_alone() {
        let dir = TempDir::new("swift");
        dir.write("Package.swift", "// swift-tools-version: 6.2\n");
        dir.write("Sources/App/App.swift", "");
        dir.write("AppKit/Package.swift", "// swift-tools-version: 6.2\n");
        dir.write("AppKit/Sources/Core/Store.swift", "");
        let project = Project {
            root: dir.path().to_path_buf(),
            git: false,
        };
        let root = |path: &str| project.build_root(&dir.path().join(path));
        assert_eq!(root("Sources/App"), dir.path());
        assert_eq!(root("AppKit/Sources/Core"), dir.path().join("AppKit"));
        assert_eq!(
            languages::language_of_build(dir.path()),
            Some(crate::registry::Language::Swift)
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

    #[test]
    fn other_agents_files_do_not_opt_in() {
        let dir = TempDir::new("no-opt-in");
        dir.write("AGENTS.md", "# AGENTS.md: house rules\n");
        assert!(Project::opted_in(dir.path()).is_none());
    }
}
