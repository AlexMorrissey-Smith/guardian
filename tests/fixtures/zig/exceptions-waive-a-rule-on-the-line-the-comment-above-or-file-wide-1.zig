fn f() void {
    // R2 exception: the event loop runs until the process exits.
    while (true) {}
    g() catch {}; // R7 exception: best-effort log flush.
}
var counter: u32 = 0;
