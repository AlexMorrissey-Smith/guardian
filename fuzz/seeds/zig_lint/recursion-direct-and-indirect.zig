fn a() void { b(); }
fn b() void { a(); }
const S = struct { fn c(self: S) void { self.c(); } };
fn d() void { other.d(); }
fn List(comptime T: type) type { return struct { next: ?*List(T) }; }
const V = struct { fn hint(v: V) void { polyHint(v); } };
fn polyHint(v: V) void { hint(v); }
fn hint(v: V) void { _ = v; }
