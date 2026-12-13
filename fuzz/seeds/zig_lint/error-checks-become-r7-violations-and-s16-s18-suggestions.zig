//! R5 exception: fixture.
fn f() void {
    g() catch |err| switch (err) { error.A => {}, else => {} };
    g() catch |err| switch (err) { error.A => {}, else => log(err) };
}
fn push(q: *Q) error{ Full, Closed }!void {
    if (q.full) return error.Full;
}
