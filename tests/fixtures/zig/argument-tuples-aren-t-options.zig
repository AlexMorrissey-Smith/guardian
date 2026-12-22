//! R5 exception: a fixture for other rules.
fn f() !void {
    try std.testing.checkAllAllocationFailures(gpa, testInit, .{});
}
