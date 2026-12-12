//! Whole-program checks that `tidy` can't make from one file at a time. Reads the LLVM IR of a
//! Debug build, where every call is still a call, and reports for functions from the project's
//! source directories:
//!
//!   R1  recursion, including across files and through standard-library callbacks;
//!   R3  a single stack array of `stack_array_bytes_max` or more;
//!   S14 a stack array of `stack_array_bytes_near` or more (near the R3 limit).
//!
//! It also prints the deepest call chain that starts in project code outside the tests (the
//! code that ships), with an estimate of its stack use.
//! Debug frames are larger than release ones, so treat that figure as an upper estimate.
//!
//! Usage: `zig build callgraph`, or `callgraph <file.ll> <source-dir>...`.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: most functions here are small parsers; the tests below pin their behavior.
//! S13 exception: a command-line tool; it reports on stderr.

const std = @import("std");
const Io = std.Io;
const assert = std.debug.assert;

const stack_array_bytes_max = 4096;
const stack_array_bytes_near = 1024;
const ir_bytes_max = 1024 * 1024 * 1024;
const source_bytes_max = 16 * 1024 * 1024;
const cycle_names_shown_max = 6;
const chain_names_shown_max = 8;
const unvisited = std.math.maxInt(u32);
const unbounded = std.math.maxInt(u64);

const Function = struct {
    name: []const u8,
    subprogram: ?u32,
    /// Sum of this function's `alloca` sizes where the type's size is known.
    frame_bytes: u64,
    largest_array_bytes: u64,
    callee_names: std.ArrayList([]const u8),
    callees: std.ArrayList(u32),
};

const Subprogram = struct { file: u32, line: u32 };

const Program = struct {
    functions: std.ArrayList(Function) = .empty,
    subprograms: std.AutoHashMapUnmanaged(u32, Subprogram) = .empty,
    files: std.AutoHashMapUnmanaged(u32, []const u8) = .empty,
};

const Location = struct { path: []const u8, line: u32 };

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const args = try init.minimal.args.toSlice(arena);
    if (args.len < 3) {
        std.debug.print("usage: callgraph <file.ll> <source-dir>...\n", .{});
        std.process.exit(2);
    }
    const limit: Io.Limit = .limited(ir_bytes_max);
    const ir = try Io.Dir.cwd().readFileAlloc(init.io, args[1], arena, limit);
    var program: Program = .{};
    try parseIr(arena, ir, &program);
    try resolveCalls(arena, &program);

    // The IR names files by absolute path, so compare against absolute roots.
    const roots = try arena.alloc([]const u8, args.len - 2);
    for (roots, args[2..]) |*root, arg| {
        root.* = try Io.Dir.cwd().realPathFileAlloc(init.io, arg, arena);
    }
    var checker: Checker = .{
        .arena = arena,
        .io = init.io,
        .program = &program,
        .roots = roots,
    };
    const components = try checker.stronglyConnectedComponents();
    var violations = try checker.checkRecursion(components);
    violations += try checker.checkStackArrays();
    try checker.reportDeepestChain(components);
    if (violations > 0) {
        std.debug.print("callgraph: {d} violation(s).\n", .{violations});
        std.process.exit(1);
    }
}

fn parseIr(arena: std.mem.Allocator, ir: []const u8, program: *Program) !void {
    var lines = std.mem.splitScalar(u8, ir, '\n');
    var current: ?*Function = null;
    // n bytes split into at most n + 1 lines, plus one pass to see the end.
    for (0..ir.len + 2) |_| {
        const line = lines.next() orelse break;
        if (std.mem.startsWith(u8, line, "define ")) {
            current = try program.functions.addOne(arena);
            current.?.* = .{
                .name = parseName(line, std.mem.findScalar(u8, line, '@').? + 1),
                .subprogram = parseReference(line, "!dbg !"),
                .frame_bytes = 0,
                .largest_array_bytes = 0,
                .callee_names = .empty,
                .callees = .empty,
            };
        } else if (current) |function| {
            if (std.mem.eql(u8, line, "}")) {
                current = null;
            } else {
                try parseInstruction(arena, line, function);
            }
        } else if (line.len > 0 and line[0] == '!') {
            try parseMetadata(arena, line, program);
        }
    } else unreachable;
    assert(current == null);
}

fn parseInstruction(arena: std.mem.Allocator, line: []const u8, function: *Function) !void {
    assert(!std.mem.startsWith(u8, line, "define "));
    if (std.mem.find(u8, line, "= alloca ")) |position| {
        const type_text = line[position + "= alloca ".len ..];
        const end = std.mem.find(u8, type_text, ", align") orelse type_text.len;
        const bytes = typeSize(type_text[0..end]);
        function.frame_bytes +|= bytes;
        if (type_text[0] == '[') {
            function.largest_array_bytes = @max(function.largest_array_bytes, bytes);
        }
        return;
    }
    const call = std.mem.find(u8, line, "call ") orelse std.mem.find(u8, line, "invoke ") orelse
        return;
    const at = std.mem.findScalarPos(u8, line, call, '@') orelse return;
    // An indirect call (`call void %5(...)`) has its callee before any `@`, which would then be
    // an argument. Those calls go through a pointer, which R9 already forbids.
    if (std.mem.findScalar(u8, line[call..at], '%')) |percent| {
        if (std.mem.findScalar(u8, line[call + percent .. at], '(') != null) return;
    }
    const name = parseName(line, at + 1);
    if (std.mem.startsWith(u8, name, "llvm.")) return;
    try function.callee_names.append(arena, name);
}

/// Parses an IR global name starting at `start`: either `"quoted name"` or `bare.name(`.
fn parseName(line: []const u8, start: usize) []const u8 {
    assert(start <= line.len);
    if (start < line.len and line[start] == '"') {
        const end = std.mem.findScalarPos(u8, line, start + 1, '"') orelse line.len;
        return line[start + 1 .. end];
    }
    var end = start;
    for (line[start..]) |character| {
        if (character == '(' or character == ' ' or character == ',') break;
        end += 1;
    }
    assert(end <= line.len);
    return line[start..end];
}

/// The number after the last `prefix` in `line`, as in `!dbg !42`.
fn parseReference(line: []const u8, prefix: []const u8) ?u32 {
    assert(prefix.len > 0);
    const position = std.mem.findLast(u8, line, prefix) orelse return null;
    return leadingNumber(line[position + prefix.len ..]);
}

fn leadingNumber(text: []const u8) ?u32 {
    var end: usize = 0;
    for (text) |character| {
        if (!std.ascii.isDigit(character)) break;
        end += 1;
    }
    assert(end <= text.len);
    return std.fmt.parseInt(u32, text[0..end], 10) catch null;
}

fn parseMetadata(arena: std.mem.Allocator, line: []const u8, program: *Program) !void {
    assert(line[0] == '!');
    const id = leadingNumber(line[1..]) orelse return;
    if (std.mem.find(u8, line, "= distinct !DISubprogram(") != null) {
        const file = parseReference(line, "file: !") orelse return;
        const line_number = parseReference(line, ", line: ") orelse return;
        try program.subprograms.put(arena, id, .{ .file = file, .line = line_number });
    } else if (std.mem.find(u8, line, "= !DIFile(") != null) {
        const filename = quotedField(line, "filename: \"") orelse return;
        const directory = quotedField(line, "directory: \"") orelse return;
        const path = try std.fs.path.join(arena, &.{ directory, filename });
        try program.files.put(arena, id, path);
    }
}

fn quotedField(line: []const u8, prefix: []const u8) ?[]const u8 {
    assert(prefix.len > 0);
    const start = (std.mem.find(u8, line, prefix) orelse return null) + prefix.len;
    const end = std.mem.findScalarPos(u8, line, start, '"') orelse return null;
    return line[start..end];
}

/// Bytes of an IR type such as `i32`, `ptr` or `[64 x [8 x i8]]`. Struct types count as 0,
/// so frame sizes are an estimate.
fn typeSize(type_text: []const u8) u64 {
    var text = std.mem.trim(u8, type_text, " ");
    var count: u64 = 1;
    for (0..type_text.len) |_| {
        if (text.len == 0 or text[0] != '[') break;
        const x = std.mem.find(u8, text, " x ") orelse return 0;
        count *|= std.fmt.parseInt(u64, text[1..x], 10) catch return 0;
        text = std.mem.trimEnd(u8, text[x + 3 ..], "]");
    }
    return count *| elementSize(text);
}

fn elementSize(text: []const u8) u64 {
    const named = [_]struct { []const u8, u64 }{ .{ "ptr", 8 }, .{ "float", 4 }, .{ "double", 8 } };
    for (named) |entry| {
        if (std.mem.eql(u8, text, entry[0])) return entry[1];
    }
    if (text.len < 2 or text[0] != 'i') return 0; // Structs and other named types: unknown.
    const bits = std.fmt.parseInt(u64, text[1..], 10) catch return 0;
    return std.math.divCeil(u64, bits, 8) catch unreachable; // Dividing by 8 can't fail.
}

fn resolveCalls(arena: std.mem.Allocator, program: *Program) !void {
    var index_of: std.StringHashMapUnmanaged(u32) = .empty;
    for (program.functions.items, 0..) |function, index| {
        try index_of.put(arena, function.name, @intCast(index));
    }
    for (program.functions.items) |*function| {
        for (function.callee_names.items) |name| {
            const callee = index_of.get(name) orelse continue; // Declared, defined elsewhere.
            try function.callees.append(arena, callee);
        }
        assert(function.callees.items.len <= function.callee_names.items.len);
    }
}

const Tarjan = struct {
    const Frame = struct { function: u32, edge: u32 };

    arena: std.mem.Allocator,
    order: []u32,
    low: []u32,
    on_stack: []bool,
    counter: u32,
    frames: std.ArrayList(Frame),
    stack: std.ArrayList(u32),
    components: std.ArrayList([]const u32),

    fn init(arena: std.mem.Allocator, functions: []const Function) !Tarjan {
        const tarjan: Tarjan = .{
            .arena = arena,
            .order = try arena.alloc(u32, functions.len),
            .low = try arena.alloc(u32, functions.len),
            .on_stack = try arena.alloc(bool, functions.len),
            .counter = 0,
            .frames = .empty,
            .stack = .empty,
            .components = .empty,
        };
        @memset(tarjan.order, unvisited);
        @memset(tarjan.on_stack, false);
        return tarjan;
    }

    fn visit(t: *Tarjan, function: u32) !void {
        assert(t.order[function] == unvisited);
        t.order[function] = t.counter;
        t.low[function] = t.counter;
        t.counter += 1;
        try t.stack.append(t.arena, function);
        t.on_stack[function] = true;
        try t.frames.append(t.arena, .{ .function = function, .edge = 0 });
    }

    /// Leaves the function on top of the frames; if it roots a component, pops the component.
    fn finish(t: *Tarjan) !void {
        const finished = t.frames.pop().?.function;
        if (t.frames.getLastOrNull()) |parent| {
            t.low[parent.function] = @min(t.low[parent.function], t.low[finished]);
        }
        if (t.low[finished] != t.order[finished]) return;
        var members: std.ArrayList(u32) = .empty;
        for (0..t.order.len) |_| {
            const member = t.stack.pop().?;
            t.on_stack[member] = false;
            try members.append(t.arena, member);
            if (member == finished) break;
        } else unreachable;
        assert(members.items.len > 0);
        try t.components.append(t.arena, members.items);
    }
};

const Checker = struct {
    arena: std.mem.Allocator,
    io: Io,
    program: *const Program,
    roots: []const []const u8,
    /// Source lines by path, for reading exception comments.
    sources: std.StringHashMapUnmanaged([]const []const u8) = .empty,

    fn location(c: *const Checker, function: Function) ?Location {
        const subprogram = c.program.subprograms.get(function.subprogram orelse return null) orelse
            return null;
        const path = c.program.files.get(subprogram.file) orelse return null;
        for (c.roots) |root| {
            const inside = std.mem.startsWith(u8, path, root) and path.len > root.len and
                std.fs.path.isSep(path[root.len]);
            if (!inside) continue;
            return .{ .path = path, .line = subprogram.line };
        }
        return null;
    }

    /// Tarjan's algorithm, written with an explicit stack (R1). Components come out callees
    /// first, which is the order the stack-depth estimate needs.
    fn stronglyConnectedComponents(c: *Checker) ![]const []const u32 {
        const functions = c.program.functions.items;
        var tarjan: Tarjan = try .init(c.arena, functions);
        var edge_count: usize = 0;
        for (functions) |function| edge_count += function.callees.items.len;

        for (0..functions.len) |start| {
            if (tarjan.order[start] != unvisited) continue;
            try tarjan.visit(@intCast(start));
            // Each step either follows an edge or finishes a function.
            for (0..edge_count + functions.len + 1) |_| {
                if (tarjan.frames.items.len == 0) break;
                const top = &tarjan.frames.items[tarjan.frames.items.len - 1];
                const callees = functions[top.function].callees.items;
                if (top.edge < callees.len) {
                    const callee = callees[top.edge];
                    top.edge += 1;
                    if (tarjan.order[callee] == unvisited) {
                        try tarjan.visit(callee);
                    } else if (tarjan.on_stack[callee]) {
                        const low = &tarjan.low[top.function];
                        low.* = @min(low.*, tarjan.order[callee]);
                    }
                } else {
                    try tarjan.finish();
                }
            } else unreachable;
        }
        assert(tarjan.stack.items.len == 0);
        return tarjan.components.items;
    }

    fn isCyclic(c: *const Checker, component: []const u32) bool {
        assert(component.len > 0);
        if (component.len > 1) return true;
        const only = component[0];
        return std.mem.findScalar(u32, c.program.functions.items[only].callees.items, only) != null;
    }

    fn hasProjectMember(c: *const Checker, component: []const u32) bool {
        assert(component.len > 0);
        for (component) |member| {
            if (c.location(c.program.functions.items[member]) != null) return true;
        }
        return false;
    }

    fn checkRecursion(c: *Checker, components: []const []const u32) !u32 {
        var violations: u32 = 0;
        for (components) |component| {
            if (!c.isCyclic(component)) continue;
            var cycle: Io.Writer.Allocating = .init(c.arena);
            for (component, 0..) |member, shown| {
                if (shown == cycle_names_shown_max) {
                    try cycle.writer.writeAll(", ...");
                    break;
                }
                if (shown > 0) try cycle.writer.writeAll(", ");
                try cycle.writer.writeAll(c.program.functions.items[member].name);
            }
            for (component) |member| {
                const function = c.program.functions.items[member];
                const at = c.location(function) orelse continue;
                if (try c.isExcepted(at, "R1 exception:")) continue;
                std.debug.print("{s}:{d}: R1: {s} is recursive (cycle: {s})\n", .{
                    at.path, at.line, function.name, cycle.written(),
                });
                violations += 1;
            }
        }
        return violations;
    }

    fn checkStackArrays(c: *Checker) !u32 {
        var violations: u32 = 0;
        for (c.program.functions.items) |function| {
            const bytes = function.largest_array_bytes;
            if (bytes < stack_array_bytes_near) continue;
            const at = c.location(function) orelse continue;
            if (bytes >= stack_array_bytes_max) {
                if (try c.isExcepted(at, "R3 exception:")) continue;
                std.debug.print("{s}:{d}: R3: {s} puts a {d}-byte array on the stack\n", .{
                    at.path, at.line, function.name, bytes,
                });
                violations += 1;
            } else if (!try c.isExcepted(at, "S14 exception:")) {
                std.debug.print("{s}:{d}: S14 (R3): {s} puts a {d}-byte array on the stack\n", .{
                    at.path, at.line, function.name, bytes,
                });
            }
        }
        return violations;
    }

    /// Longest path by estimated frame size, computed callees first over the components.
    fn reportDeepestChain(c: *Checker, components: []const []const u32) !void {
        const functions = c.program.functions.items;
        const depth = try c.arena.alloc(u64, functions.len);
        const next = try c.arena.alloc(?u32, functions.len);
        for (components) |component| {
            // Recursion inside the standard library (panic and format paths) isn't the
            // project's to fix, so it counts as one frame. Project recursion is unbounded.
            const cyclic = c.isCyclic(component);
            const project_cyclic = cyclic and c.hasProjectMember(component);
            for (component) |member| {
                next[member] = null;
                if (project_cyclic) {
                    depth[member] = unbounded;
                    continue;
                }
                if (cyclic) {
                    depth[member] = functions[member].frame_bytes;
                    continue;
                }
                var deepest: u64 = 0;
                for (functions[member].callees.items) |callee| {
                    if (depth[callee] > deepest) {
                        deepest = depth[callee];
                        next[member] = callee;
                    }
                }
                const frame = functions[member].frame_bytes;
                depth[member] = if (deepest == unbounded) unbounded else deepest +| frame;
            }
        }
        var start: ?u32 = null;
        for (functions, 0..) |function, index| {
            if (c.location(function) == null) continue;
            if (isTestCode(function.name)) continue;
            if (start == null or depth[index] > depth[start.?]) start = @intCast(index);
        }
        const first = start orelse return;
        if (depth[first] == unbounded) {
            std.debug.print("callgraph: stack depth is unbounded: {s} reaches recursion\n", .{
                functions[first].name,
            });
        } else {
            std.debug.print("callgraph: deepest chain outside the tests, about {d} bytes " ++
                "in Debug frames:\n", .{
                depth[first],
            });
        }
        var cursor: ?u32 = first;
        for (0..chain_names_shown_max) |_| {
            const index = cursor orelse break;
            const function = functions[index];
            std.debug.print("  {s} ({d} bytes)\n", .{ function.name, function.frame_bytes });
            cursor = next[index];
        }
    }

    /// True for a test, the test runner, or a test helper: any part of the qualified name is
    /// `test`, or starts with `test` or `Test` (`table.test.full`, `tests.testOutcome`,
    /// `Store.TestContext.open`, `test_runner.main`).
    fn isTestCode(name: []const u8) bool {
        assert(name.len > 0);
        var parts = std.mem.splitScalar(u8, name, '.');
        for (0..name.len + 1) |_| {
            const part = parts.next() orelse return false;
            if (std.mem.startsWith(u8, part, "test")) return true;
            if (std.mem.startsWith(u8, part, "Test")) return true;
        } else unreachable;
    }

    /// True when `marker` is in the comment block directly above the function, or in a
    /// file-wide `//!` comment.
    fn isExcepted(c: *Checker, at: Location, marker: []const u8) !bool {
        assert(marker.len > 0);
        const lines = try c.sourceLines(at.path);
        if (at.line == 0 or at.line > lines.len) return false;
        var above: usize = at.line - 1;
        for (0..at.line - 1) |_| {
            above -= 1;
            const trimmed = std.mem.trimStart(u8, lines[above], " \t");
            if (!std.mem.startsWith(u8, trimmed, "//")) break;
            if (std.mem.find(u8, trimmed, marker) != null) return true;
        }
        for (lines) |text| {
            const file_wide = std.mem.startsWith(u8, std.mem.trimStart(u8, text, " \t"), "//!");
            if (file_wide and std.mem.find(u8, text, marker) != null) return true;
        }
        return false;
    }

    fn sourceLines(c: *Checker, path: []const u8) ![]const []const u8 {
        if (c.sources.get(path)) |lines| return lines;
        const limit: Io.Limit = .limited(source_bytes_max);
        const text = try Io.Dir.cwd().readFileAlloc(c.io, path, c.arena, limit);
        var lines: std.ArrayList([]const u8) = .empty;
        var iterator = std.mem.splitScalar(u8, text, '\n');
        for (0..text.len + 2) |_| {
            try lines.append(c.arena, iterator.next() orelse break);
        } else unreachable;
        try c.sources.put(c.arena, path, lines.items);
        return lines.items;
    }
};

test "type sizes" {
    try std.testing.expectEqual(@as(u64, 4), typeSize("i32"));
    try std.testing.expectEqual(@as(u64, 1), typeSize("i1"));
    try std.testing.expectEqual(@as(u64, 8), typeSize("ptr"));
    try std.testing.expectEqual(@as(u64, 8192), typeSize("[8192 x i8]"));
    try std.testing.expectEqual(@as(u64, 512), typeSize("[64 x [2 x i32]]"));
    try std.testing.expectEqual(@as(u64, 0), typeSize("{ i32, i1 }"));
}

test "names and references" {
    const define = "define internal fastcc i1 @root.isEven(ptr %0) unnamed_addr #6 !dbg !103 {";
    const at = std.mem.findScalar(u8, define, '@').? + 1;
    try std.testing.expectEqualStrings("root.isEven", parseName(define, at));
    try std.testing.expectEqual(@as(?u32, 103), parseReference(define, "!dbg !"));
    try std.testing.expectEqual(@as(?u32, 5352), leadingNumber("5352 = !DIFile(filename: \"a\")"));
    const quoted = "call void @\"debug.FullPanic((x)).y\"(ptr %0)";
    const quoted_at = std.mem.findScalar(u8, quoted, '@').? + 1;
    try std.testing.expectEqualStrings("debug.FullPanic((x)).y", parseName(quoted, quoted_at));
}

test "recursion across functions is found, and only calls count" {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const ir =
        \\define void @a() !dbg !1 {
        \\  call void @b(ptr @c)
        \\}
        \\define void @b() !dbg !2 {
        \\  %1 = alloca [2048 x i8], align 1
        \\  call void @a()
        \\}
        \\define void @c() !dbg !3 {
        \\  %1 = load ptr, ptr %0
        \\  call void %1(ptr @a)
        \\}
    ;
    var program: Program = .{};
    try parseIr(arena, ir, &program);
    try resolveCalls(arena, &program);
    try std.testing.expectEqual(@as(usize, 3), program.functions.items.len);
    try std.testing.expectEqual(@as(u64, 2048), program.functions.items[1].largest_array_bytes);

    var checker: Checker = .{ .arena = arena, .io = undefined, .program = &program, .roots = &.{} };
    const components = try checker.stronglyConnectedComponents();
    var cyclic: u32 = 0;
    for (components) |component| {
        if (checker.isCyclic(component)) cyclic += @intCast(component.len);
    }
    try std.testing.expectEqual(@as(u32, 2), cyclic); // a and b; c's call is indirect.
}

test "test code is left out of the deepest chain" {
    try std.testing.expect(Checker.isTestCode("table.test.table: random operations"));
    try std.testing.expect(Checker.isTestCode("tests.testOutcome"));
    try std.testing.expect(Checker.isTestCode("Store.TestContext.open"));
    try std.testing.expect(Checker.isTestCode("test_runner.fuzz__func_1152"));
    try std.testing.expect(!Checker.isTestCode("Store.replay"));
    try std.testing.expect(!Checker.isTestCode("parse.Scanner.run"));
}
