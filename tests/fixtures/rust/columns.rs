pub struct Queue {
    pub idx: usize,
}

impl Queue {
    pub fn push(&mut self, é: u32, b: u32) -> u32 {
        assert!(!(é == b) && b > 0);
        let a = if !(b > é) { 1 } else { 2 }; loop {}
    }
}
