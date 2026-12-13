//! Any text as `guardian-baseline.txt`. Nothing may panic, and an accepted baseline holds
//! only rule IDs.

#![no_main]

use guardian::registry::{Kind, id_kind};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(baseline) = guardian::baseline::parse(text) else {
        return;
    };
    for (id, path) in baseline.keys() {
        assert_eq!(id_kind(id), Some(Kind::Rule), "{id} for {path}");
        assert!(!path.is_empty());
    }
});
