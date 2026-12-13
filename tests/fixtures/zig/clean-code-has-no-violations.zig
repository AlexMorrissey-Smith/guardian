const assert = @import("std").debug.assert;
fn add(a: u32, b: u32) u32 {
    assert(a < 1000);
    assert(b < 1000);
    const sum = a + b;
    assert(sum >= a);
    return sum;
}
fn init(gpa: std.mem.Allocator) !void {
    _ = gpa;
}
