const std = @import("std");
pub fn grow(self: *Store) error{OutOfMemory}!void {
    self.items = try self.allocator.alloc(u8, 9);
}
pub fn initItems(self: *Store) error{OutOfMemory}!void {
    self.items = try self.allocator.alloc(u8, 9);
}
fn first(items: []const ?u8) u8 {
    return items[0] orelse unreachable;
}
fn proven(items: []const ?u8) u8 {
    return items[0] orelse unreachable; // The caller filled in every item.
}
fn swallow() void {
    run() catch |err| { _ = err; };
    run() catch |err| { log(err); };
}
fn address() *u32 {
    var count: u32 = 0;
    return &count;
}
fn slice(end: usize) []u8 {
    var bytes: [8]u8 = undefined;
    return bytes[0..end];
}
fn kept(given: []u8) []u8 {
    var rest: []u8 = given;
    return rest[1..];
}
fn static() *u32 {
    const Held = struct { var count: u32 = 0; };
    return &Held.count;
}
fn sentinel(gpa: std.mem.Allocator, name: []const u8) !void {
    const copy = try gpa.dupeZ(u8, name);
    defer gpa.free(copy[0..name.len]);
    const other: []u8 = try gpa.dupeZ(u8, name);
    defer gpa.free(other);
    const right = try gpa.dupeZ(u8, name);
    defer gpa.free(right);
}
fn many(a: u8, b: []u8, c: u16, d: bool, e: f32, f: u32) void {}
fn method(self: *Store, a: u8, b: []u8, c: u16, d: bool, e: f32) void {}
fn color(kind: Kind) u8 {
    return switch (kind) {
        .red, .green => 1,
        .blue => if (dark) 2 else 3,
        else => 4,
    };
}
fn number(kind: u8) u8 {
    return switch (kind) {
        0...3 => 1,
        else => 4,
    };
}
fn stops(kind: Kind) u8 {
    return switch (kind) {
        .red => 1,
        else => @panic("no such colour"),
    };
}
fn clock() i64 {
    _ = std.posix.read(0, &bytes);
    _ = std.time.ns_per_s;
    return std.time.timestamp();
}
fn waived() i64 {
    return std.time.timestamp(); // S28 exception: this is the project's clock.
}
pub fn main() void {
    _ = std.time.timestamp();
}
fn openTwo(ok: bool) !File {
    const file = try openFile();
    if (!ok) return error.Closed;
    return file;
}
pub fn encode(x: u8) u8 {
    return x;
}
pub fn decode(x: u8) u8 {
    return x;
}
pub fn packName(x: u8) u8 {
    return x;
}
pub fn unpackName(x: u8) u8 {
    return x;
}
test "name" {
    try std.testing.expect(unpackName(packName(3)) == 3);
}
const Kind = enum(u8) { red, green, blue, macos = 9 };
fn foreign() u8 {
    return switch (builtin.os.tag) {
        .macos => 1,
        else => 2,
    };
}
pub fn encodedLen(x: u8) u8 {
    return x;
}
pub fn decodedLen(x: u8) u8 {
    return x;
}
fn inner() *const u32 {
    const total = sum: {
        var total: u32 = 0;
        break :sum total;
    };
    return &total;
}
