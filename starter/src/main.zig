//! The executable. Keep it thin: read input, call the library, report the result.

const std = @import("std");
const project = @import("PROJECT_NAME");

pub fn main(init: std.process.Init) !void {
    _ = init;
}

test {
    std.testing.refAllDecls(@This());
}
