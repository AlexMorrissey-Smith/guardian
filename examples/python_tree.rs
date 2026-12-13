//! Prints tree-sitter-python's tree for a file, for writing checks against it.
//! R3 exception: a developer tool; it allocates freely.
fn main() {
    let path = std::env::args().nth(1).expect("a path");
    let text = std::fs::read_to_string(path).expect("readable");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .expect("the grammar loads");
    let tree = parser.parse(&text, None).expect("a tree");
    println!("{}", tree.root_node().to_sexp());
}
