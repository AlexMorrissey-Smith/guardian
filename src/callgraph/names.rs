//! What a compiled program's symbol names say about its functions. Each language writes them its
//! own way: Zig's are the qualified names, and Rust's are mangled (`_RNv...`, `_ZN...`), so
//! they are read demangled.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use crate::registry::Language;

/// What Zig's standard library calls its panics. Every check that could fail calls one, and
/// what it needs is told separately: by then the program has already failed.
const ZIG_PANICS: [&str; 3] = ["debug.FullPanic(", "debug.panic", "debug.defaultPanic"];
/// Where Rust's standard library starts a panic, and the checks that only ever call one.
const RUST_PANICS: [&str; 9] = [
    "core::panicking::",
    "std::panicking::",
    "std::rt::begin_panic",
    "core::option::unwrap_failed",
    "core::option::expect_failed",
    "core::result::unwrap_failed",
    // Out of memory: these print and abort, or panic.
    "alloc::raw_vec::handle_error",
    "alloc::raw_vec::capacity_overflow",
    "alloc::alloc::handle_alloc_error",
];
/// In the same module as Rust's panics, but what a thread's closure and `main` run inside.
const RUST_CATCHES: [&str; 2] = ["std::panicking::catch_unwind", "std::panicking::try"];
/// Names that give up on reading a generic name's arguments: deeper than any real type.
const GENERIC_DEPTH_MAX: usize = 1_000;

/// A function's name as people write it, for messages. Rust's is demangled, without the
/// hash and the generic arguments, and `<Type as Trait>::method` is `Type::method`, so a
/// generic function's instances share one name: `demo::Visitor::visit_expr`.
pub fn shown(language: Language, name: &str) -> String {
    match language {
        Language::Zig => name.to_owned(),
        Language::Rust => short_rust_name(&format!("{:#}", rustc_demangle::demangle(name))),
    }
}

fn short_rust_name(full: &str) -> String {
    let mut text = full;
    let qualified;
    if let Some(inner) = text.strip_prefix('<')
        && let Some(close) = matching_close(inner)
    {
        let self_type = inner[..close]
            .split(" as ")
            .next()
            .unwrap_or(&inner[..close]);
        qualified = format!("{self_type}{}", &inner[close + 1..]);
        text = &qualified;
    }
    let mut short = String::with_capacity(text.len());
    let mut depth: usize = 0;
    for character in text.chars() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => short.push(character),
            _ => {}
        }
    }
    // A turbofish (`f::<T>`) leaves `f::` behind once its arguments are gone.
    short
        .replace("::::", "::")
        .trim_end_matches("::")
        .to_owned()
}

/// The index of the `>` that closes a `<` just before `text` starts, or None.
fn matching_close(text: &str) -> Option<usize> {
    let mut depth: usize = 1;
    for (index, character) in text.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        if depth > GENERIC_DEPTH_MAX {
            return None;
        }
    }
    None
}

/// True for a test, the test runner, or a test helper: a part of the qualified name is `test`,
/// or starts with `test` or `Test` (`table.test.full`, `Store.TestContext.open`, Rust's
/// `demo::tests::works` and libtest's `test::run_test`).
pub fn is_test(language: Language, name: &str) -> bool {
    let is_test_part = |part: &str| part.starts_with("test") || part.starts_with("Test");
    match language {
        Language::Zig => name.split('.').any(is_test_part),
        Language::Rust => shown(language, name).split("::").any(is_test_part),
    }
}

pub fn is_panic(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => ZIG_PANICS.iter().any(|panic| name.starts_with(panic)),
        Language::Rust => {
            let shown = shown(language, name);
            let is_any = |names: &[&str]| names.iter().any(|start| shown.starts_with(start));
            is_any(&RUST_PANICS) && !is_any(&RUST_CATCHES)
                || shown.ends_with("::precondition_check")
        }
    }
}

/// Whether a call to this function starts libtest: what makes it is the `main` that rustc writes
/// for a test program, which has the project's crate in its name.
pub fn starts_tests(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => false,
        Language::Rust => shown(language, name).starts_with("test::test_main"),
    }
}

/// Whether the standard library starts the program with this function, which calls `main`.
pub fn is_start(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => name.starts_with("start."),
        Language::Rust => shown(language, name).starts_with("std::rt::lang_start"),
    }
}

/// Whether this is what `catch_unwind` compiles to. It is one function for the whole program,
/// and calls the function that its caller gives it.
pub fn is_catch(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => false,
        Language::Rust => name == "__rust_try",
    }
}

/// Whether this is what `catch_unwind` has its caller's closure called by, which only what
/// names it can call.
pub fn is_caught(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => false,
        Language::Rust => {
            let shown = shown(language, name);
            RUST_CATCHES.iter().any(|start| shown.starts_with(start))
        }
    }
}

/// Whether the standard library starts a thread with this function.
pub fn is_thread_start(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => name.starts_with("Thread.") && name.ends_with(".entryFn"),
        Language::Rust => is_boxed_thread(language, name),
    }
}

/// Whether this is what a closure given to Rust's `spawn` is boxed in, one for each. Only the
/// function that the system starts a thread with calls it, through a pointer.
pub fn is_boxed_thread(language: Language, name: &str) -> bool {
    match language {
        Language::Zig => false,
        Language::Rust => {
            name.contains("spawn_unchecked")
                && format!("{:#}", rustc_demangle::demangle(name)).contains("{shim:vtable")
        }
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
        Language::Rust => {
            let shown = shown(language, name);
            let parts: Vec<&str> = shown.split("::").collect();
            matches!(parts[..], [_, "main"])
        }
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

    /// Rust's names read demangled and short; tests, panics and `main` are told by them.
    #[test]
    fn rust_names_are_demangled() {
        let rust = Language::Rust;
        assert_eq!(shown(rust, "_RNvCs1234_4demo4even"), "demo::even");
        assert_eq!(
            shown(rust, "_ZN4demo5other3odd17h0123456789abcdefE"),
            "demo::other::odd"
        );
        assert_eq!(
            short_rust_name("<demo::Visitor as syn::Visit>::visit_expr::<u8>"),
            "demo::Visitor::visit_expr"
        );
        assert_eq!(
            short_rust_name("alloc::vec::Vec<u8>::push"),
            "alloc::vec::Vec::push"
        );
        assert!(is_test(rust, "_ZN4demo5tests5works17h0123456789abcdefE"));
        assert!(!is_test(rust, "_ZN4demo4even17h0123456789abcdefE"));
        assert!(starts_tests(
            rust,
            "_ZN4test16test_main_static17h0123456789abcdefE"
        ));
        assert!(!starts_tests(
            rust,
            "_ZN4demo16test_main_static17h0123456789abcdefE"
        ));
        assert!(is_main(rust, "_ZN4demo4main17h0123456789abcdefE"));
        assert!(!is_main(rust, "_ZN4demo5other4main17h0123456789abcdefE"));
        assert!(is_panic(
            rust,
            "_ZN4core9panicking9panic_fmt17h0123456789abcdefE"
        ));
        assert!(!is_panic(rust, "_ZN4demo4even17h0123456789abcdefE"));
        assert_eq!(shown(Language::Zig, "a.b"), "a.b");
    }

    /// What a thread runs in is told from the panics it shares a module with.
    #[test]
    fn rust_threads_are_not_panics() {
        let rust = Language::Rust;
        let caught = "_RNvNtNtCs3_3std9panicking12catch_unwind7do_call";
        assert!(is_caught(rust, caught));
        assert!(!is_panic(rust, caught));
        let hook = "_RNvNtCs3_3std9panicking12default_hook";
        assert!(!is_caught(rust, hook));
        assert!(is_panic(rust, hook));
        assert!(is_panic(rust, "_RNvNtCs3_5alloc7raw_vec12handle_error"));
        let boxed = "_RNSNvYNCINvNtNtCs3_3std6thread9lifecycle15spawn_uncheckedNCNvCs1_4demo4main\
                     0uEs_0INtNtNtCs2_4core3ops8function6FnOnceuE9call_once6vtableCs1_4demo";
        assert!(is_thread_start(rust, boxed));
        assert!(is_boxed_thread(rust, boxed));
        let closure = "_RNCINvNtNtCs3_3std6thread9lifecycle15spawn_uncheckedNCNvCs1_4demo4main0uE0\
                       Cs1_4demo";
        assert!(!is_boxed_thread(rust, closure));
        assert!(!is_boxed_thread(Language::Zig, boxed));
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
