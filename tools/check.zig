//! Everything to run before calling work done, and a record that it ran. `zig build check`:
//!
//!   1. `zig build test`: the tests in Debug and ReleaseSafe, fmt, tidy and callgraph.
//!   2. `zig build tidy -- --changed=<base>`: every rule on every line changed since `base`.
//!   3. `zig build mutate` on every `src/` file changed since `base`, with no cap.
//!   4. `zig build unit --fuzz=<runs>` when any `src/` file has a fuzz test.
//!
//! It writes `report_path`: the commit, a fingerprint of the working tree, the result of each
//! step, each file's mutation score and every surviving mutant. `base` is the commit of the
//! last passing report, else the repository's first commit, so each run covers what changed
//! since the last one that passed. `--base=<ref>` overrides it.
//!
//! `check --stop` is the Claude Code Stop hook. When code under `src/` changed since the last
//! passing report, it blocks the agent from stopping, once, and tells it to run the check.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: a driver around git and `zig build`; the tests below pin its parsing.
//! S13 exception: a command-line tool; it reports on stderr.

const std = @import("std");
const Io = std.Io;
const assert = std.debug.assert;

const report_path = "zig-out/check-report.txt";
const fuzz_runs_default = 100_000;
const output_bytes_max = 256 * 1024 * 1024;
const files_max = 100_000;
const hook_input_bytes_max = 4 * 1024 * 1024;
/// Enough mutants for any source file: `check` never caps mutation testing.
const mutants_max = 1_000_000;
/// Git's hash for a tree with no files: the base before the first commit.
const empty_tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// What the fingerprint covers: the code, and the build that checks it.
const fingerprint_paths = [_][]const u8{ "src", "tools", "build.zig", "build.zig.zon" };

const Options = struct {
    stop: bool = false,
    base: ?[]const u8 = null,
    fuzz_runs: u32 = fuzz_runs_default,
};

/// What a report says, as far as the Stop hook and the next check need it.
const Report = struct {
    commit: []const u8,
    fingerprint: []const u8,
    passed: bool,
};

const MutateResult = struct {
    path: []const u8,
    ran: bool,
    caught: u32 = 0,
    survived: u32 = 0,
    no_compile: u32 = 0,
    survivors: []const []const u8 = &.{},
};

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const args = try init.minimal.args.toSlice(arena);
    const options = parseOptions(args[1..]) orelse {
        const usage = "usage: check [--base=<ref>] [--fuzz-runs=<n>]\n       check --stop\n";
        std.debug.print(usage, .{});
        std.process.exit(2);
    };
    if (options.stop) return runStopHook(arena, init.io);
    const passed = try runCheck(arena, init.io, options);
    if (!passed) std.process.exit(1);
}

fn parseOptions(args: []const [:0]const u8) ?Options {
    var options: Options = .{};
    for (args) |arg| {
        if (std.mem.eql(u8, arg, "--stop")) {
            options.stop = true;
        } else if (std.mem.startsWith(u8, arg, "--base=")) {
            options.base = arg["--base=".len..];
        } else if (std.mem.startsWith(u8, arg, "--fuzz-runs=")) {
            const text = arg["--fuzz-runs=".len..];
            options.fuzz_runs = std.fmt.parseInt(u32, text, 10) catch return null;
        } else {
            return null;
        }
    }
    return options;
}

/// Runs every step, writes the report, and returns whether everything passed.
fn runCheck(arena: std.mem.Allocator, io: Io, options: Options) !bool {
    if (try gitTry(arena, io, &.{ "rev-parse", "--is-inside-work-tree" }) == null) {
        std.debug.print("check: needs a git repository, to know what changed\n", .{});
        return false;
    }
    const base = options.base orelse try defaultBase(arena, io);
    std.debug.print("check: covering changes since {s}\n", .{base});
    var report: Io.Writer.Allocating = .init(arena);
    const writer = &report.writer;

    const tested = try step(io, writer, "test", &.{ "zig", "build", "test" });
    const changed_argument = try std.fmt.allocPrint(arena, "--changed={s}", .{base});
    const tidy_argv = [_][]const u8{ "zig", "build", "tidy", "--", changed_argument };
    const tidied = try step(io, writer, "tidy-changed", &tidy_argv);
    const mutated = try mutateChanged(arena, io, writer, base);
    const fuzzed = try fuzz(arena, io, writer, options.fuzz_runs);

    const passed = tested and tidied and mutated and fuzzed;
    try writeReport(arena, io, .{
        .commit = try headCommit(arena, io) orelse "none",
        .fingerprint = try fingerprint(arena, io),
        .passed = passed,
    }, base, report.written());
    std.debug.print("check: {s}; report in {s}\n", .{
        if (passed) "passed" else "FAILED", report_path,
    });
    return passed;
}

/// The commit of the last passing report, else the first commit, else the empty tree.
fn defaultBase(arena: std.mem.Allocator, io: Io) ![]const u8 {
    if (try readReport(arena, io)) |report| {
        const commit = try std.fmt.allocPrint(arena, "{s}^{{commit}}", .{report.commit});
        const exists = try gitTry(arena, io, &.{ "cat-file", "-e", commit }) != null;
        if (report.passed and exists) return report.commit;
    }
    const roots = try gitTry(arena, io, &.{ "rev-list", "--max-parents=0", "HEAD" }) orelse
        return empty_tree;
    var lines = std.mem.tokenizeScalar(u8, roots, '\n');
    return lines.next() orelse empty_tree;
}

/// Runs a command with its output shown, and records `<name>: pass` or `<name>: FAIL`.
fn step(
    io: Io,
    writer: *Io.Writer,
    name: []const u8,
    argv: []const []const u8,
) !bool {
    assert(argv.len > 0);
    std.debug.print("check: {s}\n", .{name});
    var child = try std.process.spawn(io, .{ .argv = argv });
    const term = try child.wait(io);
    const passed = term.success();
    try writer.print("{s}: {s}\n", .{ name, if (passed) "pass" else "FAIL" });
    return passed;
}

/// Mutation-tests every `src/` file changed since `base`. Survivors don't fail the check:
/// some are equivalent mutants. They go in the report, for the summary to account for.
fn mutateChanged(arena: std.mem.Allocator, io: Io, writer: *Io.Writer, base: []const u8) !bool {
    const files = try changedSources(arena, io, base);
    if (files.len == 0) try writer.writeAll("mutate: no changed source files\n");
    var all_ran = true;
    for (files) |path| {
        std.debug.print("check: mutate {s} (about 2 seconds per change, or more)\n", .{path});
        const max_argument = try std.fmt.allocPrint(arena, "{d}", .{mutants_max});
        const result = try std.process.run(arena, io, .{
            .argv = &.{ "zig", "build", "mutate", "--", "--max", max_argument, path },
            .stdout_limit = .limited(output_bytes_max),
            .stderr_limit = .limited(output_bytes_max),
        });
        const parsed = try parseMutate(arena, path, result.stderr);
        if (!parsed.ran or !result.term.success()) {
            all_ran = false;
            std.debug.print("{s}", .{result.stderr});
        }
        try writeMutateResult(writer, parsed);
        std.debug.print("check: {s}: {d} caught, {d} survived, {d} did not compile\n", .{
            path, parsed.caught, parsed.survived, parsed.no_compile,
        });
    }
    return all_ran;
}

fn writeMutateResult(writer: *Io.Writer, result: MutateResult) !void {
    if (!result.ran) return writer.print("mutate {s}: FAIL (did not run)\n", .{result.path});
    const compiled = result.caught + result.survived;
    try writer.print("mutate {s}: {d} of {d} caught; {d} did not compile\n", .{
        result.path, result.caught, compiled, result.no_compile,
    });
    for (result.survivors) |line| try writer.print("  {s}\n", .{line});
}

/// Reads mutate's output: its `SURVIVED` lines and its final `mutate: result ...` line.
fn parseMutate(arena: std.mem.Allocator, path: []const u8, output: []const u8) !MutateResult {
    assert(path.len > 0);
    var result: MutateResult = .{ .path = path, .ran = false };
    var survivors: std.ArrayList([]const u8) = .empty;
    var lines = std.mem.splitScalar(u8, output, '\n');
    for (0..output.len + 2) |_| {
        const line = lines.next() orelse break;
        if (std.mem.endsWith(u8, line, ": SURVIVED")) try survivors.append(arena, line);
        const prefix = "mutate: result ";
        if (!std.mem.startsWith(u8, line, prefix)) continue;
        result.ran = true;
        var fields = std.mem.tokenizeScalar(u8, line[prefix.len..], ' ');
        for (0..line.len) |_| {
            const field = fields.next() orelse break;
            const equals = std.mem.findScalar(u8, field, '=') orelse continue;
            const value = std.fmt.parseInt(u32, field[equals + 1 ..], 10) catch continue;
            const key = field[0..equals];
            if (std.mem.eql(u8, key, "caught")) result.caught = value;
            if (std.mem.eql(u8, key, "survived")) result.survived = value;
            if (std.mem.eql(u8, key, "no_compile")) result.no_compile = value;
        }
    } else unreachable;
    result.survivors = survivors.items;
    return result;
}

/// The `.zig` files under `src/` that differ from `base`, or are new and untracked.
fn changedSources(arena: std.mem.Allocator, io: Io, base: []const u8) ![]const []const u8 {
    const diff_arguments = [_][]const u8{ "diff", "--name-only", "--relative", base, "--", "src" };
    const diff = try gitTry(arena, io, &diff_arguments) orelse "";
    const untracked = try gitTry(arena, io, &.{
        "ls-files", "--others", "--exclude-standard", "--", "src",
    }) orelse "";
    var paths: std.ArrayList([]const u8) = .empty;
    for ([_][]const u8{ diff, untracked }) |listing| {
        var lines = std.mem.tokenizeScalar(u8, listing, '\n');
        for (0..listing.len + 1) |_| {
            const path = lines.next() orelse break;
            if (!std.mem.endsWith(u8, path, ".zig")) continue;
            Io.Dir.cwd().access(io, path, .{}) catch continue; // Deleted since `base`.
            try paths.append(arena, path);
        } else unreachable;
    }
    return paths.items;
}

/// Runs the fuzz tests when there are any, and records the outcome.
fn fuzz(arena: std.mem.Allocator, io: Io, writer: *Io.Writer, runs: u32) !bool {
    assert(runs > 0);
    if (!try hasFuzzTests(arena, io)) {
        try writer.writeAll("fuzz: none (no fuzz tests under src/)\n");
        return true;
    }
    const runs_argument = try std.fmt.allocPrint(arena, "--fuzz={d}", .{runs});
    const name = try std.fmt.allocPrint(arena, "fuzz {d} runs", .{runs});
    return step(io, writer, name, &.{ "zig", "build", "unit", runs_argument });
}

fn hasFuzzTests(arena: std.mem.Allocator, io: Io) !bool {
    var dir = Io.Dir.cwd().openDir(io, "src", .{ .iterate = true }) catch return false;
    defer dir.close(io);
    var walker = try dir.walk(arena);
    defer walker.deinit();
    for (0..files_max) |_| {
        const entry = try walker.next(io) orelse return false;
        if (entry.kind != .file or !std.mem.endsWith(u8, entry.basename, ".zig")) continue;
        const limit: Io.Limit = .limited(output_bytes_max);
        const source = try dir.readFileAlloc(io, entry.path, arena, limit);
        if (std.mem.find(u8, source, "testing.fuzz(") != null) return true;
    } else return error.TooManyFiles;
}

fn writeReport(
    arena: std.mem.Allocator,
    io: Io,
    report: Report,
    base: []const u8,
    steps: []const u8,
) !void {
    assert(report.commit.len > 0);
    const text = try std.fmt.allocPrint(arena,
        \\# zig build check: what ran, and what it found. Regenerate with `zig build check`.
        \\commit: {s}
        \\fingerprint: {s}
        \\base: {s}
        \\result: {s}
        \\{s}
    , .{ report.commit, report.fingerprint, base, if (report.passed) "pass" else "fail", steps });
    const cwd = Io.Dir.cwd();
    try cwd.createDirPath(io, std.fs.path.dirname(report_path).?);
    try cwd.writeFile(io, .{ .sub_path = report_path, .data = text });
}

fn readReport(arena: std.mem.Allocator, io: Io) !?Report {
    const limit: Io.Limit = .limited(output_bytes_max);
    const text = Io.Dir.cwd().readFileAlloc(io, report_path, arena, limit) catch |err| {
        switch (err) {
            error.FileNotFound => return null,
            else => |other| return other,
        }
    };
    return parseReport(text);
}

fn parseReport(text: []const u8) ?Report {
    var commit: ?[]const u8 = null;
    var print: ?[]const u8 = null;
    var passed = false;
    var lines = std.mem.splitScalar(u8, text, '\n');
    for (0..text.len + 2) |_| {
        const line = lines.next() orelse break;
        if (std.mem.startsWith(u8, line, "commit: ")) commit = line["commit: ".len..];
        if (std.mem.startsWith(u8, line, "fingerprint: ")) print = line["fingerprint: ".len..];
        if (std.mem.eql(u8, line, "result: pass")) passed = true;
    } else unreachable;
    return .{
        .commit = commit orelse return null,
        .fingerprint = print orelse return null,
        .passed = passed,
    };
}

/// A hash of the commit, the diff from it, and every untracked file under `fingerprint_paths`:
/// equal fingerprints mean the code is exactly what was checked.
fn fingerprint(arena: std.mem.Allocator, io: Io) ![]const u8 {
    var hasher: std.crypto.hash.sha2.Sha256 = .init(.{});
    const head = try headCommit(arena, io);
    hasher.update(head orelse "none");
    if (head != null) {
        const diff_arguments = [_][]const u8{
            "diff", "HEAD", "--binary", "--no-color", "--no-ext-diff", "--",
        };
        const argv = try std.mem.concat(arena, []const u8, &.{
            &diff_arguments, &fingerprint_paths,
        });
        hasher.update(try gitTry(arena, io, argv) orelse "");
    }
    const untracked_arguments = [_][]const u8{ "ls-files", "--others", "--exclude-standard", "--" };
    const argv = try std.mem.concat(arena, []const u8, &.{
        &untracked_arguments, &fingerprint_paths,
    });
    const untracked = try gitTry(arena, io, argv) orelse "";
    var lines = std.mem.tokenizeScalar(u8, untracked, '\n');
    for (0..untracked.len + 1) |_| {
        const path = lines.next() orelse break;
        const limit: Io.Limit = .limited(output_bytes_max);
        const contents = Io.Dir.cwd().readFileAlloc(io, path, arena, limit) catch continue;
        hasher.update(path);
        hasher.update(contents);
    } else unreachable;
    const digest = hasher.finalResult();
    return arena.dupe(u8, &std.fmt.bytesToHex(digest, .lower));
}

fn headCommit(arena: std.mem.Allocator, io: Io) !?[]const u8 {
    const arguments = [_][]const u8{ "rev-parse", "--verify", "--quiet", "HEAD^{commit}" };
    const output = try gitTry(arena, io, &arguments) orelse return null;
    return std.mem.trim(u8, output, " \n");
}

/// Runs git, and returns its standard output, or null when it fails.
fn gitTry(arena: std.mem.Allocator, io: Io, arguments: []const []const u8) !?[]const u8 {
    assert(arguments.len > 0);
    const argv = try std.mem.concat(arena, []const u8, &.{ &.{"git"}, arguments });
    const result = std.process.run(arena, io, .{
        .argv = argv,
        .stdout_limit = .limited(output_bytes_max),
        .stderr_limit = .limited(output_bytes_max),
    }) catch |err| switch (err) {
        error.FileNotFound => return null, // No git on this machine.
        else => |other| return other,
    };
    if (!result.term.success()) return null;
    return result.stdout;
}

/// Claude Code Stop hook. When code under `src/` changed since the last passing check, it
/// blocks the stop once, telling the agent to run `zig build check`. A second stop in a row
/// (`stop_hook_active`) is let through, so an agent that must ask the user something can.
fn runStopHook(arena: std.mem.Allocator, io: Io) !void {
    var input_buffer: [4096]u8 = undefined;
    var stdin = Io.File.stdin().readerStreaming(io, &input_buffer);
    const input = try stdin.interface.allocRemaining(arena, .limited(hook_input_bytes_max));
    const HookInput = struct { stop_hook_active: bool = false };
    const parsed = std.json.parseFromSliceLeaky(HookInput, arena, input, .{
        .ignore_unknown_fields = true,
    }) catch HookInput{};
    if (parsed.stop_hook_active) return;
    if (try gitTry(arena, io, &.{ "rev-parse", "--is-inside-work-tree" }) == null) return;

    const report = try readReport(arena, io);
    if (report) |found| {
        if (found.passed and std.mem.eql(u8, found.fingerprint, try fingerprint(arena, io))) return;
    }
    const since = if (report) |found| found.commit else try defaultBase(arena, io);
    const changed = try changedSources(arena, io, since);
    const failed = if (report) |found| !found.passed else false;
    if (changed.len == 0 and !failed) return;

    const reason = try stopReason(arena, changed, failed);
    const output = .{ .decision = "block", .reason = reason };
    var stdout_buffer: [4096]u8 = undefined;
    var stdout = Io.File.stdout().writerStreaming(io, &stdout_buffer);
    try stdout.interface.writeAll(try std.json.Stringify.valueAlloc(arena, output, .{}));
    try stdout.interface.flush();
}

fn stopReason(arena: std.mem.Allocator, changed: []const []const u8, failed: bool) ![]const u8 {
    var text: Io.Writer.Allocating = .init(arena);
    const writer = &text.writer;
    if (failed) {
        try writer.writeAll("The last `zig build check` failed (see " ++ report_path ++ "). ");
    } else {
        try writer.writeAll("Source changed since the last passing `zig build check`:");
        for (changed) |path| try writer.print(" {s}", .{path});
        try writer.writeAll(". ");
    }
    try writer.writeAll("Before you call the work done, run `zig build check` (it mutation-" ++
        "tests every changed file, so it takes a while), deal with what it reports, and quote " ++
        report_path ++ " in your summary. If you are stopping to ask the user something " ++
        "instead, say so and stop again.");
    return text.written();
}

test "reports round-trip through their text form" {
    const text =
        \\# comment
        \\commit: abc123
        \\fingerprint: f00d
        \\base: 0000
        \\result: pass
        \\test: pass
    ;
    const report = parseReport(text).?;
    try std.testing.expectEqualStrings("abc123", report.commit);
    try std.testing.expectEqualStrings("f00d", report.fingerprint);
    try std.testing.expect(report.passed);
    try std.testing.expect(parseReport("result: pass\n") == null);
    try std.testing.expect(!parseReport("commit: a\nfingerprint: b\nresult: fail\n").?.passed);
}

test "mutate output gives the counts and every survivor" {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const output =
        \\mutate: testing in a copy at .zig-cache/mutate/0; the working tree is never changed.
        \\[1/3] src/a.zig:4: `<` -> `<=`: caught
        \\[2/3] src/a.zig:9: `0` -> `1`: SURVIVED
        \\[3/3] src/a.zig:12: `+` -> `-`: did not compile
        \\mutate: result caught=1 survived=1 no_compile=1 untried=0
    ;
    const result = try parseMutate(arena_state.allocator(), "src/a.zig", output);
    try std.testing.expect(result.ran);
    try std.testing.expectEqual(@as(u32, 1), result.caught);
    try std.testing.expectEqual(@as(u32, 1), result.survived);
    try std.testing.expectEqual(@as(u32, 1), result.no_compile);
    try std.testing.expectEqual(@as(usize, 1), result.survivors.len);
    const failed = try parseMutate(arena_state.allocator(), "src/a.zig", "error: no such file\n");
    try std.testing.expect(!failed.ran);
}

test "options" {
    try std.testing.expect(parseOptions(&.{"--stop"}).?.stop);
    try std.testing.expectEqualStrings("HEAD~3", parseOptions(&.{"--base=HEAD~3"}).?.base.?);
    try std.testing.expectEqual(@as(u32, 5), parseOptions(&.{"--fuzz-runs=5"}).?.fuzz_runs);
    try std.testing.expect(parseOptions(&.{"--nope"}) == null);
}
