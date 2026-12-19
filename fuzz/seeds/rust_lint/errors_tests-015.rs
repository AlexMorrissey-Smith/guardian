impl Q { fn f(&mut self, s: &str) -> Result<(), E> {
self.items.push(parse(s)?);
 Ok(()) } }