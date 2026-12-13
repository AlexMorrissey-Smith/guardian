fn push(gpa: std.mem.Allocator) void { _ = gpa; }
fn testQueueInit(gpa: std.mem.Allocator) void { _ = gpa; }
var counter: u32 = 0;
const p: **u8 = undefined;
const callback: *const fn () void = undefined;
const names: []const []const u8 = &.{};
const x = @intFromPtr(p);
const info = @typeInfo(u8);
