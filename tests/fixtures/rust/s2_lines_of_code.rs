#[bench]
fn speed(bencher: &mut Bencher) {
    let mut grid = Grid::new();

    bencher.iter(|| {
        grid.tick();
    });
}

fn mostly_comments(a: u8) -> u8 {
    // One.
    // Two.

    // Three.
    a + 1
}

fn mostly_code(a: u8) -> u8 {
    let b = a + 1;
    let c = b + 1;
    let d = c + 1;
    b + c + d
}
