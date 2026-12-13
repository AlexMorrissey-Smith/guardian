fn f() void {
    g() catch |err| switch (err) { error.A => {}, else => {} };
    g() catch |err| switch (err) { error.A => {}, else => unreachable };
    g() catch |err| switch (err) { error.A => {}, else => log(err) };
    g() catch |err| switch (err) { error.A => {}, else => |e| return e };
    g() catch |err| switch (err) { error.A, error.B => {} };
    switch (mode) { .a => {}, else => {} }
}
