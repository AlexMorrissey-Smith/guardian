//! Prints tree-sitter-typescript's tree for a file, for writing checks against it: the TSX
//! grammar for `.tsx` and JavaScript files, the TypeScript one otherwise.
//! R3 exception: a developer tool; it allocates freely.
fn main() {
    let path = std::env::args().nth(1).expect("a path");
    let text = std::fs::read_to_string(&path).expect("readable");
    let extension = std::path::Path::new(&path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    let is_tsx = !["ts", "mts", "cts"].contains(&extension);
    let language = if is_tsx {
        tree_sitter_typescript::LANGUAGE_TSX
    } else {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT
    };
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&language.into())
        .expect("the grammar loads");
    let tree = parser.parse(&text, None).expect("a tree");
    let mut cursor = tree.walk();
    let mut depth = 0_usize;
    // Pre-order with field names, one node a line, indented by depth.
    loop {
        let node = cursor.node();
        if node.is_named() {
            let field = cursor
                .field_name()
                .map_or(String::new(), |name| format!("{name}: "));
            let leaf = if node.named_child_count() == 0 {
                format!(" `{}`", &text[node.byte_range()])
            } else {
                String::new()
            };
            println!("{}{field}{}{leaf}", "  ".repeat(depth), node.kind());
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
