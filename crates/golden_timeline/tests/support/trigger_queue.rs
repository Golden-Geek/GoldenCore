use super::*;

#[test]
fn overdue_cycles_remain_ordered_across_batches_and_marker_removal() {
    let [a, b, c] = [NodeId(1), NodeId(2), NodeId(3)];
    let mut queue = TriggerQueue::default();
    queue.enqueue(vec![a, b, c], 1_000);
    queue.enqueue(vec![a, b], 1);
    let mut emitted = Vec::new();
    queue.publish(|id| emitted.push(id));
    let expected: Vec<_> = [a, b, c].into_iter().cycle().take(3_002).collect();
    assert_eq!(emitted, expected[..1_024]);
    let layers = Layers {
        outputs: HashSet::from([a, c]),
        ..Default::default()
    };
    queue.retain_active(&layers);
    let mut remaining = Vec::new();
    while queue.pending() {
        queue.publish(|id| remaining.push(id));
    }
    assert_eq!(
        remaining,
        expected[1_024..]
            .iter()
            .copied()
            .filter(|&id| id != b)
            .collect::<Vec<_>>()
    );
}
