//! R5 exception: a fixture for other rules.
fn f() void {
    while (true) {}
    g() catch {};
    g() catch unreachable;
    // The buffer is sized at comptime, so this can't fail.
    g() catch unreachable;
}
