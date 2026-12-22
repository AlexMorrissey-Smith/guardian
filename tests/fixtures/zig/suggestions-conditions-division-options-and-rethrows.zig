//! R5 exception: a fixture for other rules.
fn f(a: u32, b: u32) !u32 {
    if (!(a >= b)) return 0;
    const half = a / 2;
    const ratio = 1.5 / 2.0;
    std.debug.print("{d}\n", .{});
    try write(file, .{});
    return g() catch |err| return err;
}
