//! R5 exception: a fixture for other rules.
const Pool = struct { len: usize, count: u32 };
const max_nodes = 16;
fn f(idx: u32, value: anytype, x: u8, y: anytype, z: anytype) void {
    if (idx == 0) {} else if (idx == 1) {} else if (idx == 2) {} else {}
}
