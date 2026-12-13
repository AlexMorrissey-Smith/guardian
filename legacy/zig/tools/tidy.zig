//! Lints Zig source against AGENTS.md. Hard rules (R1, R2, ...) fail the build. Suggestions
//! (S1, S2, ...) are advice: near-misses and patterns that often lead to a rule break.
//!
//! Usage:
//!   tidy [--advice] <file-or-directory>...   Lint; exit 1 on hard-rule violations.
//!   tidy --write-baseline <path>...          Record current counts in tidy-baseline.txt.
//!   tidy --changed[=<ref>] <path>...         Only findings on lines changed since <ref>
//!                                            (default HEAD), plus untracked files.
//!   tidy --hook                              Claude Code PostToolUse hook; reads JSON on stdin.
//!
//! When tidy-baseline.txt exists, a file fails only when a rule's count rises above it.
//! Any finding can be waived with `// <ID> exception: <why>` on its line, in the comment block
//! directly above it, or file-wide in a `//!` comment.
//!
//! What it can't see: recursion across files (tools/callgraph.zig covers that), loops bounded
//! by a variable, and whether an assertion is meaningful. Code review covers those.
//!
//! R3 exception: a short-lived developer tool; it allocates freely and then exits.
//! R5 exception: most functions here are small token predicates; the tests pin each check.
//! S13 exception: a command-line tool; it reports on stderr.

const std = @import("std");
const errors = @import("errors.zig");
const Ast = std.zig.Ast;
const Io = std.Io;
const assert = std.debug.assert;

const function_lines_max = 60;
/// S1 fires at 80% of the R4 limit.
const function_lines_near = 48;
const line_columns_max = 100;
/// Functions this short don't count toward assertion density: getters, thin wrappers.
const function_lines_trivial = 5;
const assertions_per_function_min = 2;
const files_max = 100_000;
const file_bytes_max = 16 * 1024 * 1024;
const hook_input_bytes_max = 4 * 1024 * 1024;
const baseline_path = "tidy-baseline.txt";
/// Git's hash for a tree with no files, used as the base before the first commit.
const empty_tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Functions that may take an `Allocator` (R3): setup, teardown and test helpers.
const allocator_function_prefixes = [_][]const u8{
    "init", "deinit", "create", "destroy", "setup", "test",
};
const directories_skipped = [_][]const u8{ ".zig-cache", "zig-out", "zig-pkg", ".git" };
const builtins_pointer = [_][]const u8{ "@ptrCast", "@intFromPtr", "@ptrFromInt", "@alignCast" };
const builtins_reflection = [_][]const u8{ "@typeInfo", "@Type", "@field", "@cImport" };
const debt_markers = [_][]const u8{ "TODO", "FIXME", "XXX" };
/// S6 skips calls whose name contains one of these: their `.{}` is an empty argument list.
const format_functions = [_][]const u8{ "print", "report", "format", "log", "panic", "warn" };
/// S6 skips these too: their `.{}` is a tuple of arguments for another function.
const argument_tuple_functions = [_][]const u8{"checkAllAllocationFailures"};
/// R3: allocators in globals, which reach memory without being passed in.
const global_allocators = [_][]const u8{
    "page_allocator", "c_allocator", "raw_c_allocator", "smp_allocator",
};
/// R7: a proof of `unreachable` needs at least this many words; "Can't happen." proves nothing.
const proof_words_min = 4;
/// The Bash hook stays quiet when its report is the same as last time.
const bash_hook_state_path = ".zig-cache/tidy-bash-hook.txt";
/// S9: words that are abbreviations of a clearer word.
const abbreviations = [_][]const u8{
    "idx", "cnt", "src", "dst", "dest", "buf", "tmp", "val", "num", "arr", "str", "res", "ret",
    "msg", "ptr",
};

pub const Check = enum {
    R1,
    R2,
    R3,
    R4,
    R5,
    R6,
    R7,
    R8,
    R9,
    R11,
    R12,
    R20,
    S1,
    S2,
    S3,
    S4,
    S5,
    S6,
    S7,
    S8,
    S9,
    S10,
    S11,
    S12,
    S13,
    // S14 and S15 come from tools/callgraph.zig and tools/mutate.zig.
    S16,
    S17,
    S18,

    pub fn isSuggestion(check: Check) bool {
        return @tagName(check)[0] == 'S';
    }

    /// The hard rule a suggestion protects.
    pub fn relatedRule(check: Check) []const u8 {
        return switch (check) {
            .S1 => "R4",
            .S2 => "R5",
            .S3, .S4 => "R13",
            .S5 => "R14",
            .S6, .S7 => "R15",
            .S8 => "R16",
            .S9, .S10 => "R17",
            .S11 => "R8",
            .S12 => "R7",
            .S13 => "R20",
            .S16, .S17, .S18 => "R7",
            else => "",
        };
    }
};

pub const Finding = struct {
    /// 1-based, as editors show it.
    line: u32,
    /// The last line the finding covers: the end of the function for function-level checks.
    line_last: u32,
    /// About the file as a whole (R5's average), not about particular lines.
    whole_file: bool = false,
    check: Check,
    message: []const u8,

    fn lessThan(_: void, a: Finding, b: Finding) bool {
        return a.line < b.line;
    }
};

const FileFindings = struct {
    path: []const u8,
    findings: []const Finding,
    parse_failed: bool,
};

const Options = struct {
    advice: bool = false,
    write_baseline: bool = false,
    hook: bool = false,
    /// A git revision: lint only what changed since it.
    changed: ?[]const u8 = null,
    paths: []const []const u8 = &.{},
};

/// Lines a finding covers, 0-based and inclusive.
const Span = struct { first: u32, last: u32, whole_file: bool = false };

/// The lines of one file that changed, 1-based and inclusive.
const ChangedLines = struct {
    new_file: bool,
    ranges: std.ArrayList([2]u32),
};

/// Maps "<rule> <path>" to the number of violations allowed.
const Baseline = std.StringHashMapUnmanaged(u32);

const Totals = struct {
    shown: u32 = 0,
    /// A file now has fewer violations than its baseline allows.
    improved: bool = false,
};

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const args = try init.minimal.args.toSlice(arena);
    const options = try parseOptions(arena, args[1..]) orelse {
        std.debug.print("usage: tidy [--advice] [--changed[=<ref>]] <path>...\n" ++
            "       tidy --write-baseline <path>...\n" ++
            "       tidy --hook\n", .{});
        std.process.exit(2);
    };
    if (options.hook) return runHook(arena, init.io, init.environ_map);

    var files: std.ArrayList(FileFindings) = .empty;
    if (options.changed) |base| {
        try collectChanged(arena, init.io, base, options.paths, &files);
    } else {
        for (options.paths) |path| try collectPath(arena, init.io, path, &files);
    }
    if (options.write_baseline) return writeBaseline(arena, init.io, files.items);

    // Changed lines get no baseline: new code is held to every rule.
    const baseline: Baseline = if (options.changed == null)
        try readBaseline(arena, init.io)
    else
        .empty;
    var output: Io.Writer.Allocating = .init(arena);
    var totals: Totals = .{};
    for (files.items) |file| {
        const file_totals = try renderFile(&output.writer, file, &baseline, .rules);
        totals.shown += file_totals.shown;
        totals.improved = totals.improved or file_totals.improved;
        if (options.advice and showsSuggestions(file.path, options.paths)) {
            _ = try renderFile(&output.writer, file, &baseline, .suggestions);
        }
    }
    std.debug.print("{s}", .{output.written()});
    if (totals.improved) {
        std.debug.print("tidy: counts fell below {s}; lock them in with --write-baseline.\n", .{
            baseline_path,
        });
    }
    if (totals.shown > 0) {
        std.debug.print("tidy: {d} violation(s). Fix them, or add `// <ID> exception: <why>`.\n", .{
            totals.shown,
        });
        std.process.exit(1);
    }
}

/// Suggestions for the template's own tools are noise in a project's advice, so files under
/// `tools/` get them only when named on the command line.
fn showsSuggestions(path: []const u8, named: []const []const u8) bool {
    if (!std.mem.startsWith(u8, path, "tools/")) return true;
    for (named) |name| {
        if (std.mem.eql(u8, name, path)) return true;
    }
    return false;
}

fn parseOptions(arena: std.mem.Allocator, args: []const [:0]const u8) !?Options {
    var options: Options = .{};
    var paths: std.ArrayList([]const u8) = .empty;
    for (args) |arg| {
        if (std.mem.eql(u8, arg, "--advice")) {
            options.advice = true;
        } else if (std.mem.eql(u8, arg, "--write-baseline")) {
            options.write_baseline = true;
        } else if (std.mem.eql(u8, arg, "--hook")) {
            options.hook = true;
        } else if (std.mem.eql(u8, arg, "--changed")) {
            options.changed = "HEAD";
        } else if (std.mem.startsWith(u8, arg, "--changed=")) {
            options.changed = arg["--changed=".len..];
        } else if (std.mem.startsWith(u8, arg, "--")) {
            return null;
        } else {
            try paths.append(arena, arg);
        }
    }
    options.paths = paths.items;
    if (!options.hook and options.paths.len == 0) return null;
    if (options.changed != null and options.write_baseline) return null;
    return options;
}

fn collectPath(
    arena: std.mem.Allocator,
    io: Io,
    path: []const u8,
    files: *std.ArrayList(FileFindings),
) !void {
    assert(path.len > 0);
    if (std.mem.endsWith(u8, path, ".zig")) {
        return files.append(arena, try lintFile(arena, io, path, path));
    }

    var dir = try Io.Dir.cwd().openDir(io, path, .{ .iterate = true });
    defer dir.close(io);
    var walker = try dir.walkSelectively(arena);
    defer walker.deinit();

    for (0..files_max) |_| {
        const entry = try walker.next(io) orelse break;
        if (entry.kind == .directory) {
            if (!isSkippedDirectory(entry.basename)) try walker.enter(io, entry);
        } else if (entry.kind == .file and std.mem.endsWith(u8, entry.basename, ".zig")) {
            const display = try std.fs.path.join(arena, &.{ path, entry.path });
            try files.append(arena, try lintFile(arena, io, display, display));
        }
    } else return error.TooManyFiles;
}

/// Lints the .zig files under `roots` that changed since `base`, keeping only findings on
/// changed lines. Untracked files count as entirely new.
fn collectChanged(
    arena: std.mem.Allocator,
    io: Io,
    base: []const u8,
    roots: []const []const u8,
    files: *std.ArrayList(FileFindings),
) !void {
    assert(roots.len > 0);
    var changed: std.StringArrayHashMapUnmanaged(ChangedLines) = .empty;
    const resolved = try resolveBase(arena, io, base);
    const diff_arguments = [_][]const u8{
        "diff", "-U0", "--no-color", "--no-ext-diff", "--no-prefix", "--relative", resolved, "--",
    };
    const diff = try git(arena, io, &diff_arguments, roots);
    try parseDiff(arena, diff, &changed);
    const untracked_arguments = [_][]const u8{ "ls-files", "--others", "--exclude-standard", "--" };
    const untracked = try git(arena, io, &untracked_arguments, roots);
    var lines = std.mem.splitScalar(u8, untracked, '\n');
    for (0..untracked.len + 2) |_| {
        const path = lines.next() orelse break;
        if (path.len == 0) continue;
        try changed.put(arena, path, .{ .new_file = true, .ranges = .empty });
    } else unreachable;

    var iterator = changed.iterator();
    for (0..changed.count() + 1) |_| {
        const entry = iterator.next() orelse break;
        const path = entry.key_ptr.*;
        if (!isLintedFile(path)) continue;
        const file = try lintFile(arena, io, path, path);
        try files.append(arena, try keepChanged(arena, file, entry.value_ptr.*));
    } else unreachable;
    std.debug.print("tidy: checking {d} changed file(s) since {s}\n", .{ changed.count(), base });
}

/// `base` as git should compare against. A repository with no commits yet has no `HEAD`, so
/// compare against the empty tree: every file is then new.
fn resolveBase(arena: std.mem.Allocator, io: Io, base: []const u8) ![]const u8 {
    assert(base.len > 0);
    const commit = try std.fmt.allocPrint(arena, "{s}^{{commit}}", .{base});
    const result = try std.process.run(arena, io, .{
        .argv = &.{ "git", "rev-parse", "--verify", "--quiet", commit },
        .stdout_limit = .limited(4096),
        .stderr_limit = .limited(4096),
    });
    if (result.term.success()) return base;
    if (!std.mem.eql(u8, base, "HEAD")) {
        std.debug.print("tidy: {s} is not a commit in this repository\n", .{base});
        return error.UnknownRevision;
    }
    return empty_tree;
}

/// Runs git with `arguments` and then `pathspecs`, and returns its standard output.
fn git(
    arena: std.mem.Allocator,
    io: Io,
    arguments: []const []const u8,
    pathspecs: []const []const u8,
) ![]const u8 {
    assert(arguments.len > 0);
    const argv = try std.mem.concat(arena, []const u8, &.{ &.{"git"}, arguments, pathspecs });
    const result = try std.process.run(arena, io, .{
        .argv = argv,
        .stdout_limit = .limited(file_bytes_max),
        .stderr_limit = .limited(file_bytes_max),
    });
    if (!result.term.success()) {
        std.debug.print("tidy: git {s} failed: {s}", .{ arguments[0], result.stderr });
        return error.GitFailed;
    }
    return result.stdout;
}

/// Reads `git diff -U0 --no-prefix` output: `+++ path` names a file, and each hunk header
/// `@@ -a,b +c,d @@` adds lines c to c + d - 1.
fn parseDiff(
    arena: std.mem.Allocator,
    diff: []const u8,
    changed: *std.StringArrayHashMapUnmanaged(ChangedLines),
) !void {
    var current: ?*ChangedLines = null;
    var lines = std.mem.splitScalar(u8, diff, '\n');
    for (0..diff.len + 2) |_| {
        const line = lines.next() orelse break;
        if (std.mem.startsWith(u8, line, "+++ ")) {
            const path = line["+++ ".len..];
            current = null;
            if (std.mem.eql(u8, path, "/dev/null")) continue; // Deleted.
            const slot = try changed.getOrPut(arena, path);
            if (!slot.found_existing) slot.value_ptr.* = .{ .new_file = false, .ranges = .empty };
            current = slot.value_ptr;
        } else if (std.mem.startsWith(u8, line, "@@ ")) {
            const lines_changed = current orelse continue;
            const range = parseHunk(line) orelse return error.BadDiff;
            if (range[1] >= range[0]) try lines_changed.ranges.append(arena, range);
        }
    } else unreachable;
}

/// The new-side line range of a hunk header, or an empty range for a pure deletion.
fn parseHunk(header: []const u8) ?[2]u32 {
    const plus = std.mem.find(u8, header, " +") orelse return null;
    const rest = header[plus + 2 ..];
    const end = std.mem.findScalar(u8, rest, ' ') orelse return null;
    const field = rest[0..end];
    const comma = std.mem.findScalar(u8, field, ',');
    const start = std.fmt.parseInt(u32, field[0 .. comma orelse field.len], 10) catch return null;
    const count_text = if (comma) |c| field[c + 1 ..] else "1";
    const count = std.fmt.parseInt(u32, count_text, 10) catch return null;
    if (count == 0) return .{ 1, 0 }; // Lines were only removed.
    return .{ start, start + count - 1 };
}

fn keepChanged(arena: std.mem.Allocator, file: FileFindings, lines: ChangedLines) !FileFindings {
    if (lines.new_file or file.parse_failed) return file;
    var kept: std.ArrayList(Finding) = .empty;
    for (file.findings) |finding| {
        if (finding.whole_file) continue; // Only judged on new files.
        for (lines.ranges.items) |range| {
            if (finding.line <= range[1] and range[0] <= finding.line_last) {
                try kept.append(arena, finding);
                break;
            }
        }
    }
    assert(kept.items.len <= file.findings.len);
    return .{ .path = file.path, .findings = kept.items, .parse_failed = false };
}

fn isSkippedDirectory(name: []const u8) bool {
    for (directories_skipped) |skipped| {
        if (std.mem.eql(u8, name, skipped)) return true;
    }
    return false;
}

fn lintFile(arena: std.mem.Allocator, io: Io, path: []const u8, display: []const u8) !FileFindings {
    assert(path.len > 0);
    assert(display.len > 0);
    const limit: Io.Limit = .limited(file_bytes_max);
    const source = try Io.Dir.cwd().readFileAllocOptions(io, path, arena, limit, .of(u8), 0);
    const findings = lintSource(arena, source) catch |err| switch (err) {
        error.ParseFailed => return .{ .path = display, .findings = &.{}, .parse_failed = true },
        else => |e| return e,
    };
    return .{ .path = display, .findings = findings, .parse_failed = false };
}

fn baselineKey(arena: std.mem.Allocator, check: Check, path: []const u8) ![]const u8 {
    return std.fmt.allocPrint(arena, "{t} {s}", .{ check, path });
}

fn readBaseline(arena: std.mem.Allocator, io: Io) !Baseline {
    var baseline: Baseline = .empty;
    const limit: Io.Limit = .limited(file_bytes_max);
    const cwd = Io.Dir.cwd();
    const text = cwd.readFileAlloc(io, baseline_path, arena, limit) catch |err| switch (err) {
        error.FileNotFound => return baseline,
        else => |e| return e,
    };
    var lines = std.mem.splitScalar(u8, text, '\n');
    for (0..text.len + 2) |_| {
        const line = lines.next() orelse break;
        if (line.len == 0 or line[0] == '#') continue;
        // Format: "<count> <rule> <path>". The path comes last so it may contain spaces.
        var fields = std.mem.splitScalar(u8, line, ' ');
        const count = std.fmt.parseInt(u32, fields.first(), 10) catch return error.BadBaseline;
        const rule = fields.next() orelse return error.BadBaseline;
        const path = fields.rest();
        if (path.len == 0) return error.BadBaseline;
        const key = try std.fmt.allocPrint(arena, "{s} {s}", .{ rule, path });
        try baseline.put(arena, key, count);
    } else unreachable;
    return baseline;
}

fn writeBaseline(arena: std.mem.Allocator, io: Io, files: []const FileFindings) !void {
    var output: Io.Writer.Allocating = .init(arena);
    const writer = &output.writer;
    try writer.writeAll("# Violations allowed per file.\n");
    try writer.writeAll("# Regenerate with: zig build tidy -- --write-baseline\n");
    try writer.writeAll("# <count> <rule> <path>\n");
    var total: u32 = 0;
    for (files) |file| {
        var counts: std.EnumArray(Check, u32) = .initFill(0);
        for (file.findings) |finding| counts.getPtr(finding.check).* += 1;
        for (std.enums.values(Check)) |check| {
            if (check.isSuggestion() or counts.get(check) == 0) continue;
            try writer.print("{d} {t} {s}\n", .{ counts.get(check), check, file.path });
            total += counts.get(check);
        }
    }
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = baseline_path, .data = output.written() });
    std.debug.print("tidy: wrote {s} allowing {d} existing violation(s).\n", .{
        baseline_path, total,
    });
}

const Show = enum { rules, suggestions };

/// Writes one file's hard-rule violations (those above its baseline) or its suggestions.
fn renderFile(
    writer: *Io.Writer,
    file: FileFindings,
    baseline: *const Baseline,
    show: Show,
) !Totals {
    var totals: Totals = .{};
    if (file.parse_failed) {
        if (show == .suggestions) return totals;
        try writer.print("{s}: parse error, run `zig ast-check {s}`\n", .{ file.path, file.path });
        totals.shown = 1;
        return totals;
    }

    var counts: std.EnumArray(Check, u32) = .initFill(0);
    for (file.findings) |finding| counts.getPtr(finding.check).* += 1;
    var key_buffer: [4096]u8 = undefined;
    for (std.enums.values(Check)) |check| {
        if (check.isSuggestion() != (show == .suggestions)) continue;
        const key = std.fmt.bufPrint(&key_buffer, "{t} {s}", .{ check, file.path }) catch
            return error.PathTooLong;
        const allowed = if (show == .rules) baseline.get(key) orelse 0 else 0;
        const count = counts.get(check);
        if (count < allowed) totals.improved = true;
        if (count <= allowed) continue;

        for (file.findings) |finding| {
            if (finding.check != check) continue;
            try writer.print("{s}:{d}: {t}", .{ file.path, finding.line, check });
            if (check.isSuggestion()) try writer.print(" ({s})", .{check.relatedRule()});
            try writer.print(": {s}\n", .{finding.message});
        }
        if (allowed > 0) {
            try writer.print("{s}: {t}: {d} found, baseline allows {d}\n", .{
                file.path, check, count, allowed,
            });
        }
        totals.shown += count - allowed;
    }
    return totals;
}

/// Claude Code PostToolUse hook. Hard-rule violations go to stderr with exit status 2, which
/// Claude Code shows to the agent. Suggestions alone go back as `additionalContext`.
fn runHook(arena: std.mem.Allocator, io: Io, environ: *const std.process.Environ.Map) !void {
    var input_buffer: [4096]u8 = undefined;
    var stdin = Io.File.stdin().readerStreaming(io, &input_buffer);
    const limit: Io.Limit = .limited(hook_input_bytes_max);
    const input = try stdin.interface.allocRemaining(arena, limit);
    const HookInput = struct {
        tool_name: []const u8 = "",
        tool_input: struct { file_path: ?[]const u8 = null } = .{},
    };
    const parsed = std.json.parseFromSliceLeaky(HookInput, arena, input, .{
        .ignore_unknown_fields = true,
    }) catch return; // Not a tool event; nothing to lint.
    if (std.mem.eql(u8, parsed.tool_name, "Bash")) return runBashHook(arena, io);
    const file_path = parsed.tool_input.file_path orelse return;
    if (!isLintedFile(file_path)) return;
    const project = environ.get("CLAUDE_PROJECT_DIR") orelse ".";
    const display = relativeTo(project, file_path) orelse return;

    const file = try lintFile(arena, io, file_path, display);
    const baseline = try readBaseline(arena, io);
    var rules: Io.Writer.Allocating = .init(arena);
    var suggestions: Io.Writer.Allocating = .init(arena);
    const totals = try renderFile(&rules.writer, file, &baseline, .rules);
    _ = try renderFile(&suggestions.writer, file, &baseline, .suggestions);

    if (totals.shown > 0) {
        std.debug.print("{s}{s}tidy: fix these R violations (AGENTS.md), or add an exception.\n", .{
            rules.written(), suggestions.written(),
        });
        std.process.exit(2);
    }
    if (suggestions.written().len == 0) return;
    const context = try std.fmt.allocPrint(arena, "tidy suggestions (advice, not rules):\n{s}", .{
        suggestions.written(),
    });
    const output = .{ .hookSpecificOutput = .{
        .hookEventName = "PostToolUse",
        .additionalContext = context,
    } };
    var stdout_buffer: [4096]u8 = undefined;
    var stdout = Io.File.stdout().writerStreaming(io, &stdout_buffer);
    try stdout.interface.writeAll(try std.json.Stringify.valueAlloc(arena, output, .{}));
    try stdout.interface.flush();
}

/// After a shell command, which may have edited files any way it liked: the rules on every
/// line changed since HEAD. It reports only when the report differs from the last one, so an
/// unrelated command doesn't repeat it; the Stop hook and the pre-commit hook still enforce it.
fn runBashHook(arena: std.mem.Allocator, io: Io) !void {
    var files: std.ArrayList(FileFindings) = .empty;
    var roots: std.ArrayList([]const u8) = .empty;
    for ([_][]const u8{ "src", "tools" }) |root| {
        Io.Dir.cwd().access(io, root, .{}) catch continue;
        try roots.append(arena, root);
    }
    if (roots.items.len == 0) return;
    // Outside a git repository, or before git can answer, there is nothing to compare against.
    collectChanged(arena, io, "HEAD", roots.items, &files) catch return;
    var report: Io.Writer.Allocating = .init(arena);
    const empty: Baseline = .empty;
    for (files.items) |file| _ = try renderFile(&report.writer, file, &empty, .rules);

    const cwd = Io.Dir.cwd();
    const limit: Io.Limit = .limited(file_bytes_max);
    const previous = cwd.readFileAlloc(io, bash_hook_state_path, arena, limit) catch "";
    if (std.mem.eql(u8, previous, report.written())) return;
    saveBashHookState(io, report.written()) catch |err| {
        // Without the state the hook still works; it just repeats itself.
        std.debug.print("tidy: could not save {s} ({t})\n", .{ bash_hook_state_path, err });
    };
    if (report.written().len == 0) return;
    std.debug.print("{s}tidy: a command changed code that breaks these rules (AGENTS.md); " ++
        "fix them before going on.\n", .{report.written()});
    std.process.exit(2);
}

fn saveBashHookState(io: Io, report: []const u8) !void {
    const cwd = Io.Dir.cwd();
    try cwd.createDirPath(io, std.fs.path.dirname(bash_hook_state_path).?);
    try cwd.writeFile(io, .{ .sub_path = bash_hook_state_path, .data = report });
}

fn isLintedFile(path: []const u8) bool {
    if (!std.mem.endsWith(u8, path, ".zig")) return false;
    if (std.mem.eql(u8, std.fs.path.basename(path), "build.zig")) return false;
    for (directories_skipped) |skipped| {
        var iterator = std.mem.splitAny(u8, path, "/\\");
        for (0..path.len + 1) |_| {
            const component = iterator.next() orelse break;
            if (std.mem.eql(u8, component, skipped)) return false;
        }
    }
    return true;
}

/// `path` relative to `project`, or null when it lies outside the project.
fn relativeTo(project: []const u8, path: []const u8) ?[]const u8 {
    if (!std.fs.path.isAbsolute(path)) return path;
    const inside = std.mem.startsWith(u8, path, project) and path.len > project.len + 1 and
        std.fs.path.isSep(path[project.len]);
    return if (inside) path[project.len + 1 ..] else null;
}

/// Lints one file's source. Everything returned lives in `arena`.
pub fn lintSource(
    arena: std.mem.Allocator,
    source: [:0]const u8,
) error{ ParseFailed, OutOfMemory }![]const Finding {
    const tree = try Ast.parse(arena, source, .{ .mode = .zig, .recover = true });
    if (tree.errors.len > 0) return error.ParseFailed;

    var linter: Linter = try .init(arena, &tree, source);
    try linter.checkLines();
    try linter.checkComments();
    const assertions = try linter.checkTokens();
    try linter.checkFunctions(assertions);
    try linter.checkContainers();
    try linter.checkDeclarations();
    try linter.checkPointers();
    try linter.checkIfChains();
    try linter.checkErrors();

    const findings = linter.findings.items;
    std.mem.sort(Finding, findings, {}, Finding.lessThan);
    return findings;
}

/// Token ranges of test code: `test` blocks, functions named `test*`, fuzz harnesses,
/// declarations named `test*` or `Test*` (fixtures and test-only structs), and the whole file
/// when it has tests but declares nothing `pub`, since then only its tests can use it.
fn collectTestRanges(arena: std.mem.Allocator, tree: *const Ast) ![]const Range {
    assert(tree.tokens.len > 0);
    const whole: Range = .{ .first = 0, .last = @intCast(tree.tokens.len - 1) };
    const harnesses = try fuzzHarnesses(arena, tree);
    var ranges: std.ArrayList(Range) = .empty;
    var has_test = false;
    for (0..tree.nodes.len) |index| {
        const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
        const is_test = switch (tree.nodeTag(node)) {
            .test_decl => true,
            .fn_decl => isTestFunction(tree, node, harnesses),
            else => if (tree.fullVarDecl(node)) |variable|
                isTestName(tree.tokenSlice(variable.ast.mut_token + 1))
            else
                false,
        };
        if (tree.nodeTag(node) == .test_decl) has_test = true;
        if (!is_test) continue;
        try ranges.append(arena, .{ .first = tree.firstToken(node), .last = tree.lastToken(node) });
    }
    if (has_test and !hasPublicDeclaration(tree)) return arena.dupe(Range, &.{whole});
    return ranges.items;
}

fn hasPublicDeclaration(tree: *const Ast) bool {
    for (tree.rootDecls()) |declaration| {
        const first = tree.firstToken(declaration);
        if (tree.tokenTag(first) == .keyword_pub) return true;
        if (first > 0 and tree.tokenTag(first - 1) == .keyword_pub) return true;
    }
    return false;
}

fn isTestName(name: []const u8) bool {
    return std.mem.startsWith(u8, name, "test") or std.mem.startsWith(u8, name, "Test");
}

fn isTestFunction(tree: *const Ast, node: Ast.Node.Index, harnesses: []const []const u8) bool {
    assert(tree.nodeTag(node) == .fn_decl);
    var buffer: [1]Ast.Node.Index = undefined;
    const proto = tree.fullFnProto(&buffer, tree.nodeData(node).node_and_node[0]).?;
    const name = tree.tokenSlice(proto.name_token orelse return false);
    if (std.mem.startsWith(u8, name, "test")) return true;
    for (harnesses) |harness| {
        if (std.mem.eql(u8, name, harness)) return true;
    }
    return false;
}

/// Names of the functions passed to `fuzz(context, harness, options)`: the last identifier of
/// the second argument.
fn fuzzHarnesses(arena: std.mem.Allocator, tree: *const Ast) ![]const []const u8 {
    var names: std.ArrayList([]const u8) = .empty;
    if (tree.tokens.len < 2) return names.items;
    for (0..tree.tokens.len - 1) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        const is_fuzz = tree.tokenTag(token) == .identifier and
            std.mem.eql(u8, tree.tokenSlice(token), "fuzz") and
            tree.tokenTag(token + 1) == .l_paren;
        if (!is_fuzz) continue;
        if (secondArgumentName(tree, token + 1)) |name| try names.append(arena, name);
    }
    return names.items;
}

/// The last identifier in the second argument of the call whose `(` is at `open`.
fn secondArgumentName(tree: *const Ast, open: Ast.TokenIndex) ?[]const u8 {
    assert(tree.tokenTag(open) == .l_paren);
    var depth: u32 = 0;
    var argument: u32 = 0;
    var name: ?[]const u8 = null;
    for (open..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        switch (tree.tokenTag(token)) {
            .l_paren, .l_brace, .l_bracket => depth += 1,
            .r_paren, .r_brace, .r_bracket => {
                depth -= 1;
                if (depth == 0) return name;
            },
            .comma => if (depth == 1) {
                argument += 1;
                if (argument == 2) return name;
            },
            .identifier => if (argument == 1) {
                name = tree.tokenSlice(token);
            },
            else => {},
        }
    }
    return name;
}

const Function = struct {
    name: []const u8,
    line_first: u32,
    line_last: u32,
    body_token_first: Ast.TokenIndex,
    body_token_last: Ast.TokenIndex,
    /// Returns `type` or `comptime_int`, so it only runs at compile time and can't use the
    /// runtime stack. Generic types name themselves (`*List(T)`), which isn't recursion.
    comptime_only: bool,
    /// Token range of the struct, union, enum or file that declares this function.
    container: Range,

    fn span(function: Function) Span {
        return .{ .first = function.line_first, .last = function.line_last };
    }
};

const Range = struct {
    first: Ast.TokenIndex,
    last: Ast.TokenIndex,

    fn contains(outer: Range, inner: Range) bool {
        return outer.first <= inner.first and inner.last <= outer.last;
    }
};

const Call = struct {
    name: []const u8,
    /// `self.f()` or `Self.f()`, which only reaches the caller's own container.
    through_self: bool,
};

const Linter = struct {
    arena: std.mem.Allocator,
    tree: *const Ast,
    source: []const u8,
    lines: []const []const u8,
    line_starts: []const u32,
    /// Token ranges of test code: see `collectTestRanges`.
    tests: []const Range,
    findings: std.ArrayList(Finding),

    fn init(arena: std.mem.Allocator, tree: *const Ast, source: []const u8) !Linter {
        assert(source.len <= file_bytes_max);
        var lines: std.ArrayList([]const u8) = .empty;
        var line_starts: std.ArrayList(u32) = .empty;
        var offset: u32 = 0;
        var iterator = std.mem.splitScalar(u8, source, '\n');
        // A source of n bytes has at most n + 1 lines, plus one pass to see the end.
        for (0..source.len + 2) |_| {
            const line = iterator.next() orelse break;
            try lines.append(arena, line);
            try line_starts.append(arena, offset);
            offset += @intCast(line.len + 1);
        } else unreachable;
        assert(lines.items.len == line_starts.items.len);

        const tests = try collectTestRanges(arena, tree);
        return .{
            .arena = arena,
            .tree = tree,
            .source = source,
            .lines = lines.items,
            .line_starts = line_starts.items,
            .tests = tests,
            .findings = .empty,
        };
    }

    /// 0-based line of a byte offset.
    fn lineOfOffset(l: *const Linter, offset: u32) u32 {
        const index = std.sort.upperBound(u32, l.line_starts, offset, orderOffset);
        assert(index > 0);
        return @intCast(index - 1);
    }

    fn lineOf(l: *const Linter, token: Ast.TokenIndex) u32 {
        return l.lineOfOffset(l.tree.tokenStart(token));
    }

    fn orderOffset(offset: u32, line_start: u32) std.math.Order {
        return std.math.order(offset, line_start);
    }

    fn inTest(l: *const Linter, token: Ast.TokenIndex) bool {
        for (l.tests) |range| {
            if (range.first <= token and token <= range.last) return true;
        }
        return false;
    }

    fn report(
        l: *Linter,
        check: Check,
        line: u32,
        comptime format: []const u8,
        args: anytype,
    ) !void {
        return l.reportSpan(check, .{ .first = line, .last = line }, format, args);
    }

    /// Reports a finding that covers lines `span.first` to `span.last` (0-based), such as a
    /// whole function. Exceptions are read at the first line.
    fn reportSpan(
        l: *Linter,
        check: Check,
        span: Span,
        comptime format: []const u8,
        args: anytype,
    ) !void {
        assert(span.first <= span.last);
        assert(span.last < l.lines.len);
        if (l.isExcepted(check, span.first)) return;
        const message = try std.fmt.allocPrint(l.arena, format, args);
        try l.findings.append(l.arena, .{
            .line = span.first + 1,
            .line_last = span.last + 1,
            .whole_file = span.whole_file,
            .check = check,
            .message = message,
        });
    }

    /// True when `// <ID> exception:` is on the line, in the comment block directly above it,
    /// or in a file-wide `//!` comment.
    fn isExcepted(l: *const Linter, check: Check, line: u32) bool {
        assert(line < l.lines.len);
        var marker_buffer: [32]u8 = undefined;
        const marker = std.fmt.bufPrint(&marker_buffer, "{t} exception:", .{check}) catch
            unreachable; // The longest ID plus the suffix is well under 32 bytes.

        if (containsMarker(l.lines[line], marker)) return true;
        var above = line;
        for (0..line) |_| {
            above -= 1;
            const trimmed = std.mem.trimStart(u8, l.lines[above], " \t");
            if (!std.mem.startsWith(u8, trimmed, "//")) break;
            if (containsMarker(trimmed, marker)) return true;
        }
        for (l.lines) |text| {
            const trimmed = std.mem.trimStart(u8, text, " \t");
            const file_wide = std.mem.startsWith(u8, trimmed, "//!");
            if (file_wide and containsMarker(trimmed, marker)) return true;
        }
        return false;
    }

    /// Matches `marker` only at the start of an ID, so `R2 exception:` doesn't match inside
    /// `R12 exception:`.
    fn containsMarker(text: []const u8, marker: []const u8) bool {
        var start: usize = 0;
        for (0..text.len + 1) |_| {
            const found = std.mem.findPos(u8, text, start, marker) orelse return false;
            if (found == 0 or !std.ascii.isAlphanumeric(text[found - 1])) return true;
            start = found + 1;
        } else unreachable;
    }

    /// True when the line, or the line above it, has a comment.
    fn hasComment(l: *const Linter, line: u32) bool {
        assert(line < l.lines.len);
        if (std.mem.find(u8, l.lines[line], "//") != null) return true;
        if (line == 0) return false;
        const above = std.mem.trimStart(u8, l.lines[line - 1], " \t");
        return std.mem.startsWith(u8, above, "//");
    }

    /// True when a comment on the line, or the comment block directly above it, is long
    /// enough to be a reason: `proof_words_min` words or more.
    fn hasProof(l: *const Linter, line: u32) bool {
        assert(line < l.lines.len);
        if (std.mem.find(u8, l.lines[line], "//")) |at| {
            if (wordCount(l.lines[line][at + 2 ..]) >= proof_words_min) return true;
        }
        var words: u32 = 0;
        var above = line;
        for (0..line) |_| {
            above -= 1;
            const trimmed = std.mem.trimStart(u8, l.lines[above], " \t");
            if (!std.mem.startsWith(u8, trimmed, "//")) break;
            words += wordCount(trimmed[2..]);
        }
        return words >= proof_words_min;
    }

    fn wordCount(text: []const u8) u32 {
        var count: u32 = 0;
        var words = std.mem.tokenizeAny(u8, text, " \t/!");
        for (0..text.len + 1) |_| {
            const word = words.next() orelse break;
            for (word) |character| {
                if (std.ascii.isAlphabetic(character)) {
                    count += 1;
                    break;
                }
            }
        } else unreachable;
        return count;
    }

    fn tokenIs(l: *const Linter, token: Ast.TokenIndex, tag: std.zig.Token.Tag) bool {
        return token < l.tree.tokens.len and l.tree.tokenTag(token) == tag;
    }

    fn tokenTextIs(l: *const Linter, token: Ast.TokenIndex, text: []const u8) bool {
        return token < l.tree.tokens.len and std.mem.eql(u8, l.tree.tokenSlice(token), text);
    }

    fn checkLines(l: *Linter) !void {
        assert(l.lines.len > 0);
        for (l.lines, 0..) |text, line| {
            const columns = std.unicode.utf8CountCodepoints(text) catch text.len;
            if (columns > line_columns_max) {
                try l.report(.R11, @intCast(line), "line is {d} columns; the limit is {d}", .{
                    columns, line_columns_max,
                });
            }
        }
    }

    /// R20: debt markers in comments. Comments are the gaps between tokens, plus doc comments.
    fn checkComments(l: *Linter) !void {
        const tree = l.tree;
        assert(tree.tokens.len > 0);
        var gap_start: u32 = 0;
        for (0..tree.tokens.len) |index| {
            const token: Ast.TokenIndex = @intCast(index);
            const start = tree.tokenStart(token);
            try l.checkDebt(gap_start, start);
            const tag = tree.tokenTag(token);
            const end: u32 = @intCast(start + tree.tokenSlice(token).len);
            if (tag == .doc_comment or tag == .container_doc_comment) try l.checkDebt(start, end);
            gap_start = end;
        }
    }

    /// Markers count only as whole words, so `\\uXXXX` and "TODOs" aren't markers.
    fn checkDebt(l: *Linter, start: u32, end: u32) !void {
        assert(start <= end);
        const text = l.source[start..end];
        if (std.mem.find(u8, text, "//") == null) return;
        for (debt_markers) |marker| {
            var position: usize = 0;
            for (0..text.len + 1) |_| {
                const found = std.mem.findPos(u8, text, position, marker) orelse break;
                position = found + marker.len;
                if (!isWholeWord(text, found, marker.len)) continue;
                const line = l.lineOfOffset(@intCast(start + found));
                const message = "{s} comment: finish the work or report it, don't leave it";
                try l.report(.R20, line, message, .{marker});
            } else unreachable;
        }
    }

    fn isWholeWord(text: []const u8, start: usize, size: usize) bool {
        assert(start + size <= text.len);
        const end = start + size;
        if (start > 0 and isWordByte(text[start - 1])) return false;
        return end == text.len or !isWordByte(text[end]);
    }

    fn isWordByte(byte: u8) bool {
        return std.ascii.isAlphanumeric(byte) or byte == '_';
    }

    /// Runs the token-level checks and returns how many assertions the file contains.
    fn checkTokens(l: *Linter) !u32 {
        const tree = l.tree;
        assert(tree.tokens.len > 0);
        var assertions: u32 = 0;
        for (0..tree.tokens.len) |index| {
            const token: Ast.TokenIndex = @intCast(index);
            switch (tree.tokenTag(token)) {
                .keyword_while => try l.checkWhile(token),
                .keyword_catch => try l.checkCatch(token),
                .builtin => try l.checkBuiltin(token),
                .bang => try l.checkNegation(token),
                .slash, .slash_equal => try l.checkDivision(token),
                .period => try l.checkDefaultOptions(token),
                .identifier => {
                    if (l.isAssertCall(token)) {
                        try l.checkCompoundAssert(token);
                        const empty = try l.checkTautology(token);
                        if (!empty and !l.inTest(token)) assertions += 1;
                    }
                    try l.checkDebugPrint(token);
                },
                else => {},
            }
        }
        return assertions;
    }

    fn checkWhile(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tree.tokenTag(token) == .keyword_while);
        const is_true = l.tokenIs(token + 2, .identifier) and l.tokenTextIs(token + 2, "true");
        if (l.tokenIs(token + 1, .l_paren) and is_true and l.tokenIs(token + 3, .r_paren)) {
            try l.report(.R2, l.lineOf(token), "`while (true)` has no upper bound", .{});
        }
    }

    fn checkCatch(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tree.tokenTag(token) == .keyword_catch);
        const line = l.lineOf(token);
        if (l.tokenIs(token + 1, .l_brace) and l.tokenIs(token + 2, .r_brace)) {
            try l.report(.R7, line, "`catch {{}}` silently drops the error", .{});
        }
        const unreachable_line = l.lineOf(token + 1);
        const proven = l.hasProof(line) or l.hasProof(unreachable_line);
        if (l.tokenIs(token + 1, .keyword_unreachable) and !proven) {
            const message = "`catch unreachable` needs a comment proving it: a sentence of " ++
                "{d}+ words on why the error can't happen";
            try l.report(.R7, line, message, .{proof_words_min});
        }
        // S12: `catch |err| return err` is `try` written the long way.
        const rethrows = l.tokenIs(token + 1, .pipe) and l.tokenIs(token + 3, .pipe) and
            l.tokenIs(token + 4, .keyword_return) and l.tokenIs(token + 5, .identifier) and
            std.mem.eql(u8, l.tree.tokenSlice(token + 2), l.tree.tokenSlice(token + 5)) and
            !l.tokenIs(token + 6, .period);
        if (rethrows) {
            try l.report(.S12, line, "`catch |e| return e` is `try`; handle it or use `try`", .{});
        }
    }

    fn checkBuiltin(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tree.tokenTag(token) == .builtin);
        const name = l.tree.tokenSlice(token);
        for (builtins_pointer) |builtin| {
            if (std.mem.eql(u8, name, builtin)) {
                try l.report(.R9, l.lineOf(token), "{s} needs a justification", .{name});
            }
        }
        for (builtins_reflection) |builtin| {
            if (std.mem.eql(u8, name, builtin)) {
                const message = "{s} is reflection; keep it rare";
                try l.report(.R8, l.lineOf(token), message, .{name});
            }
        }
    }

    /// S3: `!(a < b)` reads worse than `a >= b`.
    fn checkNegation(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tree.tokenTag(token) == .bang);
        if (!l.tokenIs(token + 1, .l_paren)) return;
        const message = "negated condition `!(...)`; state it positively";
        try l.report(.S3, l.lineOf(token), message, .{});
    }

    /// S5: plain `/` hides how the result rounds. Float division is left alone.
    fn checkDivision(l: *Linter, token: Ast.TokenIndex) !void {
        assert(token > 0);
        const before = l.tree.tokenSlice(token - 1);
        const after = if (token + 1 < l.tree.tokens.len) l.tree.tokenSlice(token + 1) else "";
        if (isFloatLiteral(before) or isFloatLiteral(after)) return;
        const message = "`/` hides rounding; use @divExact, @divFloor or std.math.divCeil";
        try l.report(.S5, l.lineOf(token), message, .{});
    }

    fn isFloatLiteral(text: []const u8) bool {
        if (text.len == 0 or !std.ascii.isDigit(text[0])) return false;
        if (std.mem.startsWith(u8, text, "0x")) return std.mem.findScalar(u8, text, 'p') != null;
        return std.mem.findAny(u8, text, ".eE") != null;
    }

    /// S6: `f(x, .{})` relies on every default. Format calls (`print(format, .{})`) are fine.
    fn checkDefaultOptions(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tree.tokenTag(token) == .period);
        if (token < 2 or !l.tokenIs(token + 1, .l_brace) or !l.tokenIs(token + 2, .r_brace)) return;
        const before = l.tree.tokenTag(token - 1);
        if (before != .l_paren and before != .comma) return;
        if (before == .comma) {
            const argument = l.tree.tokenTag(token - 2);
            if (argument == .string_literal or argument == .multiline_string_literal_line) return;
        }
        const callee = l.calleeOfArgument(token) orelse return;
        for (format_functions) |name| {
            if (std.ascii.findIgnoreCase(callee, name) != null) return;
        }
        for (argument_tuple_functions) |name| {
            if (std.mem.eql(u8, callee, name)) return;
        }
        const message = "call passes `.{{}}`; spell out the options it relies on";
        try l.report(.S6, l.lineOf(token), message, .{});
    }

    /// The name of the function called with the argument at `token`.
    fn calleeOfArgument(l: *const Linter, token: Ast.TokenIndex) ?[]const u8 {
        assert(token > 0);
        var depth: u32 = 0;
        var cursor = token;
        for (0..token) |_| {
            cursor -= 1;
            switch (l.tree.tokenTag(cursor)) {
                .r_paren, .r_brace, .r_bracket => depth += 1,
                .l_brace, .l_bracket => depth -|= 1,
                .l_paren => {
                    if (depth == 0) {
                        if (cursor == 0 or !l.tokenIs(cursor - 1, .identifier)) return null;
                        return l.tree.tokenSlice(cursor - 1);
                    }
                    depth -= 1;
                },
                else => {},
            }
        }
        return null;
    }

    /// S13: a leftover `std.debug.print` outside tests.
    fn checkDebugPrint(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tree.tokenTag(token) == .identifier);
        const is_print = l.tokenTextIs(token, "std") and l.tokenIs(token + 1, .period) and
            l.tokenTextIs(token + 2, "debug") and l.tokenIs(token + 3, .period) and
            l.tokenTextIs(token + 4, "print");
        if (!is_print or l.inTest(token)) return;
        const message = "std.debug.print outside a test; remove it or log on purpose";
        try l.report(.S13, l.lineOf(token), message, .{});
    }

    fn isAssertCall(l: *const Linter, token: Ast.TokenIndex) bool {
        assert(l.tree.tokenTag(token) == .identifier);
        const is_named_assert = std.mem.eql(u8, l.tree.tokenSlice(token), "assert");
        const is_declaration = token > 0 and l.tree.tokenTag(token - 1) == .keyword_fn;
        return is_named_assert and !is_declaration and l.tokenIs(token + 1, .l_paren);
    }

    /// R12: `assert(a and b)` should be `assert(a); assert(b);` so a failure names its cause.
    fn checkCompoundAssert(l: *Linter, token: Ast.TokenIndex) !void {
        assert(l.tokenIs(token + 1, .l_paren));
        var depth: u32 = 0;
        for (token + 1..l.tree.tokens.len) |index| {
            switch (l.tree.tokenTag(@intCast(index))) {
                .l_paren => depth += 1,
                .r_paren => {
                    depth -= 1;
                    if (depth == 0) return;
                },
                .keyword_and => if (depth == 1) {
                    const message = "split `assert(a and b)` into `assert(a); assert(b);`";
                    return l.report(.R12, l.lineOf(token), message, .{});
                },
                else => {},
            }
        }
    }

    /// R5: an assertion that can't fail checks nothing, so it is reported and isn't counted.
    /// Returns whether `assert(` at `token` is one.
    fn checkTautology(l: *Linter, token: Ast.TokenIndex) !bool {
        const open = token + 1;
        const close = l.closingParen(open);
        if (close <= open + 1) return false;
        const reason = l.tautology(open + 1, close - 1) orelse return false;
        try l.report(.R5, l.lineOf(token), "assertion checks nothing: {s}", .{reason});
        return true;
    }

    /// Why the expression from `first` to `last` can't be false, or null.
    fn tautology(l: *const Linter, first: Ast.TokenIndex, last: Ast.TokenIndex) ?[]const u8 {
        assert(first <= last);
        if (first == last and l.tokenTextIs(first, "true")) return "it is `true`";
        var depth: u32 = 0;
        for (first..last + 1) |index| {
            const token: Ast.TokenIndex = @intCast(index);
            const tag = l.tree.tokenTag(token);
            switch (tag) {
                .l_paren, .l_bracket, .l_brace => depth += 1,
                .r_paren, .r_bracket, .r_brace => depth -|= 1,
                .keyword_or => if (depth == 0) {
                    const true_side = l.tokenTextIs(token - 1, "true") or
                        l.tokenTextIs(token + 1, "true");
                    if (true_side) return "`or true` is always true";
                },
                .equal_equal, .angle_bracket_left_equal, .angle_bracket_right_equal => {
                    if (depth > 0 or token == first or token == last) continue;
                    if (l.sameTokens(.{ .first = first, .last = token - 1 }, .{
                        .first = token + 1,
                        .last = last,
                    })) return "both sides are the same expression";
                    const at_least_zero = tag == .angle_bracket_right_equal and
                        token + 1 == last and l.tokenTextIs(last, "0");
                    if (at_least_zero and l.tokenTextIs(token - 1, "len")) {
                        return "a length is never negative";
                    }
                },
                else => {},
            }
        }
        return null;
    }

    fn sameTokens(l: *const Linter, a: Range, b: Range) bool {
        assert(a.first <= a.last);
        assert(b.first <= b.last);
        if (a.last - a.first != b.last - b.first) return false;
        for (a.first..a.last + 1, b.first..b.last + 1) |left, right| {
            const left_text = l.tree.tokenSlice(@intCast(left));
            if (!std.mem.eql(u8, left_text, l.tree.tokenSlice(@intCast(right)))) return false;
        }
        return true;
    }

    /// The `)` that closes the `(` at `open`, or the last token if the file ends first.
    fn closingParen(l: *const Linter, open: Ast.TokenIndex) Ast.TokenIndex {
        assert(l.tokenIs(open, .l_paren));
        var depth: u32 = 0;
        for (open..l.tree.tokens.len) |index| {
            switch (l.tree.tokenTag(@intCast(index))) {
                .l_paren => depth += 1,
                .r_paren => {
                    depth -= 1;
                    if (depth == 0) return @intCast(index);
                },
                else => {},
            }
        }
        return @intCast(l.tree.tokens.len - 1);
    }

    fn checkFunctions(l: *Linter, assertions: u32) !void {
        const functions = try l.collectFunctions();
        var counted: u32 = 0;
        for (functions) |function| {
            assert(function.line_first <= function.line_last);
            const lines = function.line_last - function.line_first + 1;
            // Test helpers check with `expect`; R5 is about the code under test.
            if (lines > function_lines_trivial and !l.inTest(function.body_token_first)) {
                counted += 1;
                try l.checkFunctionAssertions(function);
            }
            if (lines > function_lines_max) {
                const message = "fn {s} is {d} lines; the limit is {d}";
                try l.reportSpan(.R4, function.span(), message, .{
                    function.name, lines, function_lines_max,
                });
            } else if (lines >= function_lines_near) {
                const message = "fn {s} is {d} lines, close to {d}; split it soon";
                try l.reportSpan(.S1, function.span(), message, .{
                    function.name, lines, function_lines_max,
                });
            }
        }
        if (assertions < assertions_per_function_min * counted) {
            const last: u32 = @intCast(l.lines.len - 1);
            const span: Span = .{ .first = 0, .last = last, .whole_file = true };
            try l.reportSpan(.R5, span, "{d} assertions for {d} non-trivial functions; need {d}", .{
                assertions, counted, assertions_per_function_min * counted,
            });
        }
        try l.checkRecursion(functions);
        try l.checkGlobalAllocators(functions);
    }

    /// R3: memory reached without an allocator parameter: a global allocator
    /// (`std.heap.page_allocator`), or one made on the spot (`state.allocator()`). Only the
    /// functions that may take an allocator, and tests, may do this.
    fn checkGlobalAllocators(l: *Linter, functions: []const Function) !void {
        const tree = l.tree;
        for (1..tree.tokens.len) |index| {
            const token: Ast.TokenIndex = @intCast(index);
            if (tree.tokenTag(token) != .identifier) continue;
            if (tree.tokenTag(token - 1) != .period) continue;
            const name = tree.tokenSlice(token);
            const is_made = std.mem.eql(u8, name, "allocator") and
                l.tokenIs(token + 1, .l_paren) and l.tokenIs(token + 2, .r_paren);
            if (!is_made and !isGlobalAllocator(name)) continue;
            if (l.inTest(token)) continue;
            if (enclosingFunction(functions, token)) |function| {
                if (isAllocatorFunction(function.name)) continue;
            }
            const message = "`{s}` gets memory outside init; reserve it in an init function";
            try l.report(.R3, l.lineOf(token), message, .{name});
        }
    }

    fn isGlobalAllocator(name: []const u8) bool {
        for (global_allocators) |global| {
            if (std.mem.eql(u8, name, global)) return true;
        }
        return false;
    }

    /// The innermost function whose body holds `token`.
    fn enclosingFunction(functions: []const Function, token: Ast.TokenIndex) ?Function {
        var best: ?Function = null;
        for (functions) |function| {
            if (token < function.body_token_first or token > function.body_token_last) continue;
            if (best == null or function.body_token_first > best.?.body_token_first) {
                best = function;
            }
        }
        return best;
    }

    /// S2: the file average can pass while one function checks nothing.
    fn checkFunctionAssertions(l: *Linter, function: Function) !void {
        assert(function.body_token_first <= function.body_token_last);
        for (function.body_token_first..function.body_token_last + 1) |token| {
            const is_identifier = l.tree.tokenTag(@intCast(token)) == .identifier;
            if (is_identifier and l.isAssertCall(@intCast(token))) return;
        }
        const message = "fn {s} has no assertions; check its arguments or result";
        try l.reportSpan(.S2, function.span(), message, .{function.name});
    }

    fn collectFunctions(l: *Linter) ![]const Function {
        const tree = l.tree;
        const containers = try l.collectContainers();
        var functions: std.ArrayList(Function) = .empty;
        for (0..tree.nodes.len) |index| {
            const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
            if (tree.nodeTag(node) != .fn_decl) continue;
            const proto_node, const body = tree.nodeData(node).node_and_node;
            var buffer: [1]Ast.Node.Index = undefined;
            const proto = tree.fullFnProto(&buffer, proto_node).?;
            const name_token = proto.name_token orelse continue;
            const name = tree.tokenSlice(name_token);
            try l.checkSignature(proto, name);
            const return_type = proto.ast.return_type.unwrap();
            const returns = if (return_type) |node_type| tree.getNodeSource(node_type) else "";
            const comptime_only = std.mem.eql(u8, returns, "type") or
                std.mem.eql(u8, returns, "comptime_int");
            try functions.append(l.arena, .{
                .name = name,
                .line_first = l.lineOf(tree.firstToken(node)),
                .line_last = l.lineOf(tree.lastToken(node)),
                .body_token_first = tree.firstToken(body),
                .body_token_last = tree.lastToken(body),
                .comptime_only = comptime_only,
                .container = innermost(containers, .{
                    .first = tree.firstToken(node),
                    .last = tree.lastToken(node),
                }),
            });
        }
        return functions.items;
    }

    fn collectContainers(l: *Linter) ![]const Range {
        const tree = l.tree;
        assert(tree.tokens.len > 0);
        var containers: std.ArrayList(Range) = .empty;
        try containers.append(l.arena, .{ .first = 0, .last = @intCast(tree.tokens.len - 1) });
        for (1..tree.nodes.len) |index| {
            const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
            var buffer: [2]Ast.Node.Index = undefined;
            if (tree.fullContainerDecl(&buffer, node) == null) continue;
            try containers.append(l.arena, .{
                .first = tree.firstToken(node),
                .last = tree.lastToken(node),
            });
        }
        return containers.items;
    }

    /// The smallest container that holds `range`. Containers nest and never partly overlap.
    fn innermost(containers: []const Range, range: Range) Range {
        assert(containers.len > 0);
        var best = containers[0];
        assert(best.contains(range));
        for (containers[1..]) |container| {
            if (container.contains(range) and container.first > best.first) best = container;
        }
        return best;
    }

    /// R3 allocator parameters, R7 inferred error sets, and the S7, S9, S11 parameter advice.
    fn checkSignature(l: *Linter, proto: Ast.full.FnProto, name: []const u8) !void {
        assert(name.len > 0);
        const tree = l.tree;
        const line = l.lineOf(proto.ast.fn_token);
        if (!isAllocatorFunction(name)) {
            for (proto.ast.params) |parameter_type| {
                const first = tree.firstToken(parameter_type);
                for (first..tree.lastToken(parameter_type) + 1) |token| {
                    if (!l.tokenTextIs(@intCast(token), "Allocator")) continue;
                    const message = "fn {s} takes an Allocator but is not an init/deinit function";
                    try l.report(.R3, line, message, .{name});
                    break;
                }
            }
        }
        if (proto.visib_token != null and !std.mem.eql(u8, name, "main")) {
            if (proto.ast.return_type.unwrap()) |return_type| {
                const before = tree.firstToken(return_type) - 1;
                if (tree.tokenTag(before) == .bang) {
                    const message = "pub fn {s} infers its error set; declare error{{...}}!T";
                    try l.report(.R7, line, message, .{name});
                }
            }
        }
        try l.checkParameters(proto, name, line);
    }

    fn isAllocatorFunction(name: []const u8) bool {
        for (allocator_function_prefixes) |prefix| {
            if (std.mem.startsWith(u8, name, prefix)) return true;
        }
        return std.mem.eql(u8, name, "main");
    }

    fn checkParameters(l: *Linter, proto: Ast.full.FnProto, name: []const u8, line: u32) !void {
        assert(name.len > 0);
        const tree = l.tree;
        var iterator = proto.iterate(tree);
        var previous_type: ?[]const u8 = null;
        // `ast.params` leaves out `anytype` and `...` parameters, so bound the loop by the
        // prototype's tokens instead: each parameter takes at least one, plus one pass for the end.
        const proto_tokens = tree.lastToken(proto.ast.proto_node) - proto.ast.fn_token + 1;
        for (0..proto_tokens + 1) |_| {
            const parameter = iterator.next() orelse break;
            const is_format_args = if (parameter.name_token) |token|
                std.mem.eql(u8, tree.tokenSlice(token), "args")
            else
                false;
            if (parameter.anytype_ellipsis3) |token| {
                if (tree.tokenTag(token) == .keyword_anytype and !is_format_args) {
                    const message = "fn {s} takes `anytype`; a concrete type shows the interface";
                    try l.report(.S11, line, message, .{name});
                }
            }
            if (parameter.name_token) |token| try l.checkName(tree.tokenSlice(token), line);
            const type_text = if (parameter.type_expr) |node| tree.getNodeSource(node) else null;
            if (type_text != null and previous_type != null and isSwappable(type_text.?) and
                std.mem.eql(u8, type_text.?, previous_type.?))
            {
                const message = "fn {s}: adjacent `{s}` parameters; use an options struct";
                try l.report(.S7, line, message, .{ name, type_text.? });
            }
            previous_type = type_text;
        } else unreachable;
    }

    /// Numbers and bools: two neighbours of these can be passed in the wrong order unnoticed.
    fn isSwappable(type_text: []const u8) bool {
        assert(type_text.len > 0);
        if (std.mem.eql(u8, type_text, "bool") or std.mem.eql(u8, type_text, "usize")) return true;
        if (type_text.len < 2 or std.mem.findScalar(u8, "uif", type_text[0]) == null) {
            return false;
        }
        for (type_text[1..]) |character| {
            if (!std.ascii.isDigit(character)) return false;
        }
        return true;
    }

    /// S9: abbreviations in a declared name.
    fn checkName(l: *Linter, name: []const u8, line: u32) !void {
        var words = std.mem.splitScalar(u8, name, '_');
        // n bytes split into at most n + 1 words, plus one pass to see the end.
        for (0..name.len + 2) |_| {
            const word = words.next() orelse return;
            for (abbreviations) |abbreviation| {
                if (!std.ascii.eqlIgnoreCase(word, abbreviation)) continue;
                const message = "`{s}` abbreviates; write the word out";
                return l.report(.S9, line, message, .{name});
            }
        } else unreachable;
    }

    /// R1: builds a call graph of this file's functions and reports every function that can
    /// reach itself. Edges follow Zig's scoping: a bare call `f()` reaches functions declared in
    /// an enclosing container, and `self.f()` reaches the caller's own container.
    fn checkRecursion(l: *Linter, functions: []const Function) !void {
        const count = functions.len;
        const reaches = try l.arena.alloc(bool, count * count);
        @memset(reaches, false);

        for (functions, 0..) |caller, i| {
            assert(caller.body_token_first <= caller.body_token_last);
            if (caller.comptime_only) continue;
            for (caller.body_token_first..caller.body_token_last + 1) |token| {
                const call = l.callAt(@intCast(token)) orelse continue;
                for (functions, 0..) |callee, j| {
                    if (canReach(caller, call, callee)) reaches[i * count + j] = true;
                }
            }
        }
        // Transitive closure (Floyd-Warshall): reaches[i][j] when i can call j through others.
        for (0..count) |k| {
            for (0..count) |i| {
                if (!reaches[i * count + k]) continue;
                for (0..count) |j| {
                    if (reaches[k * count + j]) reaches[i * count + j] = true;
                }
            }
        }
        for (functions, 0..) |function, i| {
            if (!reaches[i * count + i]) continue;
            const message = "fn {s} is recursive, directly or through other functions in this file";
            try l.reportSpan(.R1, function.span(), message, .{function.name});
        }
    }

    fn canReach(caller: Function, call: Call, callee: Function) bool {
        assert(call.name.len > 0);
        if (callee.comptime_only or !std.mem.eql(u8, call.name, callee.name)) return false;
        if (call.through_self) return callee.container.first == caller.container.first;
        const call_site: Range = .{
            .first = caller.body_token_first,
            .last = caller.body_token_last,
        };
        return callee.container.contains(call_site);
    }

    fn callAt(l: *const Linter, token: Ast.TokenIndex) ?Call {
        const tree = l.tree;
        if (tree.tokenTag(token) != .identifier or !l.tokenIs(token + 1, .l_paren)) return null;
        const name = tree.tokenSlice(token);
        if (token < 2) return .{ .name = name, .through_self = false };
        switch (tree.tokenTag(token - 1)) {
            .keyword_fn => return null,
            .period => {
                const receiver = tree.tokenSlice(token - 2);
                const is_self = std.mem.eql(u8, receiver, "self") or
                    std.mem.eql(u8, receiver, "Self");
                return if (is_self) .{ .name = name, .through_self = true } else null;
            },
            else => return .{ .name = name, .through_self = false },
        }
    }

    /// R6 mutable container state, S8 `usize` fields, S10 limit names.
    fn checkContainers(l: *Linter) !void {
        const tree = l.tree;
        try l.checkMembers(tree.rootDecls());
        for (1..tree.nodes.len) |index| {
            var buffer: [2]Ast.Node.Index = undefined;
            const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
            const container = tree.fullContainerDecl(&buffer, node) orelse continue;
            try l.checkMembers(container.ast.members);
        }
    }

    fn checkMembers(l: *Linter, members: []const Ast.Node.Index) !void {
        const tree = l.tree;
        for (members) |member| {
            if (tree.fullContainerField(member)) |field| {
                const type_node = field.ast.type_expr.unwrap() orelse continue;
                if (!std.mem.eql(u8, tree.getNodeSource(type_node), "usize")) continue;
                const message = "`usize` field; use a sized integer such as u32 or u64";
                try l.report(.S8, l.lineOf(field.ast.main_token), message, .{});
                continue;
            }
            const variable = tree.fullVarDecl(member) orelse continue;
            const mut_token = variable.ast.mut_token;
            const line = l.lineOf(mut_token);
            if (tree.tokenTag(mut_token) == .keyword_var) {
                try l.report(.R6, line, "container-level `var` is mutable global state", .{});
            }
            const name = tree.tokenSlice(mut_token + 1);
            const prefixes = [_][]const u8{ "max_", "min_", "MAX_", "MIN_" };
            for (prefixes) |prefix| {
                if (!std.mem.startsWith(u8, name, prefix)) continue;
                const message = "`{s}`: put the qualifier last, as in `{s}_{s}`";
                const qualifier = prefix[0..3];
                try l.report(.S10, line, message, .{ name, name[4..], qualifier });
            }
        }
    }

    /// S9: names of every variable declaration.
    fn checkDeclarations(l: *Linter) !void {
        const tree = l.tree;
        assert(tree.nodes.len > 0);
        for (0..tree.nodes.len) |index| {
            const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
            const variable = tree.fullVarDecl(node) orelse continue;
            const mut_token = variable.ast.mut_token;
            try l.checkName(tree.tokenSlice(mut_token + 1), l.lineOf(mut_token));
        }
    }

    /// S4: three or more branches written as an `else if` chain.
    fn checkIfChains(l: *Linter) !void {
        const tree = l.tree;
        // First mark every `if` that is the `else` of another, so chains are reported once.
        const is_else_branch = try l.arena.alloc(bool, tree.nodes.len);
        @memset(is_else_branch, false);
        for (0..tree.nodes.len) |index| {
            const statement = tree.fullIf(@fromBackingInt(@intCast(index))) orelse continue;
            const else_node = statement.ast.else_expr.unwrap() orelse continue;
            if (tree.fullIf(else_node) != null) is_else_branch[@backingInt(else_node)] = true;
        }
        for (0..tree.nodes.len) |index| {
            if (is_else_branch[index]) continue;
            var node: Ast.Node.Index = @fromBackingInt(@intCast(index));
            var else_ifs: u32 = 0;
            for (0..tree.nodes.len) |_| {
                const statement = tree.fullIf(node) orelse break;
                const else_node = statement.ast.else_expr.unwrap() orelse break;
                if (tree.fullIf(else_node) == null) break;
                else_ifs += 1;
                node = else_node;
            } else unreachable;
            if (else_ifs >= 2) {
                const line = l.lineOf(tree.firstToken(@fromBackingInt(@intCast(index))));
                const message = "`else if` chain of {d}; nest the ifs or switch on one value";
                try l.report(.S4, line, message, .{else_ifs + 1});
            }
        }
    }

    /// R7 and S16–S18, from tools/errors.zig.
    fn checkErrors(l: *Linter) !void {
        const found = try errors.check(l.arena, l.tree);
        for (found) |finding| {
            const line = l.lineOf(finding.token);
            switch (finding.kind) {
                .swallowed => {
                    const message = "error switch `else => {{}}` drops every other error";
                    try l.report(.R7, line, message, .{});
                },
                .else_unreachable => if (!l.hasProof(line)) {
                    const message = "error switch `else => unreachable` needs a proof comment";
                    try l.report(.R7, line, message, .{});
                },
                .discarded => if (!l.hasComment(line)) {
                    const message = "`_ = {s}(...)` discards an error; handle it or say why not";
                    try l.report(.R7, line, message, .{finding.name});
                },
                .else_prong => {
                    const message = "`else` in an error switch; name each error, so new ones " ++
                        "can't be handled silently";
                    try l.report(.S16, line, message, .{});
                },
                .dead_error => {
                    const message = "error.{s} is declared but never returned";
                    try l.report(.S17, line, message, .{finding.name});
                },
                .missing_errdefer => {
                    const message = "this `try` can fail after `{s}` succeeded; add an errdefer";
                    try l.report(.S18, line, message, .{finding.name});
                },
            }
        }
    }

    /// R9: no pointer to pointer (`**T`, `*[*]T`) and no function pointers. Slices don't count.
    fn checkPointers(l: *Linter) !void {
        const tree = l.tree;
        for (0..tree.nodes.len) |index| {
            const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
            const outer = tree.fullPtrType(node) orelse continue;
            if (outer.size == .slice) continue;
            const child = outer.ast.child_type;
            const line = l.lineOf(outer.ast.main_token);
            if (tree.fullPtrType(child)) |inner| {
                if (inner.size != .slice) {
                    try l.report(.R9, line, "pointer to pointer; use one level", .{});
                }
            }
            switch (tree.nodeTag(child)) {
                .fn_proto_simple, .fn_proto_multi, .fn_proto_one, .fn_proto => {
                    try l.report(.R9, line, "function pointer; dispatch with a switch", .{});
                },
                else => {},
            }
        }
    }
};

fn lintForTest(arena_state: *std.heap.ArenaAllocator, source: [:0]const u8) ![]const Finding {
    return lintSource(arena_state.allocator(), source);
}

fn expectChecks(source: [:0]const u8, kind: Show, expected: []const Check) !void {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const findings = try lintForTest(&arena_state, source);

    var found: std.ArrayList(Check) = .empty;
    for (findings) |finding| {
        if (finding.check.isSuggestion() != (kind == .suggestions)) continue;
        try found.append(arena_state.allocator(), finding.check);
    }
    try std.testing.expectEqualSlices(Check, expected, found.items);
}

fn expectRules(source: [:0]const u8, expected: []const Check) !void {
    return expectChecks(source, .rules, expected);
}

fn expectSuggestions(source: [:0]const u8, expected: []const Check) !void {
    return expectChecks(source, .suggestions, expected);
}

test {
    _ = errors;
}

test "error checks become R7 violations and S16-S18 suggestions" {
    const source =
        \\//! R5 exception: fixture.
        \\fn f() void {
        \\    g() catch |err| switch (err) { error.A => {}, else => {} };
        \\    g() catch |err| switch (err) { error.A => {}, else => log(err) };
        \\}
        \\fn push(q: *Q) error{ Full, Closed }!void {
        \\    if (q.full) return error.Full;
        \\}
    ;
    try expectRules(source, &.{.R7});
    try expectSuggestions(source, &.{ .S16, .S17 });
}

test "clean code has no violations" {
    try expectRules(
        \\const assert = @import("std").debug.assert;
        \\fn add(a: u32, b: u32) u32 {
        \\    assert(a < 1000);
        \\    assert(b < 1000);
        \\    const sum = a + b;
        \\    assert(sum >= a);
        \\    return sum;
        \\}
        \\fn init(gpa: std.mem.Allocator) !void {
        \\    _ = gpa;
        \\}
    , &.{});
}

test "recursion, direct and indirect" {
    try expectRules(
        \\fn a() void { b(); }
        \\fn b() void { a(); }
        \\const S = struct { fn c(self: S) void { self.c(); } };
        \\fn d() void { other.d(); }
        \\fn List(comptime T: type) type { return struct { next: ?*List(T) }; }
        \\const V = struct { fn hint(v: V) void { polyHint(v); } };
        \\fn polyHint(v: V) void { hint(v); }
        \\fn hint(v: V) void { _ = v; }
    , &.{ .R1, .R1, .R1 });
}

test "unbounded loops, swallowed errors and unproven unreachables" {
    try expectRules(
        \\//! R5 exception: fixture.
        \\fn f() void {
        \\    while (true) {}
        \\    g() catch {};
        \\    g() catch unreachable;
        \\    // The buffer is sized at comptime, so this can't fail.
        \\    g() catch unreachable;
        \\}
    , &.{ .R2, .R7, .R7 });
}

test "allocators, globals, pointers and reflection" {
    try expectRules(
        \\fn push(gpa: std.mem.Allocator) void { _ = gpa; }
        \\fn testQueueInit(gpa: std.mem.Allocator) void { _ = gpa; }
        \\var counter: u32 = 0;
        \\const p: **u8 = undefined;
        \\const callback: *const fn () void = undefined;
        \\const names: []const []const u8 = &.{};
        \\const x = @intFromPtr(p);
        \\const info = @typeInfo(u8);
    , &.{ .R3, .R6, .R9, .R9, .R9, .R8 });
}

test "function length, assertion density and compound assertions" {
    var source: std.ArrayList(u8) = .empty;
    defer source.deinit(std.testing.allocator);
    try source.appendSlice(std.testing.allocator, "fn long() void {\n    assert(a and b);\n");
    for (0..function_lines_max) |_| try source.appendSlice(std.testing.allocator, "    f();\n");
    try source.appendSlice(std.testing.allocator, "}\n");
    try source.append(std.testing.allocator, 0);
    const text = source.items[0 .. source.items.len - 1 :0];
    try expectRules(text, &.{ .R4, .R5, .R12 });
}

test "public functions declare their error sets" {
    try expectRules(
        \\pub fn open() !void {}
        \\pub fn close() error{Closed}!void {}
        \\fn helper() !void {}
        \\pub fn main() !void {}
    , &.{.R7});
}

test "debt markers in comments, not in strings" {
    try expectRules(
        \\// TODO: handle the empty case.
        \\const markers = .{ "TODO", "FIXME" };
        \\/// FIXME: wrong for negative input.
        \\const a = 1;
    , &.{ .R20, .R20 });
}

test "exceptions waive a rule on the line, the comment above, or file-wide" {
    try expectRules(
        \\fn f() void {
        \\    // R2 exception: the event loop runs until the process exits.
        \\    while (true) {}
        \\    g() catch {}; // R7 exception: best-effort log flush.
        \\}
        \\var counter: u32 = 0;
    , &.{.R6});
    try expectRules(
        \\//! R6 exception: single-threaded test fixture.
        \\var counter: u32 = 0;
    , &.{});
}

test "an exception names exactly one rule" {
    try expectRules(
        \\fn f() void {
        \\    // R12 exception: this names R12, so it must not waive R2.
        \\    while (true) {}
        \\}
    , &.{.R2});
}

test "empty and one-line files" {
    try expectRules("", &.{});
    try expectRules("const a = 1;", &.{});
}

test "long lines" {
    const filler: [line_columns_max]u8 = @splat('x');
    try expectRules("// " ++ filler ++ "\n", &.{.R11});
}

test "suggestions: near-long functions and functions without assertions" {
    var source: std.ArrayList(u8) = .empty;
    defer source.deinit(std.testing.allocator);
    try source.appendSlice(std.testing.allocator, "//! R5 exception: fixture.\nfn f() void {\n");
    for (0..function_lines_near) |_| try source.appendSlice(std.testing.allocator, "    g();\n");
    try source.appendSlice(std.testing.allocator, "}\n");
    try source.append(std.testing.allocator, 0);
    try expectSuggestions(source.items[0 .. source.items.len - 1 :0], &.{ .S2, .S1 });
}

test "suggestions: conditions, division, options and rethrows" {
    try expectSuggestions(
        \\//! R5 exception: fixture.
        \\fn f(a: u32, b: u32) !u32 {
        \\    if (!(a >= b)) return 0;
        \\    const half = a / 2;
        \\    const ratio = 1.5 / 2.0;
        \\    std.debug.print("{d}\n", .{});
        \\    try write(file, .{});
        \\    return g() catch |err| return err;
        \\}
    , &.{ .S7, .S2, .S3, .S5, .S13, .S6, .S12 });
}

test "suggestions: else-if chains, fields, names and buffers" {
    try expectSuggestions(
        \\//! R5 exception: fixture.
        \\const Pool = struct { len: usize, count: u32 };
        \\const max_nodes = 16;
        \\fn f(idx: u32, value: anytype, x: u8, y: anytype, z: anytype) void {
        \\    if (idx == 0) {} else if (idx == 1) {} else if (idx == 2) {} else {}
        \\}
    , &.{ .S8, .S10, .S9, .S11, .S11, .S11, .S4 });
}

test "files the hook lints" {
    try std.testing.expect(isLintedFile("/p/src/root.zig"));
    try std.testing.expect(!isLintedFile("/p/build.zig"));
    try std.testing.expect(!isLintedFile("/p/.zig-cache/o/x.zig"));
    try std.testing.expect(!isLintedFile("/p/README.md"));
    try std.testing.expectEqualStrings("src/a.zig", relativeTo("/p", "/p/src/a.zig").?);
    try std.testing.expectEqual(@as(?[]const u8, null), relativeTo("/p", "/elsewhere/a.zig"));
}

test "baseline hides counts it allows and reports counts above it" {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const findings = try lintForTest(&arena_state, "var a: u32 = 0;\nvar b: u32 = 0;\n");
    const file: FileFindings = .{
        .path = "src/a.zig",
        .findings = findings,
        .parse_failed = false,
    };

    var baseline: Baseline = .empty;
    try baseline.put(arena, "R6 src/a.zig", 2);
    var output: Io.Writer.Allocating = .init(arena);
    const allowed = try renderFile(&output.writer, file, &baseline, .rules);
    try std.testing.expectEqual(@as(u32, 0), allowed.shown);

    try baseline.put(arena, "R6 src/a.zig", 1);
    const above = try renderFile(&output.writer, file, &baseline, .rules);
    try std.testing.expectEqual(@as(u32, 1), above.shown);

    try baseline.put(arena, "R6 src/a.zig", 5);
    const improved = try renderFile(&output.writer, file, &baseline, .rules);
    try std.testing.expect(improved.improved);
}

test "hunk headers give the new side's lines" {
    try std.testing.expectEqual([2]u32{ 12, 14 }, parseHunk("@@ -10,2 +12,3 @@ fn f() void {").?);
    try std.testing.expectEqual([2]u32{ 7, 7 }, parseHunk("@@ -7 +7 @@").?);
    const removal = parseHunk("@@ -5,2 +4,0 @@").?;
    try std.testing.expect(removal[1] < removal[0]);
    try std.testing.expectEqual(@as(?[2]u32, null), parseHunk("@@ nonsense"));
}

// Goal: --changed keeps findings that touch changed lines. Method: a finding on a changed line,
// one elsewhere, one whose function span covers a change, and a whole-file one.
test "only findings on changed lines are kept" {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const findings = [_]Finding{
        .{ .line = 3, .line_last = 3, .check = .R2, .message = "on a changed line" },
        .{ .line = 9, .line_last = 9, .check = .R2, .message = "elsewhere" },
        .{ .line = 1, .line_last = 20, .check = .R4, .message = "function spans the change" },
        .{ .line = 1, .line_last = 40, .whole_file = true, .check = .R5, .message = "file" },
    };
    const file: FileFindings = .{ .path = "a.zig", .findings = &findings, .parse_failed = false };
    var changed: ChangedLines = .{ .new_file = false, .ranges = .empty };
    try changed.ranges.append(arena, .{ 3, 4 });

    const kept = try keepChanged(arena, file, changed);
    try std.testing.expectEqual(@as(usize, 2), kept.findings.len);
    try std.testing.expectEqualStrings("on a changed line", kept.findings[0].message);
    try std.testing.expectEqual(Check.R4, kept.findings[1].check);

    changed.new_file = true;
    const all = try keepChanged(arena, file, changed);
    try std.testing.expectEqual(@as(usize, 4), all.findings.len);
}

test "diffs map files to changed lines" {
    var arena_state: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var changed: std.StringArrayHashMapUnmanaged(ChangedLines) = .empty;
    try parseDiff(arena,
        \\diff --git src/a.zig src/a.zig
        \\--- src/a.zig
        \\+++ src/a.zig
        \\@@ -1,0 +2,2 @@
        \\+const a = 1;
        \\+const b = 2;
        \\diff --git src/gone.zig src/gone.zig
        \\--- src/gone.zig
        \\+++ /dev/null
        \\@@ -1 +0,0 @@
    , &changed);
    try std.testing.expectEqual(@as(usize, 1), changed.count());
    const ranges = changed.get("src/a.zig").?.ranges.items;
    try std.testing.expectEqualSlices([2]u32, &.{.{ 2, 3 }}, ranges);
}

test "debt markers count only as whole words" {
    try expectRules(
        \\/// Decodes `\\uXXXX`, and reports any TODOs left by others.
        \\const a = 1;
        \\// XXX: this is a marker.
        \\const b = 2;
    , &.{.R20});
}

// Goal: assertions that can't fail are reported and don't count. Method: four kinds of
// tautology in one function, which then has no real assertion left.
test "assertions that check nothing" {
    try expectRules(
        \\fn f(n: u32, s: []const u8) void {
        \\    assert(true);
        \\    assert(n == n);
        \\    assert(n > 0 or true);
        \\    assert(s.len >= 0);
        \\    g(n);
        \\}
    , &.{ .R5, .R5, .R5, .R5, .R5 });
}

test "allocating through a global or a fresh allocator outside init" {
    try expectRules(
        \\//! R5 exception: fixture.
        \\fn grow(n: u32) ![]u8 { return std.heap.page_allocator.alloc(u8, n); }
        \\fn run(state: *State) void { use(state.arena.allocator()); }
        \\fn init(state: *State) !void { state.gpa = std.heap.page_allocator; }
        \\pub fn main() void { use(std.heap.smp_allocator); }
        \\const global = std.heap.c_allocator;
        \\test { use(std.heap.page_allocator); }
    , &.{ .R3, .R3, .R3 });
}

test "an unreachable needs a reason, not a word" {
    try expectRules(
        \\//! R5 exception: fixture.
        \\fn f() void {
        \\    // Fine.
        \\    g() catch unreachable;
        \\    g() catch unreachable; // Can't happen.
        \\    // The buffer is sized at comptime, so this can't fail.
        \\    g() catch unreachable;
        \\    g() catch unreachable; // `g` only fails on empty input, and n > 0.
        \\}
    , &.{ .R7, .R7 });
}

// Goal: test code isn't held to R5 or S2. Method: a test-only file (tests, nothing `pub`), and
// in a normal file a `test*` helper, a fuzz harness and a `Test*` struct, none asserting.
test "test helpers, harnesses and test-only files" {
    const test_only =
        \\fn expectSorted(items: []const u32) !void {
        \\    for (items[1..], 0..) |item, index| {
        \\        try expect(items[index] <= item);
        \\    }
        \\    std.debug.print("ok\n", .{});
        \\}
        \\test { try expectSorted(&.{ 1, 2 }); }
    ;
    try expectRules(test_only, &.{});
    try expectSuggestions(test_only, &.{});
    const mixed =
        \\pub fn one() u32 { return 1; }
        \\fn testHelper(a: u32) !void {
        \\    try expect(a > 0);
        \\    try expect(a < 9);
        \\    try expect(a != 3);
        \\    try expect(a != 4);
        \\}
        \\fn harness(_: void, smith: *Smith) !void {
        \\    const n = smith.value(u32);
        \\    try expect(n >= 0);
        \\    try expect(one() == 1);
        \\    try expect(n != 5);
        \\}
        \\const TestContext = struct {
        \\    fn path(c: *const TestContext) []const u8 {
        \\        const a = c.buffer;
        \\        const b = a[0..c.size];
        \\        const d = b;
        \\        return d;
        \\    }
        \\};
        \\test { try std.testing.fuzz({}, harness, .{ .corpus = &.{} }); }
    ;
    try expectRules(mixed, &.{});
    try expectSuggestions(mixed, &.{});
}

test "argument tuples aren't options" {
    try expectSuggestions(
        \\//! R5 exception: fixture.
        \\fn f() !void {
        \\    try std.testing.checkAllAllocationFailures(gpa, testInit, .{});
        \\}
    , &.{});
}

test "advice leaves out the template's tools unless they are named" {
    try std.testing.expect(showsSuggestions("src/root.zig", &.{"src"}));
    try std.testing.expect(!showsSuggestions("tools/tidy.zig", &.{ "src", "tools" }));
    try std.testing.expect(showsSuggestions("tools/tidy.zig", &.{"tools/tidy.zig"}));
}
