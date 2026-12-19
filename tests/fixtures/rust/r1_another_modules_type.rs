//! A field whose type is another module's, with the same name, isn't recursion.
mod zig {
    pub struct Program;
}

pub enum Program {
    Zig(zig::Program),
}

pub struct Node {
    next: Option<Box<self::Node>>,
}
