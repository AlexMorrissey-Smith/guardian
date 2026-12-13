enum ParseError { Empty, TooLong { length: u32 } }
fn parse(n: u32) -> Result<(), ParseError> {
if n == 0 { return Err(ParseError::Empty); }
Err(ParseError::TooLong { length: n }) }