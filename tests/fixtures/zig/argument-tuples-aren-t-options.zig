//! R5 exception: fixture.
fn f() !void {
    try std.testing.checkAllAllocationFailures(gpa, testInit, .{});
}
