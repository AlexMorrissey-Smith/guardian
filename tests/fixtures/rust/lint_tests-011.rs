struct A;
struct B;
impl A { fn run(&self) { B::run(); } }
impl B { fn run() {} }