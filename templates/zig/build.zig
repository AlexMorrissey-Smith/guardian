//! A drop-in build.zig for Zig 0.17 projects that follow guardian's rules (AGENTS.md). It
//! needs no edits: it reads the project name from build.zig.zon and finds the code itself.
//!
//!   src/root.zig     A library module named after the project. Optional.
//!   src/main.zig     An executable, which can `@import` the module by name. Optional.
//!
//! The executable is named after the project, unless build.zig.zon has an `.exe_name` field,
//! such as `.exe_name = "kv",` for a project named `kv_store`. Zig ignores fields it doesn't
//! know in build.zig.zon, so the field is safe to add.
//!
//! Steps: install (default), run, test (Debug and ReleaseSafe, and fmt), unit (Debug only),
//! fmt. The checks themselves are `guardian check`; nothing of guardian's lives here.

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
    addTests(b, project);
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

/// R10: every test in both safety-checked modes, since ReleaseSafe is what ships.
fn addTests(b: *std.Build, project: Project) void {
    const test_step = b.step("test", "Tests in Debug and ReleaseSafe, then zig fmt --check");
    const unit_step = b.step("unit", "Tests in Debug only: the fast loop while you work");
    for ([_]std.lang.Optimize{ .debug, .safe }) |mode| {
        const modules = [2]?*std.Build.Module{
            if (project.has_library) libraryModule(b, project, mode) else null,
            if (project.has_executable) executableModule(b, project, mode) else null,
        };
        for (modules) |maybe_module| {
            const module = maybe_module orelse continue;
            const run = b.addRunArtifact(b.addTest(.{ .root_module = module }));
            test_step.dependOn(&run.step);
            if (mode == .debug) unit_step.dependOn(&run.step);
        }
    }
    const fmt_paths: []const std.Build.LazyPath = &.{
        b.path("src"), b.path("build.zig"), b.path("build.zig.zon"),
    };
    test_step.dependOn(&b.addFmt(.{ .paths = fmt_paths, .check = true }).step);
    b.step("fmt", "Format the sources").dependOn(&b.addFmt(.{ .paths = fmt_paths }).step);
}
