//! The program. Follow AGENTS.md. When it grows a library worth reusing, move that code to
//! src/root.zig: build.zig then builds it as a module named after the project, which this
//! file can `@import`.

const std = @import("std");
const assert = std.debug.assert;

pub fn main(init: std.process.Init) !void {
    _ = init;
}

test {
    std.testing.refAllDecls(@This());
}
