# Recipes for Zig projects that follow AGENTS.md. Each one wraps a `zig build` step, so the
# justfile works in any project that uses the drop-in build.zig. Run `just` to list them.

# List the recipes.
default:
    @just --list --unsorted

# Build in Debug and install to zig-out/.
build:
    zig build

# Build the release (ReleaseSafe: safety checks stay on, as R5 requires).
release:
    zig build --release

# Build and run the executable, passing any arguments through.
run *args:
    zig build run -- {{ args }}

# Everything that must pass: tests in Debug and ReleaseSafe, fmt, tidy and callgraph.
test:
    zig build test

# The project's tests in Debug only. Fast, for while you work.
unit:
    zig build unit

# Re-run the Debug tests whenever a source file changes.
watch:
    zig build unit --watch

# Format the sources in place.
fmt:
    zig build fmt

# The per-file rules (R1–R20) only.
lint:
    zig build tidy

# The rules plus the suggestions (S1–S13 and S16–S18).
advice:
    zig build tidy -- --advice

# The rules on lines changed since `base` and on new files, ignoring the baseline.
changed base="HEAD":
    zig build tidy -- --changed={{ base }}

# Record today's violation counts, so only new ones fail. For adopting the rules in old code.
baseline:
    zig build tidy -- --write-baseline

# Recursion across files, large stack arrays, and the deepest call chain.
callgraph:
    zig build callgraph

# Mutation testing: which changes to a file do the tests miss? Runs in a copy of the project;
# about 2 seconds per change, more when the tests are slow.
mutate file="src/root.zig" max="100":
    zig build mutate -- --max {{ max }} {{ file }}

# Run the fuzz tests for this many inputs.
fuzz runs="100000":
    zig build unit --fuzz={{ runs }}

# Everything before calling work done: tests, every rule on changed lines, mutation testing of
# every changed source file, and the fuzz tests. Slow. Writes zig-out/check-report.txt.
check *args:
    zig build check -- {{ args }}

# The suggestions for the code you changed: act on the cheap ones.
review: advice

# Turn on the git pre-commit hook in .githooks/: fmt and the rules on every commit.
hooks:
    git config core.hooksPath .githooks

# Delete build outputs and caches.
clean:
    rm -rf .zig-cache zig-out
