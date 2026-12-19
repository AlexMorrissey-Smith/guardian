//! Zig's lexical details: where comments are. Zig strings never span lines except as
//! `\\` multiline-string lines, so each line can be scanned on its own.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use super::Comment;

/// Every `//` comment, including doc comments, outside string and character literals.
pub fn comments(text: &str) -> Vec<Comment<'_>> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let start = comment_start(line)?;
            let column = line[..start].chars().count() + 1;
            Some(Comment {
                line: index + 1,
                column,
                text: &line[start..],
            })
        })
        .collect()
}

/// The byte offset of the line's comment, if it has one.
fn comment_start(line: &str) -> Option<usize> {
    if line.trim_start().starts_with("\\\\") {
        return None; // A multiline string line is string to its end.
    }
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(_) if byte == b'\\' => escaped = true,
            Some(open) if byte == open => quote = None,
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'/' && bytes.get(index + 1) == Some(&b'/') => return Some(index),
            Some(_) | None => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_skip_strings_and_characters() {
        assert_eq!(comment_start("// all comment"), Some(0));
        assert_eq!(comment_start("x(); // tail"), Some(5));
        assert_eq!(comment_start("const s = \"a // b\";"), None);
        assert_eq!(comment_start("const s = \"q\\\" // b\";"), None);
        assert_eq!(comment_start("const c = '\"'; // after"), Some(15));
        assert_eq!(comment_start("    \\\\ text // not a comment"), None);
        assert_eq!(comment_start("const a = 1 / 2;"), None);
    }

    #[test]
    fn comments_report_line_and_column() {
        let found = comments("const a = 1;\n    // why\n");
        assert_eq!(
            found,
            [Comment {
                line: 2,
                column: 5,
                text: "// why"
            }]
        );
    }
}
