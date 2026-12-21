pub fn encode(a: u32) -> u32 {
    a
}
pub fn decode(a: u32) -> u32 {
    a
}
pub fn pack_header(a: u32) -> u32 {
    a
}
pub fn unpack_header(a: u32) -> u32 {
    a
}
pub fn encoded_len(a: u32) -> u32 {
    a
}
pub fn decoded_len(a: u32) -> u32 {
    a
}
pub fn serialize<S: Serializer>(a: u32, s: S) -> u32 {
    a
}
pub fn deserialize(a: u32) -> u32 {
    a
}
pub struct Item;
impl Item {
    pub fn to_bytes(&self) -> u32 {
        1
    }
    pub fn from_bytes(_: u32) -> Item {
        Item
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn packs() {
        assert_eq!(super::unpack_header(super::pack_header(1)), 1);
        assert_eq!(super::encode(1), 1);
    }
    proptest! {
        fn items(a in any()) { from_bytes(a.to_bytes()); }
    }
}
