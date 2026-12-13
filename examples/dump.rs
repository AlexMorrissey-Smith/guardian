//! Prints tree-sitter-zig's syntax tree for a file: a development aid for writing checks.
fn main() {
    let path = std::env::args().nth(1).expect("a path");
    let text = std::fs::read_to_string(&path).expect("readable");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_zig::LANGUAGE.into())
        .expect("the grammar loads");
    let tree = parser.parse(&text, None).expect("parses");
    let mut cursor = tree.walk();
    let mut depth = 0;
    loop {
        let node = cursor.node();
        let field = cursor
            .field_name()
            .map_or_else(String::new, |f| format!("{f}: "));
        let leaf = if node.child_count() == 0 {
            format!(" `{}`", &text[node.byte_range()])
        } else {
            String::new()
        };
        if node.is_named() || node.child_count() == 0 {
            println!(
                "{}{field}{}{leaf} [{}]",
                "  ".repeat(depth),
                node.kind(),
                node.start_position().row + 1
            );
        }
        if cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
            depth -= 1;
        }
    }
}
