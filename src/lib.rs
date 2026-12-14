//! guardian: Power of Ten rules for Zig, Rust and C, checked by one analyser that runs on any
//! source tree. The binary (`main.rs`) is a thin command line over this library; the fuzz
//! targets in `fuzz/` call it directly.

pub mod agents;
pub mod audit;
pub mod baseline;
pub mod callgraph;
pub mod check;
pub mod finding;
pub mod fuzz;
pub mod git;
pub mod graph;
pub mod history;
pub mod hook;
pub mod init;
pub mod languages;
pub mod lint;
pub mod mutate;
pub mod process;
pub mod project;
pub mod registry;
pub mod report;
#[cfg(test)]
mod testing;
pub mod triage;
