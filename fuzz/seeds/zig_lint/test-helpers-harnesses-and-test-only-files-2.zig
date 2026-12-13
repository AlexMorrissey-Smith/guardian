pub fn one() u32 { return 1; }
fn testHelper(a: u32) !void {
    try expect(a > 0);
    try expect(a < 9);
    try expect(a != 3);
    try expect(a != 4);
}
fn harness(_: void, smith: *Smith) !void {
    const n = smith.value(u32);
    try expect(n >= 0);
    try expect(one() == 1);
    try expect(n != 5);
}
const TestContext = struct {
    fn path(c: *const TestContext) []const u8 {
        const a = c.buffer;
        const b = a[0..c.size];
        const d = b;
        return d;
    }
};
test { try std.testing.fuzz({}, harness, .{ .corpus = &.{} }); }
