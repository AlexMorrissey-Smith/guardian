#[test]
fn passes() {
    assert_eq!(1 + 1, 2);
    assert_ne!(-(1 * 3), 2);
    assert!((1 + 1) == 2);
    assert_eq!(1 + ONE, 2);
    assert_ne!(one(), one());
}
