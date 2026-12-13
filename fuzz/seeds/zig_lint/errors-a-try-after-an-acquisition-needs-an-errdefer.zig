fn initBad(gpa: Allocator) !Pool {
    const nodes = try gpa.alloc(Node, 8);
    const free = try gpa.alloc(u16, 8);
    return .{ .nodes = nodes, .free = free };
}
fn initGood(gpa: Allocator) !Pool {
    const nodes = try gpa.alloc(Node, 8);
    errdefer gpa.free(nodes);
    const free = try gpa.alloc(u16, 8);
    return .{ .nodes = nodes, .free = free };
}
fn initStream(header: H) !Frame {
    const frame = try Frame.init(header);
    try frame.check();
    return frame;
}
fn branches(gpa: Allocator, small: bool) !void {
    if (small) {
        const a = try gpa.alloc(u8, 1);
        gpa.free(a);
    } else {
        try other();
    }
}
fn build(arena: Allocator) ![]u8 {
    const a = try arena.alloc(u8, 1);
    const b = try std.fmt.allocPrint(arena, "{d}", .{a.len});
    return b;
}
fn testHelper(gpa: Allocator) !void {
    const a = try gpa.alloc(u8, 1);
    const b = try gpa.alloc(u8, 1);
}
fn createLog(dir: Dir) error{Full}!void {
    if (dir.full) return error.Full;
}
fn openLog(dir: Dir) !File {
    try createLog(dir);
    return try dir.openFile("log");
}
