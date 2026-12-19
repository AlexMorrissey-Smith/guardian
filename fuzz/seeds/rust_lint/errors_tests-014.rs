impl Q { fn f(&mut self, s: &str) -> Result<(), E> {
let x = parse(s)?;
 self.count += x;
 Ok(()) } }