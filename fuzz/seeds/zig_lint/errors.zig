//! Error-handling checks for R7 ("handle every error"), run as part of `tidy`. Each finding is
//! about one file's syntax tree; tidy turns findings into R7 violations or S16–S18 suggestions.
//!
//!   swallowed           An error switch's `else` prong does nothing (`else => {}`). R7.
//!   else_unreachable    An error switch's `else => unreachable`; tidy wants a proof comment. R7.
//!   discarded           `_ = f()` where f, in this file, returns an error union; tidy wants a
//!                       comment saying why the error doesn't matter. R7.
//!   else_prong          An error switch handles some errors with `else`, so an error added to
//!                       the set later is handled there silently. S16.
//!   dead_error          A function declares an error it can never return, so callers handle an
//!                       error that can't happen. S17.
//!   missing_errdefer    A `try` that can fail after an earlier `try` acquired something (an
//!                       allocation, an open, an init), with no `errdefer` or `defer` between.
//!                       S18.
//!
//! Each check sees one file. A call into another file is opaque, so the checks are cautious:
//! `dead_error` skips any function whose errors might come from a call.
//!
//! R3 exception: part of tidy, a short-lived developer tool; it allocates per file and exits.
//! R5 exception: most functions here are small token predicates; the tests below pin each check.

const std = @import("std");
const Ast = std.zig.Ast;
const assert = std.debug.assert;

pub const Kind = enum {
    swallowed,
    else_unreachable,
    discarded,
    else_prong,
    dead_error,
    missing_errdefer,
};

pub const Finding = struct {
    kind: Kind,
    /// The token the finding points at.
    token: Ast.TokenIndex,
    /// A name for the message: the error, the callee, or the acquiring call.
    name: []const u8,
};

/// Callee names that acquire something a later failure must release.
const acquiring_prefixes = [_][]const u8{ "alloc", "create", "dupe", "open" };
/// `init*` calls acquire only when they are given an allocator, named like one of these.
const allocator_names = [_][]const u8{ "gpa", "allocator" };

const Function = struct {
    name: []const u8,
    returns_error: bool,
    /// Returns `void` or `E!void`: a call to it hands nothing back that could need releasing.
    returns_void: bool,
    error_set: ?[2]Ast.TokenIndex,
    body: [2]Ast.TokenIndex,
};

pub fn check(arena: std.mem.Allocator, tree: *const Ast) error{OutOfMemory}![]const Finding {
    var findings: std.ArrayList(Finding) = .empty;
    const functions = try collectFunctions(arena, tree);
    for (0..tree.nodes.len) |index| {
        const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
        const statement = tree.fullSwitch(node) orelse continue;
        try checkErrorSwitch(arena, tree, statement, &findings);
    }
    for (functions) |function| {
        if (std.mem.startsWith(u8, function.name, "test")) continue;
        try checkDeadErrors(arena, tree, function, &findings);
        try checkErrdefer(arena, tree, function, functions, &findings);
    }
    try checkDiscarded(arena, tree, functions, &findings);
    return findings.items;
}

fn collectFunctions(arena: std.mem.Allocator, tree: *const Ast) ![]const Function {
    var functions: std.ArrayList(Function) = .empty;
    for (0..tree.nodes.len) |index| {
        const node: Ast.Node.Index = @fromBackingInt(@intCast(index));
        if (tree.nodeTag(node) != .fn_decl) continue;
        const proto_node, const body = tree.nodeData(node).node_and_node;
        var buffer: [1]Ast.Node.Index = undefined;
        const proto = tree.fullFnProto(&buffer, proto_node).?;
        const name_token = proto.name_token orelse continue;
        const return_type = proto.ast.return_type.unwrap() orelse continue;
        const before = tree.firstToken(return_type) - 1;
        const last = tree.lastToken(return_type);
        try functions.append(arena, .{
            .name = tree.tokenSlice(name_token),
            .returns_error = tree.tokenTag(before) == .bang or
                tree.nodeTag(return_type) == .error_union,
            .returns_void = std.mem.eql(u8, tree.tokenSlice(last), "void"),
            .error_set = explicitErrorSet(tree, return_type),
            .body = .{ tree.firstToken(body), tree.lastToken(body) },
        });
    }
    return functions.items;
}

/// The `{` and `}` tokens of a return type written as `error{...}!T`.
fn explicitErrorSet(tree: *const Ast, return_type: Ast.Node.Index) ?[2]Ast.TokenIndex {
    if (tree.nodeTag(return_type) != .error_union) return null;
    const error_set, _ = tree.nodeData(return_type).node_and_node;
    if (tree.nodeTag(error_set) != .error_set_decl) return null;
    const last = tree.lastToken(error_set);
    assert(tree.tokenTag(last) == .r_brace);
    return .{ tree.firstToken(error_set) + 1, last };
}

/// An error switch is `catch |e| switch (e)` or `else |e| switch (e)`: its condition is the
/// error just captured.
fn isErrorSwitch(tree: *const Ast, statement: Ast.full.Switch) bool {
    const switch_token = statement.ast.switch_token;
    if (switch_token < 4 or tree.nodeTag(statement.ast.condition) != .identifier) return false;
    const condition = tree.tokenSlice(tree.firstToken(statement.ast.condition));
    const captured = tree.tokenSlice(switch_token - 2);
    const capture_closed = tree.tokenTag(switch_token - 1) == .pipe and
        tree.tokenTag(switch_token - 3) == .pipe;
    const after = tree.tokenTag(switch_token - 4);
    return capture_closed and (after == .keyword_catch or after == .keyword_else) and
        std.mem.eql(u8, condition, captured);
}

fn checkErrorSwitch(
    arena: std.mem.Allocator,
    tree: *const Ast,
    statement: Ast.full.Switch,
    findings: *std.ArrayList(Finding),
) !void {
    if (!isErrorSwitch(tree, statement)) return;
    for (statement.ast.cases) |case_node| {
        const case = tree.fullSwitchCase(case_node).?;
        if (case.ast.values.len > 0) continue; // Only the `else` prong.
        const body = std.mem.trim(u8, tree.getNodeSource(case.ast.target_expr), " \n");
        const token = case.ast.arrow_token - 1;
        assert(tree.tokenTag(token) == .keyword_else);
        if (std.mem.eql(u8, body, "{}")) {
            try findings.append(arena, .{ .kind = .swallowed, .token = token, .name = "" });
        } else if (std.mem.eql(u8, body, "unreachable")) {
            try findings.append(arena, .{ .kind = .else_unreachable, .token = token, .name = "" });
        } else if (!propagates(tree, case)) {
            try findings.append(arena, .{ .kind = .else_prong, .token = token, .name = "" });
        }
    }
}

/// True for `else => |e| return e`, which passes every other error up unchanged.
fn propagates(tree: *const Ast, case: Ast.full.SwitchCase) bool {
    const payload = case.payload_token orelse return false;
    const body = std.mem.trim(u8, tree.getNodeSource(case.ast.target_expr), " \n");
    const prefix = "return ";
    if (!std.mem.startsWith(u8, body, prefix)) return false;
    return std.mem.eql(u8, body[prefix.len..], tree.tokenSlice(payload));
}

/// S17: errors in `error{...}!T` that the body never names. Skipped when a call's error could
/// pass through: a `try`, a `catch` or any `return` of a call.
fn checkDeadErrors(
    arena: std.mem.Allocator,
    tree: *const Ast,
    function: Function,
    findings: *std.ArrayList(Finding),
) !void {
    const set = function.error_set orelse return;
    for (function.body[0]..function.body[1] + 1) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        switch (tree.tokenTag(token)) {
            .keyword_try, .keyword_catch => return,
            .keyword_return => if (returnsCall(tree, token)) return,
            else => {},
        }
    }
    for (set[0]..set[1]) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        if (tree.tokenTag(token) != .identifier) continue;
        const name = tree.tokenSlice(token);
        if (namesError(tree, function.body, name)) continue;
        try findings.append(arena, .{ .kind = .dead_error, .token = token, .name = name });
    }
}

/// True when the `return` at `token` returns something containing a call, `f(...)`.
fn returnsCall(tree: *const Ast, token: Ast.TokenIndex) bool {
    assert(tree.tokenTag(token) == .keyword_return);
    for (token + 1..tree.tokens.len) |index| {
        switch (tree.tokenTag(@intCast(index))) {
            .semicolon, .r_brace => return false,
            .l_paren => return tree.tokenTag(@intCast(index - 1)) == .identifier,
            else => {},
        }
    }
    return false;
}

fn namesError(tree: *const Ast, body: [2]Ast.TokenIndex, name: []const u8) bool {
    for (body[0]..body[1] -| 1) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        const is_error = tree.tokenTag(token) == .keyword_error and
            tree.tokenTag(token + 1) == .period and
            std.mem.eql(u8, tree.tokenSlice(token + 2), name);
        if (is_error) return true;
    }
    return false;
}

/// S18: after a `try` that acquires something, a later `try` needs an `errdefer` (or a
/// `defer`) in between, or the acquisition leaks when that later `try` fails.
fn checkErrdefer(
    arena: std.mem.Allocator,
    tree: *const Ast,
    function: Function,
    functions: []const Function,
    findings: *std.ArrayList(Finding),
) !void {
    var acquired: ?[]const u8 = null;
    // An acquisition stops mattering when the block it happened in closes.
    var depth: u32 = 0;
    var acquired_depth: u32 = 0;
    for (function.body[0]..function.body[1] + 1) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        switch (tree.tokenTag(token)) {
            .l_brace => depth += 1,
            .r_brace => {
                if (acquired != null and depth == acquired_depth) acquired = null;
                depth -|= 1;
            },
            .keyword_errdefer, .keyword_defer => acquired = null,
            .keyword_try => {
                if (acquired) |name| {
                    try findings.append(arena, .{
                        .kind = .missing_errdefer,
                        .token = token,
                        .name = name,
                    });
                }
                acquired = acquiringCall(tree, token);
                // A function in this file that returns `void` gives nothing back to release,
                // whatever its name (`createLog` makes a file and closes it).
                if (acquired) |name| {
                    if (returnsVoid(functions, name)) acquired = null;
                }
                acquired_depth = depth;
            },
            else => {},
        }
    }
}

fn returnsVoid(functions: []const Function, name: []const u8) bool {
    for (functions) |function| {
        if (std.mem.eql(u8, function.name, name)) return function.returns_void;
    }
    return false;
}

/// The callee of `try x.alloc(...)`-like expressions that acquire a resource, or null. Arena
/// allocations don't count: the arena frees them all at once.
fn acquiringCall(tree: *const Ast, try_token: Ast.TokenIndex) ?[]const u8 {
    assert(tree.tokenTag(try_token) == .keyword_try);
    for (try_token + 1..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        switch (tree.tokenTag(token)) {
            .identifier, .period => if (isArena(tree, token)) return null,
            .l_paren => {
                if (argumentsMention(tree, token, &.{"arena"})) return null;
                const callee = tree.tokenSlice(token - 1);
                // `allocator()` hands out an allocator; it acquires nothing.
                if (std.mem.eql(u8, callee, "allocator")) return null;
                for (acquiring_prefixes) |prefix| {
                    if (std.mem.startsWith(u8, callee, prefix)) return callee;
                }
                const takes_allocator = argumentsMention(tree, token, &allocator_names);
                if (std.mem.startsWith(u8, callee, "init") and takes_allocator) return callee;
                return null;
            },
            else => return null,
        }
    }
    return null;
}

fn isArena(tree: *const Ast, token: Ast.TokenIndex) bool {
    if (tree.tokenTag(token) != .identifier) return false;
    return std.mem.find(u8, tree.tokenSlice(token), "arena") != null;
}

/// True when an identifier in the arguments of the call whose `(` is at `open` contains one
/// of `names`.
fn argumentsMention(tree: *const Ast, open: Ast.TokenIndex, names: []const []const u8) bool {
    assert(tree.tokenTag(open) == .l_paren);
    var depth: u32 = 0;
    for (open..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        switch (tree.tokenTag(token)) {
            .l_paren => depth += 1,
            .r_paren => {
                depth -= 1;
                if (depth == 0) return false;
            },
            .identifier => for (names) |name| {
                if (std.mem.find(u8, tree.tokenSlice(token), name) != null) return true;
            },
            else => {},
        }
    }
    return false;
}

/// R7: `_ = f(...)` where `f` is a function in this file that can return an error.
fn checkDiscarded(
    arena: std.mem.Allocator,
    tree: *const Ast,
    functions: []const Function,
    findings: *std.ArrayList(Finding),
) !void {
    if (tree.tokens.len < 4) return;
    for (0..tree.tokens.len - 3) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        const is_discard = tree.tokenTag(token) == .identifier and
            std.mem.eql(u8, tree.tokenSlice(token), "_") and
            tree.tokenTag(token + 1) == .equal;
        if (!is_discard) continue;
        const callee = discardedCallee(tree, token + 2) orelse continue;
        for (functions) |function| {
            if (!function.returns_error or !std.mem.eql(u8, function.name, callee)) continue;
            try findings.append(arena, .{ .kind = .discarded, .token = token, .name = callee });
            break;
        }
    }
}

/// The function called by `f(...)` or `a.b.f(...)` starting at `start`, or null.
fn discardedCallee(tree: *const Ast, start: Ast.TokenIndex) ?[]const u8 {
    for (start..tree.tokens.len) |index| {
        const token: Ast.TokenIndex = @intCast(index);
        switch (tree.tokenTag(token)) {
            .identifier, .period => {},
            .l_paren => return if (token > start) tree.tokenSlice(token - 1) else null,
            else => return null,
        }
    }
    return null;
}

fn kindsOf(source: [:0]const u8) ![]const Kind {
    const arena = std.testing.allocator;
    var tree = try Ast.parse(arena, source, .{ .mode = .zig, .recover = false });
    defer tree.deinit(arena);
    var arena_state: std.heap.ArenaAllocator = .init(arena);
    defer arena_state.deinit();
    const findings = try check(arena_state.allocator(), &tree);
    const kinds = try arena.alloc(Kind, findings.len);
    for (findings, kinds) |finding, *kind| kind.* = finding.kind;
    return kinds;
}

fn expectKinds(source: [:0]const u8, expected: []const Kind) !void {
    const kinds = try kindsOf(source);
    defer std.testing.allocator.free(kinds);
    try std.testing.expectEqualSlices(Kind, expected, kinds);
}

test "error switches: swallowing, unreachable, else prongs and propagation" {
    try expectKinds(
        \\fn f() void {
        \\    g() catch |err| switch (err) { error.A => {}, else => {} };
        \\    g() catch |err| switch (err) { error.A => {}, else => unreachable };
        \\    g() catch |err| switch (err) { error.A => {}, else => log(err) };
        \\    g() catch |err| switch (err) { error.A => {}, else => |e| return e };
        \\    g() catch |err| switch (err) { error.A, error.B => {} };
        \\    switch (mode) { .a => {}, else => {} }
        \\}
    , &.{ .swallowed, .else_unreachable, .else_prong });
}

test "declared errors that can never be returned" {
    try expectKinds(
        \\fn push(q: *Q) error{ QueueFull, Closed }!void {
        \\    if (q.full) return error.QueueFull;
        \\}
        \\fn read(q: *Q) error{ Empty, Closed }!u8 {
        \\    return q.next();
        \\}
        \\fn decode(b: []const u8) error{Truncated}!u8 {
        \\    const x = try parse(b);
        \\    return x;
        \\}
    , &.{.dead_error});
}

test "a try after an acquisition needs an errdefer" {
    try expectKinds(
        \\fn initBad(gpa: Allocator) !Pool {
        \\    const nodes = try gpa.alloc(Node, 8);
        \\    const free = try gpa.alloc(u16, 8);
        \\    return .{ .nodes = nodes, .free = free };
        \\}
        \\fn initGood(gpa: Allocator) !Pool {
        \\    const nodes = try gpa.alloc(Node, 8);
        \\    errdefer gpa.free(nodes);
        \\    const free = try gpa.alloc(u16, 8);
        \\    return .{ .nodes = nodes, .free = free };
        \\}
        \\fn initStream(header: H) !Frame {
        \\    const frame = try Frame.init(header);
        \\    try frame.check();
        \\    return frame;
        \\}
        \\fn branches(gpa: Allocator, small: bool) !void {
        \\    if (small) {
        \\        const a = try gpa.alloc(u8, 1);
        \\        gpa.free(a);
        \\    } else {
        \\        try other();
        \\    }
        \\}
        \\fn build(arena: Allocator) ![]u8 {
        \\    const a = try arena.alloc(u8, 1);
        \\    const b = try std.fmt.allocPrint(arena, "{d}", .{a.len});
        \\    return b;
        \\}
        \\fn testHelper(gpa: Allocator) !void {
        \\    const a = try gpa.alloc(u8, 1);
        \\    const b = try gpa.alloc(u8, 1);
        \\}
        \\fn createLog(dir: Dir) error{Full}!void {
        \\    if (dir.full) return error.Full;
        \\}
        \\fn openLog(dir: Dir) !File {
        \\    try createLog(dir);
        \\    return try dir.openFile("log");
        \\}
    , &.{.missing_errdefer});
}

test "discarding an error from a function in the same file" {
    try expectKinds(
        \\fn flush() error{Full}!void {
        \\    return error.Full;
        \\}
        \\fn size() u32 {
        \\    return 1;
        \\}
        \\fn f(w: *W) void {
        \\    _ = flush();
        \\    _ = size();
        \\    _ = w.flush();
        \\}
    , &.{ .discarded, .discarded });
}
