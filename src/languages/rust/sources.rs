//! S28: calls that read a clock, a random source or the environment, or that use files or the
//! network, by their whole path. A name is followed through the file's `use`s, so
//! `Instant::now()` counts only where `Instant` is std's or Tokio's.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

/// Clocks: the crate, the type and the function; a path can have modules between.
const CLOCKS: [(&str, &str, &str); 6] = [
    ("std", "Instant", "now"),
    ("std", "SystemTime", "now"),
    ("tokio", "Instant", "now"),
    ("chrono", "Utc", "now"),
    ("chrono", "Local", "now"),
    ("time", "OffsetDateTime", "now_utc"),
];
/// Functions of the `rand`, `fastrand`, `getrandom` and `uuid` crates with a hidden source.
const RANDOM: [(&str, &str); 9] = [
    ("rand", "random"),
    ("rand", "random_range"),
    ("rand", "random_bool"),
    ("rand", "rng"),
    ("rand", "thread_rng"),
    ("getrandom", "getrandom"),
    ("getrandom", "fill"),
    ("uuid", "new_v4"),
    ("uuid", "now_v7"),
];
/// Crates whose `fs` and `net` modules do I/O.
const IO_CRATES: [&str; 2] = ["std", "tokio"];
const FILE_TYPES: [&str; 3] = ["File", "OpenOptions", "DirBuilder"];
const SOCKET_TYPES: [&str; 6] = [
    "TcpStream",
    "TcpListener",
    "UdpSocket",
    "UnixStream",
    "UnixListener",
    "UnixDatagram",
];
/// Functions of `std::env` that only work on their arguments.
const PURE_ENVIRONMENT: [&str; 2] = ["join_paths", "split_paths"];

/// Something outside the program that a call reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    /// As a finding names it: "the clock".
    pub what: &'static str,
    /// The call's first argument says which file or address it uses.
    pub is_by_name: bool,
}

/// What a call to the function at this path reaches, or None for anything else.
pub fn reached(path: &[&str]) -> Option<Source> {
    let source = |what: &'static str, is_by_name: bool| Some(Source { what, is_by_name });
    assert!(!path.is_empty(), "a call names something");
    assert!(path.iter().all(|part| !part.is_empty()));
    let (&first, &last) = (path.first()?, path.last()?);
    let owner = path.len().checked_sub(2).map(|at| path[at])?;
    let is_clock = CLOCKS
        .iter()
        .any(|&(origin, kind, name)| first == origin && owner == kind && last == name);
    if is_clock {
        return source("the clock", false);
    }
    let is_random = first == "fastrand" || RANDOM.contains(&(first, last));
    if is_random {
        return source("a random source", false);
    }
    let is_function = last.starts_with(char::is_lowercase);
    if !is_function || !IO_CRATES.contains(&first) {
        return None;
    }
    match path[1] {
        "env" if owner == "env" && !PURE_ENVIRONMENT.contains(&last) => {
            source("the environment", false)
        }
        "fs" if owner == "fs" || FILE_TYPES.contains(&owner) => source("the file system", true),
        "net" | "os" if SOCKET_TYPES.contains(&owner) => source("the network", true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_say_what_they_reach() {
        let what = |path: &str| {
            let parts: Vec<&str> = path.split("::").collect();
            reached(&parts).map(|source| source.what)
        };
        assert_eq!(what("std::time::Instant::now"), Some("the clock"));
        assert_eq!(what("chrono::Utc::now"), Some("the clock"));
        assert_eq!(what("rand::random"), Some("a random source"));
        assert_eq!(what("uuid::Uuid::new_v4"), Some("a random source"));
        assert_eq!(what("std::env::var"), Some("the environment"));
        assert_eq!(what("std::fs::read"), Some("the file system"));
        assert_eq!(what("tokio::fs::File::open"), Some("the file system"));
        assert_eq!(what("std::net::TcpStream::connect"), Some("the network"));
        for harmless in [
            "now",
            "Instant::now",
            "app::Instant::now",
            "std::Instant::later",
            "std::Other::now",
            "std::time::Duration::from_secs",
            "std::env::join_paths",
            "std::fs::Permissions::from_mode",
            "std::net::Ipv4Addr::new",
            "app::fs::read",
            "rand::SeedableRng::seed_from_u64",
        ] {
            assert_eq!(what(harmless), None, "{harmless}");
        }
    }
}
