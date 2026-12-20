//! A variant named `Any` isn't `std::any::Any`.
pub enum Matching {
    All,
    Any,
}

pub fn label(matching: &Matching) -> &'static str {
    match matching {
        Matching::All => "all",
        Matching::Any => "any",
    }
}

pub fn erased(value: Box<dyn std::any::Any>) -> bool {
    value.is::<u8>()
}
