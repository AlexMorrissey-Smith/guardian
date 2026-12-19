//! Phase 4's gate: does tree-sitter-zig parse real Zig 0.17? Reports every file with a
//! syntax error, and the first error in each.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::path::Path;

fn main() {
    let roots: Vec<String> = std::env::args().skip(1).collect();
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_zig::LANGUAGE.into())
        .expect("the grammar built into guardian loads");
    let (mut files, mut failed, mut bytes) = (0, 0, 0);
    let start = std::time::Instant::now();
    let mut pending: Vec<std::path::PathBuf> = roots.iter().map(Into::into).collect();
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            for entry in std::fs::read_dir(&path)
                .expect("each folder named must be readable")
                .flatten()
            {
                pending.push(entry.path());
            }
            continue;
        }
        if path.extension().is_none_or(|e| e != "zig") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        files += 1;
        bytes += text.len();
        let tree = parser
            .parse(&text, None)
            .expect("tree-sitter always gives a tree, with no cancel flag set");
        if tree.root_node().has_error() {
            failed += 1;
            report(&path, &text, tree.root_node());
        }
    }
    eprintln!(
        "{files} files, {bytes} bytes, {failed} with errors, {:?}",
        start.elapsed()
    );
}

fn report(path: &Path, text: &str, root: tree_sitter::Node<'_>) {
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            let line = node.start_position().row;
            let source = text.lines().nth(line).unwrap_or("").trim();
            println!(
                "{}:{}: {} `{}`",
                path.display(),
                line + 1,
                node.kind(),
                source.chars().take(90).collect::<String>()
            );
            return;
        }
        if node.has_error() {
            stack.extend(
                node.children(&mut cursor)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev(),
            );
        }
    }
}
