enum ParseError { Empty }
fn f(e: ParseError) { match e { ParseError::Empty => {} } }