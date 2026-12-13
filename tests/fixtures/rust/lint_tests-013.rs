mod a { pub fn f() { super::b::f(); } }
mod b { pub fn f() {} }