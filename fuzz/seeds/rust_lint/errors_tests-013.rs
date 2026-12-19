impl Q { fn f(&mut self, s: &str) -> Result<(), E> {
self.items.push(1);
 parse(s)?;
 Ok(()) } }