use std::collections::{BTreeSet, HashMap, HashSet};

use super::{PresetAction, PresetActionKey, PresetActionTime};

/// Validates the complete action set and orders dependencies within each scheduling point.
pub(super) fn order_actions(actions: Vec<PresetAction>) -> Result<Vec<PresetAction>, String> {
    let mut keys = HashMap::with_capacity(actions.len());
    let mut times = Vec::with_capacity(actions.len());
    for (index, action) in actions.iter().enumerate() {
        if action.key.name.trim().is_empty() {
            return Err("preset action names must be nonempty".into());
        }
        if keys.insert(&action.key, index).is_some() {
            return Err(format!("duplicate preset action {:?}", action.key));
        }
        times.push(
            time_order(action.time)
                .ok_or_else(|| format!("preset action {:?} has an invalid elapsed fraction", action.key))?,
        );
    }

    let mut remaining = vec![0; actions.len()];
    let mut followers = vec![Vec::new(); actions.len()];
    for (index, action) in actions.iter().enumerate() {
        let mut unique = HashSet::new();
        for key in &action.after {
            let Some(&dependency) = keys.get(key) else {
                return Err(action_error(
                    &action.key,
                    key,
                    "depends on an action absent from this recall",
                ));
            };
            if !available_before(times[dependency], times[index]) {
                return Err(action_error(
                    &action.key,
                    key,
                    "depends on a later or conditional action",
                ));
            }
            if unique.insert(dependency) {
                followers[dependency].push(index);
                remaining[index] += 1;
            }
        }
    }

    let mut ready = BTreeSet::new();
    for (index, required) in remaining.iter().enumerate() {
        if *required == 0 {
            ready.insert((times[index], index));
        }
    }
    let mut schedule = Vec::with_capacity(actions.len());
    while let Some((_, index)) = ready.pop_first() {
        schedule.push(index);
        for &follower in &followers[index] {
            remaining[follower] -= 1;
            if remaining[follower] == 0 {
                ready.insert((times[follower], follower));
            }
        }
    }
    if schedule.len() != actions.len() {
        let blocked = remaining
            .iter()
            .position(|&required| required != 0)
            .expect("a cycle blocks an action");
        return Err(format!(
            "preset action dependency cycle blocks {:?}",
            actions[blocked].key
        ));
    }
    let mut actions: Vec<_> = actions.into_iter().map(Some).collect();
    Ok(schedule
        .into_iter()
        .map(|index| actions[index].take().expect("unique action order"))
        .collect())
}

type TimeOrder = (u8, u64);

fn time_order(time: PresetActionTime) -> Option<TimeOrder> {
    Some(match time {
        PresetActionTime::Start => (0, 0),
        PresetActionTime::At(0.0) => (1, 0),
        PresetActionTime::During => (2, 0),
        PresetActionTime::At(fraction) if (0.0..=1.0).contains(&fraction) => (3, fraction.to_bits()),
        PresetActionTime::At(_) => return None,
        PresetActionTime::Complete => (4, 0),
        PresetActionTime::Interrupted => (5, 0),
    })
}

fn available_before(prerequisite: TimeOrder, action: TimeOrder) -> bool {
    // Interruption can happen before the first tick. Start, At(0) and other
    // interruption actions are the only guaranteed dependencies in that case.
    if action.0 == 5 {
        return matches!(prerequisite.0, 0 | 1 | 5);
    }
    prerequisite <= action
}

fn action_error(action: &PresetActionKey, dependency: &PresetActionKey, message: &str) -> String {
    format!("preset action {action:?} {message} {dependency:?}")
}
