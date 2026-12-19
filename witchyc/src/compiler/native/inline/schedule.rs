//! Keep the early summary producers in their own phase. Within the remaining
//! group, expose dependencies before inlining is priced. No body is revisited
//! and the inline, recursion and frame limits remain authoritative.
use crate::compiler::call_graph::components;

pub(in crate::compiler::native) fn order<T>(
    count: usize,
    rest: &mut [(usize, T)],
    calls: &[(usize, usize)],
) -> usize {
    // The caller emits rest in reverse. Number nodes in that traversal
    // order so Tarjan starts with the old preference among unrelated nodes.
    let mut position = vec![usize::MAX; count];
    for (at, &(id, _)) in rest.iter().rev().enumerate() {
        position[id] = at;
    }
    let local = || calls.iter().filter_map(|&(a, b)| {
        let (a, b) = (position[a], position[b]);
        (a != usize::MAX && b != usize::MAX && a != b).then_some((a, b))
    });
    if !local().any(|(a, b)| a < b) {
        return 0;
    }
    let mut edges = vec![Vec::new(); rest.len()];
    for (a, b) in local() {
        edges[a].push(b);
    }
    // Finish order is callee first. No schedule can ready every member of
    // a recursive component. Retain its internal order deterministically.
    let groups = components(&edges);
    rest.sort_unstable_by_key(|&(id, _)| {
        let old = position[id];
        std::cmp::Reverse((groups[old], old))
    });
    rest.iter().rev().enumerate().filter(|&(i, &(id, _))| position[id] != i).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_precede_both_parents_and_cycles_keep_their_internal_order() {
        let mut rest = [(0, ()), (1, ()), (3, ()), (4, ()), (5, ()), (6, ())];
        let calls = [(6, 3), (5, 3), (3, 4), (4, 3), (4, 1), (3, 2), (1, 1)];
        assert!(order(7, &mut rest, &calls) > 0);
        assert_eq!(rest.map(|r| r.0), [0, 5, 6, 3, 4, 1]);
        let again = rest;
        assert_eq!(order(7, &mut rest, &calls), 0);
        assert_eq!(rest, again);
    }
}
