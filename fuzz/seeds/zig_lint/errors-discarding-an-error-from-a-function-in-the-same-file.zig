fn flush() error{Full}!void {
    return error.Full;
}
fn size() u32 {
    return 1;
}
fn f(w: *W) void {
    _ = flush();
    _ = size();
    _ = w.flush();
}
