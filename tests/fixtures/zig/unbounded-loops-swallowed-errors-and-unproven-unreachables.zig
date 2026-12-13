//! R5 exception: fixture.
fn f() void {
    while (true) {}
    g() catch {};
    g() catch unreachable;
    // The buffer is sized at comptime, so this can't fail.
    g() catch unreachable;
}
