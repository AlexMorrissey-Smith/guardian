# Recipes for Rust projects that follow AGENTS.md. Each one wraps cargo or a `cargo xtask`
# command, so the justfile works in any project with tools/xtask. Run `just` to list them.

# List the recipes.
default:
    @just --list --unsorted

# Build in the dev profile.
build:
    cargo build

# Build the release (release-safe: overflow checks and assertions stay on, as R5 requires).
release:
    cargo build --profile release-safe

# Build and run the executable, passing any arguments through.
run *args:
    cargo run -- {{ args }}

# Everything that must pass: fmt, Clippy, tests in dev and release-safe, and tidy.
test:
    cargo xtask test

# The project's tests in dev only. Fast, for while you work.
unit:
    cargo test

# Format the sources in place.
fmt:
    cargo fmt --all

# The rules only: Clippy's, then tidy's (R1–R20).
lint:
    cargo clippy --workspace --all-targets -- -D warnings
    cargo xtask tidy

# The rules plus the suggestions (S1–S18), from tidy and Clippy.
advice:
    cargo xtask tidy --advice

# tidy's rules on lines changed since `base` and on new files, ignoring the baseline.
changed base="HEAD":
    cargo xtask tidy --changed={{ base }}

# Record today's violation counts, so only new ones fail. For adopting the rules in old code.
baseline:
    cargo xtask tidy --write-baseline

# Mutation testing (cargo-mutants, in a copy of the project): which changes do the tests miss?
mutate file="src/lib.rs":
    cargo xtask mutate {{ file }}

# Run the fuzz tests (`#[test] fn fuzz_*`) for this many inputs each, in release-safe.
fuzz runs="100000":
    FUZZ_RUNS={{ runs }} cargo test --workspace --profile release-safe fuzz_

# Check `unsafe` code for undefined behavior. Needs nightly with Miri.
miri:
    cargo +nightly miri test

# Everything before done: tests, changed lines, mutate, fuzz. Slow. Writes target/check-report.txt.
check *args:
    cargo xtask check {{ args }}

# The suggestions for the code you changed: act on the cheap ones.
review: advice

# Turn on the git pre-commit hook in .githooks/: fmt and the rules on every commit.
hooks:
    git config core.hooksPath .githooks

# Delete build outputs.
clean:
    cargo clean
