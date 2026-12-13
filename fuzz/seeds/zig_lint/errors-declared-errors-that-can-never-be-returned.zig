fn push(q: *Q) error{ QueueFull, Closed }!void {
    if (q.full) return error.QueueFull;
}
fn read(q: *Q) error{ Empty, Closed }!u8 {
    return q.next();
}
fn decode(b: []const u8) error{Truncated}!u8 {
    const x = try parse(b);
    return x;
}
