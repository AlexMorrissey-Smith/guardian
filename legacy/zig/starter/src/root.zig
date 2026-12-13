//! The library. Put the project's logic here, where the tests can reach it, and follow
//! AGENTS.md. For a worked example of the rules, see zig-guardrails' src/root.zig.

const std = @import("std");
const assert = std.debug.assert;

test {
    std.testing.refAllDecls(@This());
}
