struct Outer { inner: Inner }
struct Inner;
impl Outer { fn len(&self) -> u8 { self.inner.len() } }
impl Inner { fn len(&self) -> u8 { 0 } }