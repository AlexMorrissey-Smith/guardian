use std::fs::{self, File};
use std::time::Instant;
use app::clock::SystemTime;
fn main() {
    let _start = Instant::now();
}
fn load(path: &str) -> Instant {
    assert!(!path.is_empty());
    assert!(path != "a");
    let _text = fs::read_to_string(path);
    let _file = File::open("/etc/hosts");
    let _other = SystemTime::now();
    let _home = std::env::var("HOME");
    Instant::now()
}
#[test]
fn reads() {
    assert!(fs::read("a").is_ok());
}
