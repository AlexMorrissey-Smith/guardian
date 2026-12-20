//! `std::iter::repeat` takes one argument, so a `repeat` that takes two is another one, as from
//! `use super::*`.
pub fn pairs() -> Vec<u8> {
    repeat(b"ab", 3)
}

pub fn ones() -> impl Iterator<Item = u32> {
    repeat(1)
}
