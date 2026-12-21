pub struct Item;
impl Item {
    pub fn encode(&self) -> u32 {
        1
    }
    pub fn decode(_: u32) -> Item {
        Item
    }
    fn pack(&self) {}
    fn unpack(&self) {}
}
pub fn compress<T: Read>(a: T) -> T {
    a
}
pub fn decompress<T: Read>(a: T) -> T {
    a
}
#[test]
fn encodes() {
    assert_eq!(Item.encode(), 1);
}
