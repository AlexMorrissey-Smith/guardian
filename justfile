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

# Mutation testing: which changes to a file do the tests miss? Needs cargo-mutants.
mutate file="src/lib.rs":
    cargo xtask mutate {{ file }}

# Check `unsafe` code for undefined behavior. Needs nightly with Miri.
miri:
    cargo +nightly miri test

# What to run before handing work back: every check, the changed lines, then the suggestions.
check: test changed advice

# Delete build outputs.
clean:
    cargo clean
