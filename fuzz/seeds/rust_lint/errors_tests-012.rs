impl Q { fn f(&mut self, s: &str) -> Result<(), E> {
self.count += 1;
 let x = parse(s)?;
 Ok(()) } }