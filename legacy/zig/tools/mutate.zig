//! Mutation testing: are the tests and assertions checking anything? Makes one small change
//! at a time to a source file (flips `<` to `<=`, `and` to `or`, `+` to `-`, `0` to `1`), runs
//! the tests, and reports each change they don't notice as S15. A surviving mutant marks code
//! whose behavior no test or assertion pins down.
//!
//! Usage: `zig build mutate -- [--max N] <file.zig> [-- <test command>...]`. The default test
//! command is `zig build unit`. Tests, `test*` helpers, fuzz harnesses, `test*`/`Test*`
//! declarations, `comptime` blocks and `assert(...)` conditions aren't mutated: they are the
//! checks, not the behavior checked.
//!
//! Every mutant runs in a copy of the project under `.zig-cache/mutate/`, so the working tree
//! is never changed, and files a mutant writes land in the copy. A mutant that doesn't compile
//! is reported as such and left out of the score: it says nothing about the tests. A mutant
//! whose tests run past `command_timeout_seconds` counts as caught (it changed behavior).
//!
//! The last line of output is machine-readable, for `tools/check.zig`:
//! `mutate: result caught=<n> survived=<n> no_compile=<n> untried=<n>`.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: a small driver around `zig build`; the tests below pin mutant selection.
//! S13 exception: a command-line tool; it reports on stderr.

const std = @import("std");
const Ast = std.zig.Ast;
const Io = std.Io;
const assert = std.debug.assert;

const source_bytes_max = 16 * 1024 * 1024;
const output_bytes_max = 64 * 1024 * 1024;
const mutants_max_default = 100;
const default_command = [_][]const u8{ "zig", "build", "unit" };
/// A test run slower than this is taken to be an infinite loop the mutant caused.
const command_timeout_seconds = 600;
/// Where each run's copy of the project goes, numbered so concurrent runs don't collide.
const work_root = ".zig-cache/mutate";
const work_directories_max = 1000;
const files_max = 100_000;
const directories_skipped = [_][]const u8{ ".zig-cache", "zig-out", "zig-pkg", ".git" };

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

const Outcome = enum {
    passed,
    failed,
    no_compile,
    timed_out,

    fn label(outcome: Outcome) []const u8 {
        return switch (outcome) {
            .passed => "SURVIVED",
            .failed => "caught",
            .no_compile => "did not compile",
            .timed_out => "caught (timed out)",
        };
    }
};

const Tally = struct {
    caught: u32 = 0,
    survived: u32 = 0,
    no_compile: u32 = 0,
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

    const limit: Io.Limit = .limited(source_bytes_max);
    const cwd = Io.Dir.cwd();
    const source = try cwd.readFileAllocOptions(io, options.path, arena, limit, .of(u8), 0);
    const mutants = try findMutants(arena, source);
    const work = try createWorkCopy(arena, io);
    defer cwd.deleteTree(io, work) catch |err| {
        std.debug.print("mutate: could not delete the copy at {s} ({t})\n", .{ work, err });
    };
    std.debug.print("mutate: testing in a copy at {s}; the working tree is never changed.\n", .{
        work,
    });
    const copy_path = try std.fs.path.join(arena, &.{ work, options.path });

    const baseline = try runTests(arena, io, options.command, work);
    if (baseline != .passed) {
        std.debug.print("mutate: the tests fail before any change ({s}); fix them first.\n", .{
            baseline.label(),
        });
        std.process.exit(1);
    }
    const tried = @min(mutants.len, options.mutants_max);
    var tally: Tally = .{};
    for (mutants[0..tried], 1..) |mutant, number| {
        const outcome = try runMutant(arena, io, .{
            .source = source,
            .copy_path = copy_path,
            .mutant = mutant,
            .command = options.command,
            .work = work,
        });
        std.debug.print("[{d}/{d}] {s}:{d}: `{s}` -> `{s}`: {s}\n", .{
            number,          tried,              options.path,    mutant.line,
            mutant.original, mutant.replacement, outcome.label(),
        });
        switch (outcome) {
            .passed => tally.survived += 1,
            .failed, .timed_out => tally.caught += 1,
            .no_compile => tally.no_compile += 1,
        }
    }
    reportTally(tally, @intCast(mutants.len - tried));
}

fn reportTally(tally: Tally, untried: u32) void {
    const compiled = tally.caught + tally.survived;
    std.debug.print("mutate: {d} of {d} changes that compile were caught", .{
        tally.caught, compiled,
    });
    if (tally.no_compile > 0) {
        std.debug.print("; {d} did not compile and don't count", .{tally.no_compile});
    }
    if (untried > 0) std.debug.print("; {d} not tried (raise --max)", .{untried});
    std.debug.print(".\n", .{});
    if (tally.survived > 0) {
        std.debug.print("mutate: S15 (R5): each SURVIVED line is behavior no test or assertion " ++
            "checks. Add an assertion or a test that fails on it.\n", .{});
    }
    std.debug.print("mutate: result caught={d} survived={d} no_compile={d} untried={d}\n", .{
        tally.caught, tally.survived, tally.no_compile, untried,
    });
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
    if (std.fs.path.isAbsolute(options.path)) return null; // It must name a file in the copy.
    return options;
}

const MutantRun = struct {
    source: []const u8,
    copy_path: []const u8,
    mutant: Mutant,
    command: []const []const u8,
    work: []const u8,
};

/// Writes one mutant into the copy, runs the tests there, and puts the original back.
fn runMutant(arena: std.mem.Allocator, io: Io, run: MutantRun) !Outcome {
    assert(run.mutant.start < run.mutant.end);
    assert(run.mutant.end <= run.source.len);
    const mutated = try std.mem.concat(arena, u8, &.{
        run.source[0..run.mutant.start], run.mutant.replacement, run.source[run.mutant.end..],
    });
    const cwd = Io.Dir.cwd();
    try cwd.writeFile(io, .{ .sub_path = run.copy_path, .data = mutated });
    const outcome = try runTests(arena, io, run.command, run.work);
    try cwd.writeFile(io, .{ .sub_path = run.copy_path, .data = run.source });
    return outcome;
}

fn runTests(
    arena: std.mem.Allocator,
    io: Io,
    command: []const []const u8,
    work: []const u8,
) !Outcome {
    assert(command.len > 0);
    assert(work.len > 0);
    const timeout: Io.Timeout = .{ .duration = .{
        .raw = .fromSeconds(command_timeout_seconds),
        .clock = .awake,
    } };
    const result = std.process.run(arena, io, .{
        .argv = command,
        .cwd = .{ .path = work },
        .stdout_limit = .limited(output_bytes_max),
        .stderr_limit = .limited(output_bytes_max),
        .timeout = timeout,
    }) catch |err| switch (err) {
        error.Timeout => return .timed_out,
        else => |other| return other,
    };
    if (result.term.success()) return .passed;
    if (isCompileError(result.stderr)) return .no_compile;
    return .failed;
}

/// True when the output has a compiler diagnostic, `<file>.zig:<line>:<column>: error:`. Test
/// failures and panics print `error: '<test>' failed` and stack traces, never this form.
fn isCompileError(output: []const u8) bool {
    var lines = std.mem.splitScalar(u8, output, '\n');
    for (0..output.len + 2) |_| {
        const line = lines.next() orelse return false;
        const marker = std.mem.find(u8, line, ": error:") orelse continue;
        const location = line[0..marker];
        const zig = std.mem.findLast(u8, location, ".zig:") orelse continue;
        var fields = std.mem.splitScalar(u8, location[zig + ".zig:".len ..], ':');
        const line_number = fields.next() orelse continue;
        const column = fields.next() orelse continue;
        if (fields.next() != null) continue;
        if (isNumber(line_number) and isNumber(column)) return true;
    } else unreachable;
}

fn isNumber(text: []const u8) bool {
    if (text.len == 0) return false;
    for (text) |character| {
        if (!std.ascii.isDigit(character)) return false;
    }
    return true;
}

/// Copies the project, minus build outputs and `.git`, to a new numbered directory under
/// `work_root`, and returns its path relative to the project root.
fn createWorkCopy(arena: std.mem.Allocator, io: Io) ![]const u8 {
    const cwd = Io.Dir.cwd();
    try cwd.createDirPath(io, work_root);
    const work = for (0..work_directories_max) |number| {
        const path = try std.fmt.allocPrint(arena, "{s}/{d}", .{ work_root, number });
        cwd.createDir(io, path, .default_dir) catch |err| switch (err) {
            error.PathAlreadyExists => continue,
            else => |other| return other,
        };
        break path;
    } else return error.TooManyWorkDirectories;

    var target = try cwd.openDir(io, work, .{});
    defer target.close(io);
    var source = try cwd.openDir(io, ".", .{ .iterate = true });
    defer source.close(io);
    var walker = try source.walkSelectively(arena);
    defer walker.deinit();
    for (0..files_max) |_| {
        const entry = try walker.next(io) orelse break;
        switch (entry.kind) {
            .directory => if (!isSkippedDirectory(entry.basename)) try walker.enter(io, entry),
            .file => try source.copyFile(entry.path, target, entry.path, io, .{
                .make_path = true,
            }),
            else => {}, // Links and devices: a project's sources are plain files.
        }
    } else return error.TooManyFiles;
    return work;
}

fn isSkippedDirectory(name: []const u8) bool {
    for (directories_skipped) |skipped| {
        if (std.mem.eql(u8, name, skipped)) return true;
    }
    return false;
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

/// Token ranges of the checks: tests, `test*` helpers, fuzz harnesses, declarations named
/// `test*` or `Test*` (fixtures and test-only structs), `comptime` blocks and `assert(...)`.
fn checkRanges(arena: std.mem.Allocator, tree: *const Ast) ![]const [2]Ast.TokenIndex {
    var ranges: std.ArrayList([2]Ast.TokenIndex) = .empty;
    const harnesses = try fuzzHarnesses(arena, tree);
    for (0..tree.nodes.len) |index| {
        const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
        const skip = switch (tree.nodeTag(node)) {
            .test_decl, .@"comptime" => true,
            .fn_decl => isTestHelper(tree, node, harnesses),
            .simple_var_decl, .local_var_decl, .global_var_decl, .aligned_var_decl => isTestName(
                tree.tokenSlice(tree.fullVarDecl(node).?.ast.mut_token + 1),
            ),
            else => false,
        };
        if (skip) try ranges.append(arena, .{ tree.firstToken(node), tree.lastToken(node) });
    }
    for (0..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        if (!isCall(tree, token, "assert")) continue;
        try ranges.append(arena, .{ token, closingParen(tree, token + 1) });
    }
    return ranges.items;
}

fn isCall(tree: *const Ast, token: Ast.TokenIndex, name: []const u8) bool {
    return tree.tokenTag(token) == .identifier and
        std.mem.eql(u8, tree.tokenSlice(token), name) and
        token + 1 < tree.tokens.len and tree.tokenTag(token + 1) == .l_paren;
}

fn isTestName(name: []const u8) bool {
    return std.mem.startsWith(u8, name, "test") or std.mem.startsWith(u8, name, "Test");
}

/// Names of the functions passed to `fuzz(context, harness, options)`: the last identifier of
/// the second argument.
fn fuzzHarnesses(arena: std.mem.Allocator, tree: *const Ast) ![]const []const u8 {
    var names: std.ArrayList([]const u8) = .empty;
    for (0..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        if (!isCall(tree, token, "fuzz")) continue;
        var depth: u32 = 0;
        var argument: u32 = 0;
        var last_identifier: ?[]const u8 = null;
        for (token + 1..tree.tokens.len) |inner| {
            const tag = tree.tokenTag(@intCast(inner));
            switch (tag) {
                .l_paren, .l_brace, .l_bracket => depth += 1,
                .r_paren, .r_brace, .r_bracket => {
                    depth -= 1;
                    if (depth == 0) break;
                },
                .comma => if (depth == 1) {
                    argument += 1;
                    if (argument == 2) break;
                },
                .identifier => if (argument == 1) {
                    last_identifier = tree.tokenSlice(@intCast(inner));
                },
                else => {},
            }
        }
        if (last_identifier) |name| try names.append(arena, name);
    }
    return names.items;
}

fn isTestHelper(tree: *const Ast, node: Ast.Node.Index, harnesses: []const []const u8) bool {
    assert(tree.nodeTag(node) == .fn_decl);
    var buffer: [1]Ast.Node.Index = undefined;
    const proto = tree.fullFnProto(&buffer, tree.nodeData(node).node_and_node[0]).?;
    const name_token = proto.name_token orelse return false;
    const name = tree.tokenSlice(name_token);
    if (std.mem.startsWith(u8, name, "test")) return true;
    for (harnesses) |harness| {
        if (std.mem.eql(u8, name, harness)) return true;
    }
    return false;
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
        \\fn harness(_: void, smith: *Smith) !void { if (smith.n < 1) return; }
        \\const test_limit = 1 + 1;
        \\const TestContext = struct { fn path(c: C) bool { return c.n == 0; } };
        \\comptime { assert(1 < 2); }
        \\test { try expect(1 < 2); try std.testing.fuzz({}, harness, .{}); }
    ;
    const mutants = try findMutants(arena_state.allocator(), source);
    const expected = [_][]const u8{ "<=", "or", "!=", "1" };
    try std.testing.expectEqual(expected.len, mutants.len);
    for (mutants, expected) |mutant, replacement| {
        try std.testing.expectEqualStrings(replacement, mutant.replacement);
        try std.testing.expectEqual(@as(u32, 2), mutant.line);
    }
}

test "compile errors are told apart from test failures" {
    try std.testing.expect(isCompileError("src/a.zig:12:5: error: expected type 'u32'\n"));
    try std.testing.expect(isCompileError("x\n/p/src/main.zig:3:20: error: unused local\n"));
    try std.testing.expect(!isCompileError("error: 'a.test.t' failed: TestExpectedEqual\n"));
    try std.testing.expect(!isCompileError("/p/src/a.zig:12:5: 0x1000 in f (test)\n"));
    try std.testing.expect(!isCompileError(""));
}
