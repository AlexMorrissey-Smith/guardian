//! guardian: Power of Ten rules for Zig and Rust, checked by one analyser that runs on any source
//! tree. The binary (`main.rs`) is a thin command line over this library; the fuzz
//! targets in `fuzz/` call it directly.

pub mod agents;
pub mod approved;
pub mod audit;
pub mod base;
pub mod baseline;
pub mod callgraph;
pub mod check;
pub mod config;
pub mod finding;
pub mod fuzz;
pub mod git;
pub mod graph;
pub mod history;
pub mod hook;
pub mod init;
pub mod jobs;
pub mod languages;
pub mod lint;
pub mod mutate;
pub mod process;
pub mod progress;
pub mod project;
pub mod reach;
pub mod read;
pub mod reduce;
pub mod registry;
pub mod report;
pub mod scope;
pub mod stall;
#[cfg(test)]
mod testing;
pub mod triage;
pub mod worth;
