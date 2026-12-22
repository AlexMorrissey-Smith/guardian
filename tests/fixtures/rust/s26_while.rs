fn waits(mut at: u32, end: &u32, items: &mut Items) {
    assert!(at < end);
    assert!(end > 0);
    while at < end {
        at += 1;
    }
    while items.is_open() {
        items.step();
    }
    // Each step closes one of a fixed number of items.
    while items.is_open() {
        items.step();
    }
    assert!(items.count() < 9);
    while items.is_open() {
        items.step();
    }
    while let Some(item) = items.next() {
        item.step();
    }
    while let Some(item) = items.pop() {
        items.push(item);
    }
}
fn looks(items: &mut Items) {
    while let Some(item) = items.peek() {
        items.step(item);
    }
    while let Some(item) = items.peek() {
        items.next();
    }
    assert!(items.count() > 0);
    assert!(items.count() < 9);
}
#[cfg(test)]
mod tests {
    fn helper(items: &mut Items) {
        while items.is_open() {}
    }
}
