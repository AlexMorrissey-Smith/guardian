//! What a compiled program's symbol names say about its functions. Each language writes them its
//! own way. Nothing compiles Rust for the call graph yet, so no name is special in it.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::registry::Language;

/// What Zig's standard library calls its panics. Every check that could fail calls one, and
/// what it needs is told separately: by then the program has already failed.
const ZIG_PANICS: [&str; 3] = ["debug.FullPanic(", "debug.panic", "debug.defaultPanic"];

/// True for a test, the test runner, or a test helper. In Zig a part of the qualified name is
/// `test`, or starts with `test` or `Test` (`table.test.full`, `Store.TestContext.open`).
pub fn is_test(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => name
            .split('.')
            .any(|part| part.starts_with("test") || part.starts_with("Test")),
        Language::Rust => false,
    }
}

pub fn is_panic(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => ZIG_PANICS.iter().any(|panic| name.starts_with(panic)),
        Language::Rust => false,
    }
}

/// Whether the standard library starts the program with this function, which calls `main`.
pub fn is_start(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => name.starts_with("start."),
        Language::Rust => false,
    }
}

/// Whether the standard library starts a thread with this function.
pub fn is_thread_start(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => name.starts_with("Thread.") && name.ends_with(".entryFn"),
        Language::Rust => false,
    }
}

/// Whether this is the name of a root file's `main`. In a test build it is a function like any
/// other.
pub fn is_main(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => {
            let parts: Vec<&str> = name.split('.').collect();
            matches!(parts[..], [_, "main"])
        }
        Language::Rust => false,
    }
}

/// Without what tells a generic function's instances apart, as Zig's `__func_750` does.
pub fn without_numbers(language: Language, text: &str) -> String {
    let marker = match language {
        Language::Zig => "__func_",
        Language::Rust => return text.to_owned(),
    };
    let mut pieces = text.split(marker);
    let mut out = pieces.next().unwrap_or("").to_owned();
    for piece in pieces {
        out.push_str(piece.trim_start_matches(|letter: char| letter.is_ascii_digit()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same generic function in two programs is one finding.
    #[test]
    fn instance_numbers_are_ignored() {
        let without = |text| without_numbers(Language::Zig, text);
        assert_eq!(without("a.b__func_12 (a.b__func_3)"), "a.b (a.b)");
        assert_eq!(without("a.b2"), "a.b2");
    }

    #[test]
    fn test_code_is_recognized_by_name() {
        let is_test = |name| is_test(Language::Zig, name);
        assert!(is_test("table.test.table: random operations"));
        assert!(is_test("tests.testOutcome"));
        assert!(is_test("Store.TestContext.open"));
        assert!(is_test("test_runner.fuzz__func_1152"));
        assert!(!is_test("Store.replay"));
        assert!(!is_test("parse.Scanner.run"));
    }
}
