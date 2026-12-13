//! What the tree-sitter languages share: the source text, read by node.

use tree_sitter::Node;

/// The source, for turning nodes into text and 1-based positions.
#[derive(Debug)]
pub struct Source<'a> {
    pub text: &'a str,
    /// The byte offset where each line starts.
    line_starts: Vec<usize>,
}

impl<'a> Source<'a> {
    pub fn new(text: &'a str) -> Source<'a> {
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Source { text, line_starts }
    }

    pub fn text_of(&self, node: Node<'_>) -> &'a str {
        self.text.get(node.byte_range()).unwrap_or("")
    }

    /// The node's first line, 1-based.
    pub fn line(node: Node<'_>) -> usize {
        node.start_position().row + 1
    }

    /// The node's last line, 1-based. A node ending at a line's start ends on the line before.
    pub fn line_last(node: Node<'_>) -> usize {
        let end = node.end_position();
        if end.column == 0 && end.row > node.start_position().row {
            end.row
        } else {
            end.row + 1
        }
    }

    /// The node's column, 1-based, in characters.
    pub fn column(&self, node: Node<'_>) -> usize {
        let row = node.start_position().row;
        let line_start = self.line_starts.get(row).copied().unwrap_or(0);
        let start = node.start_byte().max(line_start);
        self.text
            .get(line_start..start)
            .map_or(1, |before| before.chars().count() + 1)
    }
}
