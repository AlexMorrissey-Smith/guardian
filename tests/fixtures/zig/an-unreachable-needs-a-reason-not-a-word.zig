//! R5 exception: a fixture for other rules.
fn f() void {
    // Fine.
    g() catch unreachable;
    g() catch unreachable; // Can't happen.
    // The buffer is sized at comptime, so this can't fail.
    g() catch unreachable;
    g() catch unreachable; // `g` only fails on empty input, and n > 0.
}
