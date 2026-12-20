//! Only std's endless iterators need a bound: `array::from_fn` makes a fixed-size array, and a
//! `repeat` from another module is that module's.
use app::fuzz::repeat;
use std::array::from_fn;

pub fn grid() -> [usize; 3] {
    from_fn(|index| index)
}

pub fn tabs(depth: usize) -> Vec<u8> {
    repeat(b"\t", depth)
}

pub fn squares() -> [usize; 4] {
    std::array::from_fn(|index| index * index)
}

pub fn endless() -> impl Iterator<Item = u32> {
    std::iter::from_fn(|| Some(1))
}
