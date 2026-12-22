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
pub fn outer(value: u32) {
    inner(value);
}
#[cfg(test)]
fn inner(value: u32) {
    assert_eq!(value, 1);
}
fn run<T>(value: T) {
    drop(value);
}
#[test]
fn by_a_generic_that_checks_nothing() {
    run(ship());
}
fn takes_send<T: Send>(_: T) {}
#[test]
fn by_a_bound_on_a_value() {
    takes_send(ship());
}
struct Rig;
#[cfg(test)]
impl Rig {
    pub fn settle(&self) {
        assert_eq!(ship(), 1);
    }
}
#[test]
fn by_a_method_for_tests() {
    Rig.settle();
}
#[cfg(test)]
mod tests {
    pub struct Bench;
    impl Bench {
        pub fn measure(&self) {
            assert_eq!(super::ship(), 1);
        }
    }
    #[test]
    fn by_a_method_in_a_test_module() {
        Bench.measure();
    }
}
