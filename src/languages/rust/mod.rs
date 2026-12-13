//! Rust: comments from a lexer of its own. The checks on `syn`'s syntax tree come in the
//! next phase; until then Rust files get the checks every language shares (R11, R20).

mod lexer;

pub use lexer::comments;
