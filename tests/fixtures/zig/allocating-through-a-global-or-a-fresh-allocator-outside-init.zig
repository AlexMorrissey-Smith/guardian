//! R5 exception: a fixture for other rules.
fn grow(n: u32) ![]u8 { return std.heap.page_allocator.alloc(u8, n); }
fn run(state: *State) void { use(state.arena.allocator()); }
fn init(state: *State) !void { state.gpa = std.heap.page_allocator; }
pub fn main() void { use(std.heap.smp_allocator); }
const global = std.heap.c_allocator;
test { use(std.heap.page_allocator); }
