use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) type Graph<K> = BTreeMap<K, BTreeSet<K>>;

pub(super) fn reverse<K: Ord + Clone>(graph: &Graph<K>) -> Graph<K> {
    let mut reversed: Graph<K> = graph.keys().cloned().map(|key| (key, BTreeSet::new())).collect();
    for (consumer, providers) in graph {
        for provider in providers {
            reversed.entry(provider.clone()).or_default().insert(consumer.clone());
        }
    }
    reversed
}

/// Finds a shortest path using stable neighbor order.
pub(super) fn path<K: Ord + Clone>(graph: &Graph<K>, start: &K, end: &K) -> Option<Vec<K>> {
    let mut queue = VecDeque::from([start]);
    let mut parents = BTreeMap::from([(start, None)]);
    while let Some(node) = queue.pop_front() {
        if node == end {
            let mut cursor = Some(node);
            let mut route = Vec::new();
            while let Some(step) = cursor {
                route.push(step.clone());
                cursor = parents[step];
            }
            route.reverse();
            return Some(route);
        }
        for next in graph.get(node).into_iter().flatten() {
            if let std::collections::btree_map::Entry::Vacant(slot) = parents.entry(next) {
                slot.insert(Some(node));
                queue.push_back(next);
            }
        }
    }
    None
}

/// Iterative two-pass SCC decomposition, including cyclic singleton components.
pub(super) fn cycles<K: Ord + Clone>(graph: &Graph<K>) -> Vec<BTreeSet<K>> {
    let mut visited = BTreeSet::new();
    let mut completed = Vec::with_capacity(graph.len());
    for root in graph.keys() {
        if !visited.insert(root) {
            continue;
        }
        let mut stack = vec![(root, graph[root].iter())];
        while let Some((node, adjacent)) = stack.last_mut() {
            if let Some(next) = adjacent.next() {
                if visited.insert(next) {
                    stack.push((next, graph[next].iter()));
                }
            } else {
                completed.push(*node);
                stack.pop();
            }
        }
    }
    let reversed = reverse(graph);
    visited.clear();
    let mut cycles = Vec::new();
    for root in completed.into_iter().rev() {
        if !visited.insert(root) {
            continue;
        }
        let mut component = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            component.insert(node.clone());
            for next in &reversed[node] {
                if visited.insert(next) {
                    stack.push(next);
                }
            }
        }
        if component.len() > 1 || graph[root].contains(root) {
            cycles.push(component);
        }
    }
    cycles.sort();
    cycles
}

pub(super) fn cycle_path<K: Ord + Clone>(graph: &Graph<K>, component: &BTreeSet<K>, start: &K) -> Vec<K> {
    let next = graph[start]
        .iter()
        .find(|next| component.contains(*next))
        .expect("cyclic component has an outgoing edge");
    let mut route = path(graph, next, start).expect("cyclic component has a return path");
    route.insert(0, start.clone());
    route
}

/// Providers are placed before consumers. Priority is consulted only among ready nodes.
pub(super) fn order<K: Ord + Clone>(graph: &Graph<K>, priority: impl Fn(&K) -> usize) -> Option<Vec<K>> {
    let consumers = reverse(graph);
    let mut remaining: BTreeMap<_, _> = graph.iter().map(|(key, edges)| (key, edges.len())).collect();
    let mut ready: BTreeSet<_> = remaining
        .iter()
        .filter(|(_, edges)| **edges == 0)
        .map(|(key, _)| (priority(key), *key))
        .collect();
    let mut ordered = Vec::with_capacity(graph.len());
    while let Some((_, next)) = ready.pop_first() {
        ordered.push(next.clone());
        for consumer in &consumers[next] {
            let count = remaining.get_mut(consumer).expect("graph includes all endpoints");
            *count -= 1;
            if *count == 0 {
                ready.insert((priority(consumer), consumer));
            }
        }
    }
    (ordered.len() == graph.len()).then_some(ordered)
}

/// Returns affected nodes and the next dependency on each shortest causal path.
pub(super) fn affected<K: Ord + Clone>(graph: &Graph<K>, roots: &BTreeSet<K>) -> BTreeMap<K, Option<K>> {
    let consumers = reverse(graph);
    let mut queue: VecDeque<_> = roots.iter().cloned().collect();
    let mut affected: BTreeMap<_, _> = roots.iter().cloned().map(|root| (root, None)).collect();
    while let Some(provider) = queue.pop_front() {
        for consumer in consumers.get(&provider).into_iter().flatten() {
            if let std::collections::btree_map::Entry::Vacant(slot) = affected.entry(consumer.clone()) {
                slot.insert(Some(provider.clone()));
                queue.push_back(consumer.clone());
            }
        }
    }
    affected
}
