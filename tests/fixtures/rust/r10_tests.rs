fn ship() -> u32 {
    1
}
#[test]
fn nothing() {
    ship();
}
#[test]
fn by_a_helper() {
    outer(ship());
}
fn is_send<T: Send>() {}
#[test]
fn by_a_bound() {
    is_send::<u32>();
}
#[test]
fn by_a_question_mark() -> Result<(), Error> {
    "1".parse::<u32>()?;
    Ok(())
}
#[test]
#[should_panic]
fn by_a_panic() {
    ship();
}
#[test]
#[ignore]
fn ignored() {
    assert_eq!(ship(), 1);
}
#[test]
#[ignore = "takes an hour"]
fn ignored_with_a_reason() {
    ship();
}
#[test]
fn never_panics() {
    ship();
}
#[cfg(test)]
fn outer(value: u32) {
    inner(value);
}
#[cfg(test)]
fn inner(value: u32) {
    assert_eq!(value, 1);
}
