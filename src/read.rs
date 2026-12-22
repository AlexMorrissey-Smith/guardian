//! Reading files, and naming paths, where one answer to an error is right for every caller. Each
//! function says what becomes of the error, so that no caller drops one (R7).
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// What an earlier run of guardian's kept in `path`: nothing, before the first. One that can't be
/// read is made anew, and that is said.
pub fn kept(path: &Path) -> String {
    assert!(
        path.is_absolute(),
        "guardian runs in any folder of the project"
    );
    assert!(path.file_name().is_some(), "guardian names its files");
    std::fs::read_to_string(path).unwrap_or_else(|error| {
        if error.kind() != ErrorKind::NotFound {
            eprintln!("guardian: {}: {error}; it is made anew", path.display());
        }
        String::new()
    })
}

/// What a command wrote to `path`. A test can print any bytes, so those that aren't text are
/// replaced: one of them mustn't lose the rest.
pub fn output(path: &Path) -> Result<String, String> {
    assert!(!path.as_os_str().is_empty(), "guardian names its files");
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The same, for a report: why it can't be read stands where the output would.
pub fn log(path: &Path) -> String {
    let text = output(path).unwrap_or_else(|error| format!("guardian: {error}\n"));
    assert!(!text.contains('\0') || path.is_file(), "an error is text");
    text
}

/// What to hash of the file at `path`. One that can't be read counts by the reason, which is
/// not what an empty file counts by.
pub fn to_hash(path: &Path) -> Vec<u8> {
    assert!(!path.as_os_str().is_empty(), "a file has a name");
    std::fs::read(path).unwrap_or_else(|error| error.to_string().into_bytes())
}

/// The path as the system names it, since a temporary folder can have two names. What isn't
/// there has only the name it was given.
pub fn canonical(path: &Path) -> PathBuf {
    assert!(!path.as_os_str().is_empty(), "a path has a name");
    let real = path.canonicalize().unwrap_or_else(|error| {
        if !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) {
            eprintln!("guardian: {}: {error}", path.display());
        }
        path.to_path_buf()
    });
    assert!(real.is_absolute() || real == path, "a real path is whole");
    real
}

/// The path from `root`, or the whole of one that is elsewhere.
pub fn inside<'a>(path: &'a Path, root: &Path) -> &'a Path {
    if !path.starts_with(root) {
        return path;
    }
    let inside = path.strip_prefix(root);
    let inside = inside.expect("it was just seen to start with it");
    assert!(path.ends_with(inside), "only the start is taken off");
    assert!(inside.is_relative(), "it is from the root");
    inside
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn one_byte_that_is_not_text_does_not_lose_a_log() {
        let dir = TempDir::new("read-log");
        let path = dir.path().join("log");
        std::fs::write(&path, b"before \xff after\n").expect("written");
        assert_eq!(log(&path), "before \u{fffd} after\n");
        let missing = log(&dir.path().join("missing"));
        assert!(missing.starts_with("guardian: "), "{missing}");
        assert!(missing.contains("missing"), "{missing}");
    }

    #[test]
    fn a_file_that_is_missing_is_nothing_kept_but_not_an_empty_one() {
        let dir = TempDir::new("read-kept");
        let (empty, missing) = (dir.path().join("empty"), dir.path().join("missing"));
        std::fs::write(&empty, "").expect("written");
        assert_eq!(kept(&missing), "");
        assert_eq!(to_hash(&empty), b"");
        assert_ne!(to_hash(&missing), b"");
        assert_eq!(canonical(&missing), missing);
    }

    #[test]
    fn a_path_elsewhere_stays_whole() {
        let root = Path::new("/a/b");
        assert_eq!(inside(Path::new("/a/b/c"), root), Path::new("c"));
        assert_eq!(inside(Path::new("/a/bc"), root), Path::new("/a/bc"));
    }
}
