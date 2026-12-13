//! Any text as LLVM IR, through parsing and the call-graph analysis. Nothing may panic, and
//! no more functions can be on a cycle than there are functions.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (functions, cyclic) = guardian::callgraph::shape(text);
    assert!(cyclic <= functions);
});
