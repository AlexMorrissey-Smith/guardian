/// A `Node` in a list; `Self::next` names the next one by index.
struct Node { next: Option<u16>, label: &'static str }

const NAME: Node = Node { next: None, label: "Node" };
