const std = @import("std");
fn tail(n: u32) u32 {
    return @call(.always_tail, other, .{n});
}
pub fn find(start: ?*Node) u32 {
    var node = start;
    while (node) |at| node = at.next;
    return start.?.value;
}
fn fine(start: ?*Node, count: u32) u32 {
    var node = start;
    // Ends: the list has no cycle, as `link` asserts.
    while (node) |at| node = at.next;
    while (items.next()) |item| use(item);
    var i: u32 = 0;
    while (i < count) : (i += 1) {}
    if (start != null and start.?.value > 0) return 1;
    return start.?.value; // The caller checked that it isn't empty.
}
fn casts(p: *const u32, q: [*]u8, r: *anyopaque) *u32 {
    @setRuntimeSafety(false);
    return @constCast(p);
}
extern "c" fn getenv(name: [*:0]const u8) ?*anyopaque;
export fn entry(name: [*c]const u8) void {
    _ = name;
}
fn big() void {
    var bytes: [4 * 1024]u8 = undefined;
    var words: [1024]u32 = undefined;
    var small: [1023]u32 = undefined;
}
fn kind(x: u8) u8 {
    return switch (x) {
        0 => 1,
        else => unreachable,
    };
}
fn reflect(T: type) bool {
    return @hasField(T, "a") and @hasDecl(T, "b") and @typeName(T).len > 0;
}
test "nothing" {
    _ = find;
}
test "skipped" {
    return error.SkipZigTest;
}
test "fine" {
    const p: [*]u8 = undefined;
    try std.testing.expectEqual(1, fine(null, 1));
}
test {
    _ = find;
}
