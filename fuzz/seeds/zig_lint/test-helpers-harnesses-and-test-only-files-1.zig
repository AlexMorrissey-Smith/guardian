fn expectSorted(items: []const u32) !void {
    for (items[1..], 0..) |item, index| {
        try expect(items[index] <= item);
    }
    std.debug.print("ok\n", .{});
}
test { try expectSorted(&.{ 1, 2 }); }
