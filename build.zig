//! A drop-in build.zig for Zig 0.17 projects that follow AGENTS.md. It needs no edits: it reads
//! the project name from build.zig.zon and finds the code itself.
//!
//!   src/root.zig     A library module named after the project. Optional.
//!   src/main.zig     An executable, which can `@import` the module by name. Optional.
//!   tools/*.zig      tidy, callgraph, mutate and check, when present. Optional.
//!
//! The executable is named after the project, unless build.zig.zon has an `.exe_name` field,
//! such as `.exe_name = "kv",` for a project named `kv_store`. Zig ignores fields it doesn't
//! know in build.zig.zon, so the field is safe to add.
//!
//! Steps: install (default), run, test, unit, tidy, callgraph, mutate, check. See the justfile.

const std = @import("std");
const manifest = @import("build.zig.zon");

const Project = struct {
    name: []const u8,
    exe_name: []const u8,
    target: std.Build.ResolvedTarget,
    has_library: bool,
    has_executable: bool,
};

pub fn build(b: *std.Build) void {
    // Re-run this configuration when files are added to or removed from these directories.
    b.dependOnDirectoryMetadata(b.path("."));
    if (exists(b, "src")) b.dependOnDirectoryMetadata(b.path("src"));
    if (exists(b, "tools")) b.dependOnDirectoryMetadata(b.path("tools"));

    const project: Project = .{
        .name = @tagName(manifest.name),
        .exe_name = if (@hasField(@TypeOf(manifest), "exe_name"))
            manifest.exe_name
        else
            @tagName(manifest.name),
        .target = b.standardTargetOptions(.{}),
        .has_library = exists(b, "src/root.zig"),
        .has_executable = exists(b, "src/main.zig"),
    };
    if (!project.has_library and !project.has_executable) {
        b.default_step.dependOn(&b.addFail("add src/root.zig, src/main.zig, or both").step);
        return;
    }
    // R5: ReleaseSafe is what ships, so `zig build --release` means safe.
    const optimize = b.standardOptimizeOption(.{ .preferred_optimize_mode = .safe });
    if (project.has_executable) addExecutable(b, project, optimize);
    addChecks(b, project);
}

fn exists(b: *std.Build, sub_path: []const u8) bool {
    b.root.access(b.graph.io, sub_path, .{}) catch return false;
    return true;
}

fn libraryModule(b: *std.Build, project: Project, optimize: std.lang.Optimize) *std.Build.Module {
    return b.createModule(.{
        .root_source_file = b.path("src/root.zig"),
        .target = project.target,
        .optimize = optimize,
    });
}

/// The executable's module, importing the library under the project's name when there is one.
fn executableModule(b: *std.Build, project: Project, optimize: std.lang.Optimize) *std.Build.Module {
    const module = b.createModule(.{
        .root_source_file = b.path("src/main.zig"),
        .target = project.target,
        .optimize = optimize,
    });
    if (project.has_library) module.addImport(project.name, libraryModule(b, project, optimize));
    return module;
}

fn addExecutable(b: *std.Build, project: Project, optimize: std.lang.Optimize) void {
    if (project.has_library) {
        // Lets other packages depend on this one with `b.dependency(name, ...).module(name)`.
        _ = b.addModule(project.name, .{
            .root_source_file = b.path("src/root.zig"),
            .target = project.target,
        });
    }
    const exe = b.addExecutable(.{
        .name = project.exe_name,
        .root_module = executableModule(b, project, optimize),
    });
    b.installArtifact(exe);
    const run = b.addRunArtifact(exe);
    run.step.dependOn(b.getInstallStep());
    run.addPassthruArgs();
    b.step("run", "Build and run the executable; pass arguments after --").dependOn(&run.step);
}

fn addChecks(b: *std.Build, project: Project) void {
    const test_step = b.step("test", "Tests in Debug and ReleaseSafe, then fmt, tidy, callgraph");
    const unit_step = b.step("unit", "Project tests in Debug only (fast; used by mutate)");

    // R10: every test in both safety-checked modes. ReleaseSafe is what ships.
    var debug_tests: ?*std.Build.Step.Compile = null;
    for ([_]std.lang.Optimize{ .debug, .safe }) |mode| {
        const modules = [2]?*std.Build.Module{
            if (project.has_library) libraryModule(b, project, mode) else null,
            if (project.has_executable) executableModule(b, project, mode) else null,
        };
        for (modules) |maybe_module| {
            const module = maybe_module orelse continue;
            const tests = b.addTest(.{ .root_module = module });
            const run = b.addRunArtifact(tests);
            test_step.dependOn(&run.step);
            if (mode != .debug) continue;
            unit_step.dependOn(&run.step);
            if (debug_tests == null) debug_tests = tests;
        }
        for ([_][]const u8{ "tidy", "callgraph", "mutate", "check" }) |tool| {
            const path = b.fmt("tools/{s}.zig", .{tool});
            if (!exists(b, path)) continue;
            const tests = b.addTest(.{ .root_module = b.createModule(.{
                .root_source_file = b.path(path),
                .target = b.graph.host,
                .optimize = mode,
            }) });
            test_step.dependOn(&b.addRunArtifact(tests).step);
        }
    }

    const fmt_paths: []const std.Build.LazyPath = if (exists(b, "tools"))
        &.{ b.path("src"), b.path("tools"), b.path("build.zig"), b.path("build.zig.zon") }
    else
        &.{ b.path("src"), b.path("build.zig"), b.path("build.zig.zon") };
    test_step.dependOn(&b.addFmt(.{ .paths = fmt_paths, .check = true }).step);
    b.step("fmt", "Format the sources").dependOn(&b.addFmt(.{ .paths = fmt_paths }).step);

    addTools(b, test_step, debug_tests.?);
}

/// The analysis tools from tools/, each run from the project root. See AGENTS.md section 7.
fn addTools(b: *std.Build, test_step: *std.Build.Step, debug_tests: *std.Build.Step.Compile) void {
    if (runTool(b, "tidy")) |tidy| {
        tidy.addArgs(if (exists(b, "tools")) &.{ "src", "tools" } else &.{"src"});
        tidy.addPassthruArgs(); // `zig build tidy -- --advice`, `-- --write-baseline`
        b.step("tidy", "Lint sources against AGENTS.md").dependOn(&tidy.step);
        test_step.dependOn(&tidy.step);
    }
    if (runTool(b, "callgraph")) |callgraph| {
        callgraph.addFileArg(debug_tests.getEmittedLlvmIr());
        callgraph.addDirectoryArg(b.path("src"));
        b.step("callgraph", "Find recursion and large stack arrays").dependOn(&callgraph.step);
        test_step.dependOn(&callgraph.step);
    }
    if (runTool(b, "mutate")) |mutate| {
        mutate.addPassthruArgs(); // `zig build mutate -- src/root.zig`
        b.step("mutate", "Mutation-test a file: zig build mutate -- <file>").dependOn(&mutate.step);
    }
    if (runTool(b, "check")) |check| {
        check.addPassthruArgs(); // `zig build check -- --base=<ref>`
        const description = "Everything before done: test, changed lines, mutate, fuzz";
        b.step("check", description).dependOn(&check.step);
    }
}

/// Builds `tools/<name>.zig` for the host and runs it from the project root, if it exists.
fn runTool(b: *std.Build, name: []const u8) ?*std.Build.Step.Run {
    const path = b.fmt("tools/{s}.zig", .{name});
    if (!exists(b, path)) return null;
    const exe = b.addExecutable(.{
        .name = name,
        .root_module = b.createModule(.{
            .root_source_file = b.path(path),
            .target = b.graph.host,
            .optimize = .safe,
        }),
    });
    const run = b.addRunArtifact(exe);
    run.setCwd(b.path("."));
    run.has_side_effects = true; // Rerun every time: it reads files the cache doesn't track.
    return run;
}
