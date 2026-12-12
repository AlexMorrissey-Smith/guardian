//! Mutation testing: are the tests and assertions checking anything? Makes one small change
//! at a time to a source file (flips `<` to `<=`, `and` to `or`, `+` to `-`, `0` to `1`), runs
//! the tests, and reports each change they don't notice as S15. A surviving mutant marks code
//! whose behavior no test or assertion pins down.
//!
//! Usage: `zig build mutate -- [--max N] <file.zig> [-- <test command>...]`. The default test
//! command is `zig build unit`. Tests, `test*` helper functions, `comptime` blocks and
//! `assert(...)` conditions aren't mutated: they are the checks, not the behavior checked.
//!
//! The file is restored after every mutant. If a run is interrupted, the untouched original is
//! in `<file>.mutate-original`; the next run refuses to start until you restore it.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: a small driver around `zig build`; the test below pins mutant selection.
//! S13 exception: a command-line tool; it reports on stderr.

const std = @import("std");
const Ast = std.zig.Ast;
const Io = std.Io;
const assert = std.debug.assert;

const source_bytes_max = 16 * 1024 * 1024;
const output_bytes_max = 64 * 1024 * 1024;
const mutants_max_default = 100;
const default_command = [_][]const u8{ "zig", "build", "unit" };

const Mutant = struct {
    line: u32,
    start: u32,
    end: u32,
    original: []const u8,
    replacement: []const u8,
};

const Options = struct {
    path: []const u8,
    mutants_max: u32,
    command: []const []const u8,
};

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;
    const args_terminated = try init.minimal.args.toSlice(arena);
    const args = try arena.alloc([]const u8, args_terminated.len);
    for (args, args_terminated) |*arg, terminated| arg.* = terminated;
    const options = parseOptions(args[1..]) orelse {
        std.debug.print("usage: mutate [--max N] <file.zig> [-- <test command>...]\n", .{});
        std.process.exit(2);
    };

    const backup_path = try std.fmt.allocPrint(arena, "{s}.mutate-original", .{options.path});
    if (Io.Dir.cwd().access(io, backup_path, .{})) |_| {
        std.debug.print("mutate: {s} exists from an interrupted run. Restore it first.\n", .{
            backup_path,
        });
        std.process.exit(2);
    } else |_| {}

    const limit: Io.Limit = .limited(source_bytes_max);
    const cwd = Io.Dir.cwd();
    const source = try cwd.readFileAllocOptions(io, options.path, arena, limit, .of(u8), 0);
    const mutants = try findMutants(arena, source);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = backup_path, .data = source });
    defer restore(io, options.path, backup_path, source);

    std.debug.print("mutate: baseline run of `{s}`...\n", .{options.command[0]});
    if (!try passes(arena, io, options.command)) {
        std.debug.print("mutate: the tests fail before any change; fix them first.\n", .{});
        return;
    }
    const tried = @min(mutants.len, options.mutants_max);
    var survivors: u32 = 0;
    for (mutants[0..tried], 1..) |mutant, number| {
        const mutated = try std.mem.concat(arena, u8, &.{
            source[0..mutant.start], mutant.replacement, source[mutant.end..],
        });
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = options.path, .data = mutated });
        const killed = !try passes(arena, io, options.command);
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = options.path, .data = source });
        std.debug.print("[{d}/{d}] {s}:{d}: `{s}` -> `{s}`: {s}\n", .{
            number,          tried,              options.path,                         mutant.line,
            mutant.original, mutant.replacement, if (killed) "caught" else "SURVIVED",
        });
        if (!killed) survivors += 1;
    }
    std.debug.print("mutate: {d} of {d} changes caught", .{ tried - survivors, tried });
    if (tried < mutants.len) {
        std.debug.print(" ({d} not tried; raise --max)", .{mutants.len - tried});
    }
    std.debug.print(".\n", .{});
    if (survivors > 0) {
        std.debug.print("mutate: S15 (R5): each SURVIVED line is behavior no test or assertion " ++
            "checks. Add an assertion or a test that fails on it.\n", .{});
    }
}

fn parseOptions(args: []const []const u8) ?Options {
    var options: Options = .{
        .path = "",
        .mutants_max = mutants_max_default,
        .command = &default_command,
    };
    var index: usize = 0;
    for (0..args.len) |_| {
        if (index >= args.len) break;
        const arg = args[index];
        if (std.mem.eql(u8, arg, "--max") and index + 1 < args.len) {
            options.mutants_max = std.fmt.parseInt(u32, args[index + 1], 10) catch return null;
            index += 2;
        } else if (std.mem.eql(u8, arg, "--")) {
            if (index + 1 >= args.len) return null;
            options.command = args[index + 1 ..];
            break;
        } else {
            options.path = arg;
            index += 1;
        }
    }
    if (!std.mem.endsWith(u8, options.path, ".zig")) return null;
    return options;
}

fn passes(arena: std.mem.Allocator, io: Io, command: []const []const u8) !bool {
    assert(command.len > 0);
    const result = try std.process.run(arena, io, .{
        .argv = command,
        .stdout_limit = .limited(output_bytes_max),
        .stderr_limit = .limited(output_bytes_max),
    });
    return result.term.success();
}

fn restore(io: Io, path: []const u8, backup_path: []const u8, source: []const u8) void {
    assert(path.len > 0);
    Io.Dir.cwd().writeFile(io, .{ .sub_path = path, .data = source }) catch |err| {
        std.debug.print("mutate: could not restore {s} ({t}); the original is in {s}\n", .{
            path, err, backup_path,
        });
        return;
    };
    Io.Dir.cwd().deleteFile(io, backup_path) catch |err| {
        std.debug.print("mutate: restored {s}, but could not delete {s} ({t})\n", .{
            path, backup_path, err,
        });
    };
}

/// Every token outside the checks that can be changed into a similar one.
fn findMutants(arena: std.mem.Allocator, source: [:0]const u8) ![]const Mutant {
    const tree = try Ast.parse(arena, source, .{ .mode = .zig, .recover = false });
    if (tree.errors.len > 0) return error.ParseFailed;
    const tests = try checkRanges(arena, &tree);

    var mutants: std.ArrayList(Mutant) = .empty;
    var line: u32 = 1;
    var line_counted_to: u32 = 0;
    for (0..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        if (inRanges(tests, token)) continue;
        const replacement = mutation(&tree, token) orelse continue;
        const start = tree.tokenStart(token);
        line += @intCast(std.mem.countScalar(u8, source[line_counted_to..start], '\n'));
        line_counted_to = start;
        const original = tree.tokenSlice(token);
        try mutants.append(arena, .{
            .line = line,
            .start = start,
            .end = @intCast(start + original.len),
            .original = original,
            .replacement = replacement,
        });
    }
    return mutants.items;
}

/// Token ranges of tests, `test*` helpers, `comptime` blocks and `assert(...)` arguments.
fn checkRanges(arena: std.mem.Allocator, tree: *const Ast) ![]const [2]Ast.TokenIndex {
    var ranges: std.ArrayList([2]Ast.TokenIndex) = .empty;
    for (0..tree.nodes.len) |index| {
        const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
        const skip = switch (tree.nodeTag(node)) {
            .test_decl, .@"comptime" => true,
            .fn_decl => isTestHelper(tree, node),
            else => false,
        };
        if (skip) try ranges.append(arena, .{ tree.firstToken(node), tree.lastToken(node) });
    }
    for (0..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        const is_assert = tree.tokenTag(token) == .identifier and
            std.mem.eql(u8, tree.tokenSlice(token), "assert") and
            token + 1 < tree.tokens.len and tree.tokenTag(token + 1) == .l_paren;
        if (!is_assert) continue;
        try ranges.append(arena, .{ token, closingParen(tree, token + 1) });
    }
    return ranges.items;
}

fn isTestHelper(tree: *const Ast, node: Ast.Node.Index) bool {
    assert(tree.nodeTag(node) == .fn_decl);
    var buffer: [1]Ast.Node.Index = undefined;
    const proto = tree.fullFnProto(&buffer, tree.nodeData(node).node_and_node[0]).?;
    const name_token = proto.name_token orelse return false;
    return std.mem.startsWith(u8, tree.tokenSlice(name_token), "test");
}

fn closingParen(tree: *const Ast, open: Ast.TokenIndex) Ast.TokenIndex {
    assert(tree.tokenTag(open) == .l_paren);
    var depth: u32 = 0;
    for (open..tree.tokens.len) |index| {
        switch (tree.tokenTag(@intCast(index))) {
            .l_paren => depth += 1,
            .r_paren => {
                depth -= 1;
                if (depth == 0) return @intCast(index);
            },
            else => {},
        }
    }
    return @intCast(tree.tokens.len - 1);
}

fn inRanges(ranges: []const [2]Ast.TokenIndex, token: Ast.TokenIndex) bool {
    for (ranges) |range| {
        if (range[0] <= token and token <= range[1]) return true;
    }
    return false;
}

/// The replacement text for a token, or null when it has no useful mutation.
fn mutation(tree: *const Ast, token: Ast.TokenIndex) ?[]const u8 {
    assert(token < tree.tokens.len);
    return switch (tree.tokenTag(token)) {
        .angle_bracket_left => "<=",
        .angle_bracket_left_equal => "<",
        .angle_bracket_right => ">=",
        .angle_bracket_right_equal => ">",
        .equal_equal => "!=",
        .bang_equal => "==",
        .keyword_and => "or",
        .keyword_or => "and",
        .plus => if (isBinary(tree, token)) "-" else null,
        .minus => if (isBinary(tree, token)) "+" else null,
        .number_literal => {
            const text = tree.tokenSlice(token);
            if (std.mem.eql(u8, text, "0")) return "1";
            if (std.mem.eql(u8, text, "1")) return "0";
            return null;
        },
        else => null,
    };
}

/// True when the operator has an operand on its left, so it isn't a unary minus.
fn isBinary(tree: *const Ast, token: Ast.TokenIndex) bool {
    if (token == 0) return false;
    return switch (tree.tokenTag(token - 1)) {
        .identifier, .number_literal, .r_paren, .r_bracket, .r_brace => true,
        else => false,
    };
}

test "mutants skip checks and unary minus" {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const source =
        \\fn f(a: i32, b: i32) bool {
        \\    return a < b and -a == 0;
        \\}
        \\fn g(a: i32) void { assert(a > 0); }
        \\fn testHelper(a: i32) bool { return a == 1; }
        \\comptime { assert(1 < 2); }
        \\test { try expect(1 < 2); }
    ;
    const mutants = try findMutants(arena_state.allocator(), source);
    const expected = [_][]const u8{ "<=", "or", "!=", "1" };
    try std.testing.expectEqual(expected.len, mutants.len);
    for (mutants, expected) |mutant, replacement| {
        try std.testing.expectEqualStrings(replacement, mutant.replacement);
        try std.testing.expectEqual(@as(u32, 2), mutant.line);
    }
}
