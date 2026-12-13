//! How many Rust files syn can't parse, under the given roots: those get only the checks every
//! language shares. A development aid, like `parse_gate` for Zig.
fn main() {
    let mut pending: Vec<std::path::PathBuf> = std::env::args().skip(1).map(Into::into).collect();
    let (mut files, mut failed) = (0, 0);
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path)
                    .expect("readable")
                    .flatten()
                    .map(|entry| entry.path()),
            );
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            files += 1;
            if let Err(error) = syn::parse_file(&text) {
                failed += 1;
                if failed <= 5 {
                    println!("{}: {error}", path.display());
                }
            }
        }
    }
    eprintln!("{files} files, {failed} syn can't parse");
}
