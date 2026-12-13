struct A;
struct B;
impl A { fn f(&self) { self.g(); } fn g(&self) {} }
impl B { fn g(&self) { self.f(); } fn f(&self) {} }