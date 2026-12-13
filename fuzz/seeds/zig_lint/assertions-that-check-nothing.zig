fn f(n: u32, s: []const u8) void {
    assert(true);
    assert(n == n);
    assert(n > 0 or true);
    assert(s.len >= 0);
    g(n);
}
