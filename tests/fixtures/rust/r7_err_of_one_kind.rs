//! An empty arm for one kind of error passes over that kind on purpose; one for any error
//! drops it.
fn wait(heard: &Receiver) {
    match heard.recv_timeout(LIMIT) {
        Ok(chunk) => keep(chunk),
        Err(RecvTimeoutError::Timeout) => {}
        Err(error) => {}
    }
}
