//! A small example that follows every rule in AGENTS.md, with one test of each kind that R10
//! asks for: limits, allocation failure, a seeded model test and a fuzz test. Delete it once
//! your own code is here.

const std = @import("std");
const assert = std.debug.assert;

/// Nodes link to each other by u16 index, so there can be at most 2^16 of them.
pub const node_count_max = 1024;
/// Bounds every queue; chosen so a full queue of events fits in 64 KiB.
pub const event_count_max = 4096;
/// Bytes in an encoded event: a little-endian u32 id, then one byte of kind.
pub const event_size = 5;

comptime {
    assert(node_count_max <= std.math.maxInt(u16));
    assert(event_count_max * @sizeOf(Event) <= 64 * 1024);
    assert(event_size == @sizeOf(u32) + @sizeOf(EventKind));
}

pub const Node = struct {
    next: ?u16,
    value: u32,
};

/// Follows `next` links from `start` and returns the index of the first node holding `target`.
pub fn find(nodes: []const Node, start: u16, target: u32) ?u16 {
    assert(nodes.len <= node_count_max);
    assert(start < nodes.len);

    var cursor: ?u16 = start;
    for (0..node_count_max) |_| {
        const index = cursor orelse return null;
        assert(index < nodes.len);
        if (nodes[index].value == target) return index;
        cursor = nodes[index].next;
    } else unreachable; // More hops than nodes means the list has a cycle.
}

pub const EventKind = enum(u8) { created, updated, deleted };

pub const Event = struct {
    id: u32,
    kind: EventKind,
};

/// Decodes untrusted bytes, so it returns errors rather than asserting (R5).
pub fn decodeEvent(bytes: []const u8) error{ Truncated, InvalidKind }!Event {
    if (bytes.len < event_size) return error.Truncated;
    const kind = std.enums.fromInt(EventKind, bytes[4]) orelse return error.InvalidKind;
    const event: Event = .{ .id = std.mem.readInt(u32, bytes[0..4], .little), .kind = kind };
    assert(@backingInt(event.kind) == bytes[4]);
    return event;
}

pub fn encodeEvent(event: Event, target: *[event_size]u8) void {
    std.mem.writeInt(u32, target[0..4], event.id, .little);
    target[4] = @backingInt(event.kind);
    assert(target[4] == @backingInt(event.kind));
    assert(std.mem.readInt(u32, target[0..4], .little) == event.id);
}

/// A first-in, first-out ring buffer. Its memory is reserved once, in `init`.
pub const Queue = struct {
    events: []Event,
    head: u32,
    count: u32,

    pub fn init(gpa: std.mem.Allocator, event_count: u32) error{OutOfMemory}!Queue {
        assert(event_count > 0);
        assert(event_count <= event_count_max);
        return .{ .events = try gpa.alloc(Event, event_count), .head = 0, .count = 0 };
    }

    pub fn deinit(queue: *Queue, gpa: std.mem.Allocator) void {
        gpa.free(queue.events);
        queue.* = undefined;
    }

    pub fn push(queue: *Queue, event: Event) error{QueueFull}!void {
        assert(queue.count <= queue.events.len);
        if (queue.count < queue.events.len) {
            const capacity: u32 = @intCast(queue.events.len);
            queue.events[(queue.head + queue.count) % capacity] = event;
            queue.count += 1;
        } else {
            return error.QueueFull;
        }
        assert(queue.count >= 1);
    }

    pub fn pop(queue: *Queue) ?Event {
        assert(queue.count <= queue.events.len);
        if (queue.count == 0) return null;
        const event = queue.events[queue.head];
        const capacity: u32 = @intCast(queue.events.len);
        queue.head = (queue.head + 1) % capacity;
        queue.count -= 1;
        assert(queue.head < capacity);
        return event;
    }
};

/// Hands out node indices from a fixed pool. `init` makes two allocations, so a failure in the
/// second must undo the first; the allocation-failure test below proves it does.
pub const Pool = struct {
    nodes: []Node,
    /// A stack of indices into `nodes` that are not in use.
    free: []u16,
    free_count: u32,

    pub fn init(gpa: std.mem.Allocator, node_count: u16) error{OutOfMemory}!Pool {
        assert(node_count > 0);
        assert(node_count <= node_count_max);
        const nodes = try gpa.alloc(Node, node_count);
        errdefer gpa.free(nodes);
        const free = try gpa.alloc(u16, node_count);

        for (free, 0..) |*slot, index| slot.* = @intCast(node_count - 1 - index);
        return .{ .nodes = nodes, .free = free, .free_count = node_count };
    }

    pub fn deinit(pool: *Pool, gpa: std.mem.Allocator) void {
        gpa.free(pool.free);
        gpa.free(pool.nodes);
        pool.* = undefined;
    }

    pub fn acquire(pool: *Pool) error{PoolEmpty}!u16 {
        assert(pool.free_count <= pool.free.len);
        if (pool.free_count == 0) return error.PoolEmpty;
        pool.free_count -= 1;
        const index = pool.free[pool.free_count];
        assert(index < pool.nodes.len);
        return index;
    }

    pub fn release(pool: *Pool, index: u16) void {
        assert(index < pool.nodes.len);
        assert(pool.free_count < pool.free.len);
        pool.free[pool.free_count] = index;
        pool.free_count += 1;
    }
};

test "find follows links and stops at the end" {
    const nodes = [_]Node{
        .{ .next = 1, .value = 10 },
        .{ .next = null, .value = 20 },
    };
    try std.testing.expectEqual(@as(?u16, 1), find(&nodes, 0, 20));
    try std.testing.expectEqual(@as(?u16, null), find(&nodes, 0, 30));
}

/// A chain of `node_count_max` nodes, each linking to the next. Built at compile time, so it
/// lives in static memory rather than on the stack.
fn testLongestChain() [node_count_max]Node {
    @setEvalBranchQuota(10 * node_count_max);
    var nodes: [node_count_max]Node = undefined;
    for (&nodes, 0..) |*node, index| {
        const last = index + 1 == node_count_max;
        node.* = .{ .next = if (last) null else @intCast(index + 1), .value = @intCast(index) };
    }
    assert(nodes[node_count_max - 1].next == null);
    return nodes;
}

// Goal: `find`'s bound is exactly the node limit. Method: walk the longest legal chain to its
// last node, which takes every hop the bound allows.
test "find walks a chain of the maximum length" {
    const chain = comptime testLongestChain();
    const last: u16 = node_count_max - 1;
    try std.testing.expectEqual(@as(?u16, last), find(&chain, 0, last));
}

// Goal: the queue behaves at every limit. Method: empty, one item, exactly full, one past full.
test "queue at its limits" {
    var queue: Queue = try .init(std.testing.allocator, 2);
    defer queue.deinit(std.testing.allocator);

    try std.testing.expectEqual(@as(?Event, null), queue.pop());
    try queue.push(.{ .id = 1, .kind = .created });
    try queue.push(.{ .id = 2, .kind = .updated });
    try std.testing.expectError(error.QueueFull, queue.push(.{ .id = 3, .kind = .deleted }));
    try std.testing.expectEqual(@as(u32, 1), queue.pop().?.id);
    try std.testing.expectEqual(@as(u32, 2), queue.pop().?.id);
    try std.testing.expectEqual(@as(?Event, null), queue.pop());
}

// Goal: a pool hands out each index once. Method: drain it, check it's empty, give one back.
test "pool at its limits" {
    var pool: Pool = try .init(std.testing.allocator, 3);
    defer pool.deinit(std.testing.allocator);

    var seen: [3]bool = @splat(false);
    for (0..3) |_| seen[try pool.acquire()] = true;
    try std.testing.expectEqualSlices(bool, &.{ true, true, true }, &seen);
    try std.testing.expectError(error.PoolEmpty, pool.acquire());
    pool.release(1);
    try std.testing.expectEqual(@as(u16, 1), try pool.acquire());
}

fn testPoolInitAndDeinit(gpa: std.mem.Allocator) error{OutOfMemory}!void {
    var pool: Pool = try .init(gpa, 8);
    pool.deinit(gpa);
}

// Goal: `Pool.init` cleans up when any allocation fails. Method: fail each allocation in turn;
// std.testing.allocator then reports any leak.
test "pool init frees everything when an allocation fails" {
    const allocator = std.testing.allocator;
    // S6 exception: `.{}` is the empty tuple of extra arguments, not a set of options.
    try std.testing.checkAllAllocationFailures(allocator, testPoolInitAndDeinit, .{});
}

// Goal: the queue matches a simple model under any sequence of pushes and pops. Method: random
// operations from the test seed; a failure prints the seed, so `--seed` replays it exactly.
test "queue matches a model under random operations" {
    var prng: std.Random.DefaultPrng = .init(std.testing.random_seed);
    const random = prng.random();
    var queue: Queue = try .init(std.testing.allocator, 8);
    defer queue.deinit(std.testing.allocator);

    // A ring twice the queue's capacity, so model indices never collide.
    const model_count_max = 16;
    var model: [model_count_max]u32 = undefined;
    var model_head: u32 = 0;
    var model_tail: u32 = 0;
    for (0..1000) |step| {
        if (random.boolean()) {
            const event: Event = .{ .id = @intCast(step), .kind = .created };
            const full = model_tail - model_head == 8;
            if (full) {
                try std.testing.expectError(error.QueueFull, queue.push(event));
            } else {
                try queue.push(event);
                model[model_tail % model_count_max] = event.id;
                model_tail += 1;
            }
        } else {
            const empty = model_tail == model_head;
            const expected: ?u32 = if (empty) null else model[model_head % model_count_max];
            if (!empty) model_head += 1;
            const actual: ?u32 = if (queue.pop()) |event| event.id else null;
            try std.testing.expectEqual(expected, actual);
        }
    }
}

fn testDecodeEvent(_: void, smith: *std.testing.Smith) anyerror!void {
    var bytes: [event_size + 3]u8 = @splat(0);
    const length = smith.slice(&bytes);
    assert(length <= bytes.len);
    const event = decodeEvent(bytes[0..length]) catch |err| switch (err) {
        error.Truncated => return std.testing.expect(length < event_size),
        error.InvalidKind => return std.testing.expect(bytes[4] > 2),
    };
    var encoded: [event_size]u8 = undefined;
    encodeEvent(event, &encoded);
    try std.testing.expectEqualSlices(u8, bytes[0..event_size], &encoded);
}

// Goal: decoding never crashes, and whatever decodes re-encodes to the same bytes. Method: fuzz
// the input with `zig build test --fuzz`. A plain test run tries only a few inputs, so the
// boundaries get their own test below.
test "decoding any bytes is safe and round-trips" {
    // S6 exception: no seed corpus. In 0.17 a corpus entry feeds the fuzzer's choices, not
    // the bytes under test, so boundary cases live in "decoding at its limits".
    try std.testing.fuzz({}, testDecodeEvent, .{});
}

// Goal: the decoder's limits. Method: one byte short, exactly enough, and each side of the
// largest valid kind.
test "decoding at its limits" {
    try std.testing.expectError(error.Truncated, decodeEvent(&.{ 7, 0, 0, 0 }));
    const event = try decodeEvent(&.{ 7, 1, 0, 0, 2 });
    try std.testing.expectEqual(@as(u32, 0x107), event.id);
    try std.testing.expectEqual(EventKind.deleted, event.kind);
    try std.testing.expectError(error.InvalidKind, decodeEvent(&.{ 7, 0, 0, 0, 3 }));

    var encoded: [event_size]u8 = undefined;
    encodeEvent(event, &encoded);
    try std.testing.expectEqualSlices(u8, &.{ 7, 1, 0, 0, 2 }, &encoded);
}

test {
    std.testing.refAllDecls(@This());
}
