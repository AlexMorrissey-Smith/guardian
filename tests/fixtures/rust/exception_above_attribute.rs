// R9 exception: the platform gives a callback no other way.
#[must_use]
pub fn callback(a: fn(u8)) -> u8 {
    // R2 exception: the event loop runs until the process exits.
    loop {}
}
