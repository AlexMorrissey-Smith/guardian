use std::rc::Rc;

impl Grid {
    fn tick(&mut self) {
        let next = self.cells.clone();
        let name = self.name.clone();
        let shared = self.shared.clone();
        let width = self.width.clone();
        self.swap(next, name, shared, width);
    }

    fn init(&mut self) {
        self.previous = self.cells.clone();
    }
}

impl Clone for Grid {
    fn clone(&self) -> Grid {
        self.from(self.cells.clone())
    }
}

struct Grid {
    cells: Vec<u8>,
    previous: Vec<u8>,
    name: String,
    shared: Rc<u8>,
    width: u32,
}
