//! Directed graphs as adjacency lists: which nodes lie on cycles, for recursion, and the
//! strongly connected components in callee-first order, for stack-depth estimates.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

/// The strongly connected components, by Tarjan's algorithm, written with an explicit stack
/// so it doesn't recurse itself. Linear in nodes and edges. A component comes out after
/// every component it has an edge to: callees before their callers.
pub fn components(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNVISITED: usize = usize::MAX;
    let count = edges.len();
    let mut order = vec![UNVISITED; count];
    let mut low = vec![0; count];
    let mut on_stack = vec![false; count];
    let mut stack: Vec<usize> = Vec::with_capacity(count);
    let mut found = Vec::new();
    let mut next = 0;
    for root in 0..count {
        if order[root] != UNVISITED {
            continue;
        }
        // Each entry is a node and how many of its edges are done.
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        order[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&(node, done)) = work.last() {
            if let Some(&target) = edges[node].get(done) {
                work.last_mut()
                    .expect("the loop just read the last entry")
                    .1 += 1;
                if order[target] == UNVISITED {
                    order[target] = next;
                    low[target] = next;
                    next += 1;
                    stack.push(target);
                    on_stack[target] = true;
                    work.push((target, 0));
                } else if on_stack[target] {
                    low[node] = low[node].min(order[target]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let mut component = Vec::new();
                for _ in 0..count {
                    let member = stack.pop().expect("a component's members are on the stack");
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                found.push(component);
            }
        }
    }
    assert_eq!(stack.len(), 0, "every member left the stack in a component");
    found
}

/// A component is a cycle when it has two or more members, or one that calls itself.
pub fn is_cycle(edges: &[Vec<usize>], component: &[usize]) -> bool {
    match component {
        [only] => edges[*only].contains(only),
        _ => component.len() > 1,
    }
}

/// Which nodes lie on a cycle.
pub fn in_cycles(edges: &[Vec<usize>]) -> Vec<bool> {
    let mut cyclic = vec![false; edges.len()];
    for component in components(edges) {
        if is_cycle(edges, &component) {
            for member in component {
                cyclic[member] = true;
            }
        }
    }
    cyclic
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cycles of every shape are found, and nothing else.
    #[test]
    fn in_cycles_finds_exactly_the_cycles() {
        assert_eq!(in_cycles(&[]), Vec::<bool>::new());
        assert_eq!(in_cycles(&[vec![0]]), [true]);
        assert_eq!(in_cycles(&[vec![1], vec![0], vec![]]), [true, true, false]);
        assert_eq!(
            in_cycles(&[vec![1], vec![2], vec![]]),
            [false, false, false]
        );
        // 0 -> 1 -> 2 -> 1, and 3 -> 0.
        assert_eq!(
            in_cycles(&[vec![1], vec![2], vec![1], vec![0]]),
            [false, true, true, false]
        );
    }

    /// Components come out callees first: every edge points to the same component or an
    /// earlier one.
    #[test]
    fn components_come_out_callees_first() {
        let edges = vec![vec![1, 3], vec![2], vec![1], vec![], vec![0]];
        let found = components(&edges);
        let mut position = vec![0; edges.len()];
        for (index, component) in found.iter().enumerate() {
            for &member in component {
                position[member] = index;
            }
        }
        for (from, targets) in edges.iter().enumerate() {
            for &to in targets {
                assert!(position[to] <= position[from], "{from} -> {to}");
            }
        }
        assert_eq!(found.iter().map(Vec::len).sum::<usize>(), edges.len());
    }
}
