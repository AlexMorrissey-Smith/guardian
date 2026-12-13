//! Any text as `git diff -U0` output. Nothing may panic, and every changed range must be
//! 1-based and in order.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(changed) = guardian::git::parse_diff(text) else {
        return;
    };
    for (path, lines) in &changed {
        for &(first, last) in &lines.ranges {
            assert!(first <= last, "{path}: {first}..{last}");
            assert!(first >= 1 || last == 0, "{path}: {first}..{last}");
        }
    }
});
