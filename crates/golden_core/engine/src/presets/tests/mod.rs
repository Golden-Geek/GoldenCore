use std::collections::BTreeMap;
use std::time::Instant;

use uuid::Uuid;

use crate::{
    node::{NodeId, NodeUuid},
    parameter::{NodeReference, ParamValue},
};

use super::{PresetEntry, PresetStateKey, PresetStates, PresetTarget};

mod allocations;
mod project;
mod providers;

#[test]
fn stored_pages_seek_across_boundaries_and_accept_a_removed_cursor() {
    let mut store = PresetStates::default();
    let member = key(0).member;
    let mut keys = (0..700)
        .map(|index| {
            let mut key = key(index);
            key.member = member;
            key
        })
        .collect::<Vec<_>>();
    keys.push(key(900));
    for (index, key) in keys.iter().enumerate() {
        store
            .insert(key.clone(), PresetEntry::local(ParamValue::Int(index as i32)))
            .unwrap();
    }

    assert_eq!(store.member_entries(member).count(), 700);
    assert_eq!(
        store.page(Some(&keys[254]), 4).map(|(key, _)| key).collect::<Vec<_>>(),
        vec![&keys[255], &keys[256], &keys[257], &keys[258],]
    );
    assert!(store.remove(&keys[255]).is_some());
    assert_eq!(
        store.page(Some(&keys[255]), 2).map(|(key, _)| key).collect::<Vec<_>>(),
        vec![&keys[256], &keys[257]]
    );
    assert_eq!(store.member_entries(member).count(), 699);
    assert_eq!(
        store.page(Some(&keys[699]), 3).map(|(key, _)| key).collect::<Vec<_>>(),
        vec![&keys[700]]
    );
    assert_eq!(store.page(None, 0).count(), 0);
}

fn key(index: u64) -> PresetStateKey {
    PresetStateKey {
        member: NodeUuid(Uuid::from_u128(u128::from(index) + 1)),
        target: PresetTarget {
            node: NodeUuid(Uuid::from_u128((1 << 64) | u128::from(index))),
            aspect: None,
        },
    }
}

#[test]
fn pages_follow_stable_keys_through_splits_removals_and_snapshots() {
    let mut store = PresetStates::default();
    let mut expected = BTreeMap::new();
    for index in (0..4096).map(|index| (index * 3571) % 4096) {
        let entry = PresetEntry::local(ParamValue::Int(index as i32));
        assert_eq!(store.insert(key(index), entry.clone()).unwrap(), None);
        expected.insert(key(index), entry);
    }
    let captured = store.clone();
    for index in 0..4000 {
        assert_eq!(store.remove(&key(index)), expected.remove(&key(index)));
    }
    for index in 0..512 {
        assert_eq!(store.insert(key(index), PresetEntry::Excluded).unwrap(), None);
        expected.insert(key(index), PresetEntry::Excluded);
    }
    assert_eq!(store.len(), expected.len());
    assert!(store.iter().eq(expected.iter()));
    assert_eq!(captured.len(), 4096);
    for index in 0..4096 {
        assert_eq!(
            captured.get(&key(index)),
            Some(&PresetEntry::local(ParamValue::Int(index as i32)))
        );
    }

    // Saving a logically identical store produces the same stream regardless of its edit history.
    let serialized = serde_json::to_string(&store).unwrap();
    let restored: PresetStates = serde_json::from_str(&serialized).unwrap();
    assert_eq!(store, restored);
    assert_eq!(serialized, serde_json::to_string(&restored).unwrap());
}

#[test]
fn persistence_distinguishes_members_targets_and_local_states() {
    let mut store = PresetStates::default();
    let direct = key(1);
    let mut other_member = direct.clone();
    other_member.member = key(2).member;
    let mut named = other_member.clone();
    named.target.aspect = Some("ordering".into());
    let float = PresetEntry::local(ParamValue::Float(0.625));
    let order = PresetEntry::pinned(ParamValue::Int(4));
    store.insert(direct.clone(), float.clone()).unwrap();
    store.insert(other_member.clone(), PresetEntry::Excluded).unwrap();
    store.insert(named.clone(), order.clone()).unwrap();

    let document = serde_json::to_string(&store).unwrap();
    let restored: PresetStates = serde_json::from_str(&document).unwrap();
    assert_eq!(restored.get(&direct), Some(&float));
    assert_eq!(restored.get(&other_member), Some(&PresetEntry::Excluded));
    assert_eq!(restored.get(&named), Some(&order));
    assert_eq!(restored.get(&key(3)), None);

    let duplicate = serde_json::to_string(&[(&named, &order), (&named, &order)]).unwrap();
    assert!(serde_json::from_str::<PresetStates>(&duplicate).is_err());
    assert!(
        store
            .insert(key(3), PresetEntry::local(ParamValue::Float(f64::NAN)))
            .is_err()
    );
    assert_eq!(store, restored);
}

#[test]
fn references_keep_persisted_hints_without_runtime_ids() {
    let mut store = PresetStates::default();
    let mut reference = NodeReference::with_cached_id(key(1).target.node, Some(NodeId(42)));
    reference.set_cached_name(Some("Original Source".into()));
    store
        .insert(key(1), PresetEntry::local(ParamValue::Reference(reference.clone())))
        .unwrap();
    let snapshot = store.clone();
    reference.set_cached_name(Some("Renamed Source".into()));
    store
        .insert(key(1), PresetEntry::local(ParamValue::Reference(reference)))
        .unwrap();
    assert_ne!(store, snapshot);

    let encoded = serde_json::to_string(&store).unwrap();
    let restored: PresetStates = serde_json::from_str(&encoded).unwrap();
    assert_eq!(store, restored);
    let Some(ParamValue::Reference(reference)) = store
        .get(&key(1))
        .and_then(PresetEntry::value)
        .map(super::PresetValue::value)
    else {
        panic!("missing stored reference")
    };
    assert_eq!(reference.cached_name(), Some("Renamed Source"));
    assert_eq!(reference.cached_id(), None);
}

#[test]
fn finite_numeric_bits_survive_a_round_trip() {
    let mut store = PresetStates::default();
    let smallest = f64::from_bits(1);
    let value = ParamValue::Vec3(8.971135692166839e-150, smallest, f64::MAX);
    store.insert(key(1), PresetEntry::local(value.clone())).unwrap();
    let encoded = serde_json::to_string(&store).unwrap();
    let restored: PresetStates = serde_json::from_str(&encoded).unwrap();
    assert_eq!(restored.get(&key(1)), Some(&PresetEntry::local(value)));
}

#[test]
#[ignore = "million-state storage measurement"]
fn million_typed_states_round_trip() {
    const PRESET_COUNT: u64 = 100;
    const MEMBER_COUNT: u64 = 10_000;

    let start = Instant::now();
    let presets: Vec<_> = (0..PRESET_COUNT)
        .map(|preset| {
            let mut store = PresetStates::default();
            for index in 0..MEMBER_COUNT {
                let entry = PresetEntry::local(ParamValue::Float(value(preset, index)));
                store.insert(key(index), entry).unwrap();
            }
            store
        })
        .collect();
    let build = start.elapsed();

    let start = Instant::now();
    let encoded = serde_json::to_vec(&presets).unwrap();
    let save = start.elapsed();
    drop(presets);

    let start = Instant::now();
    let restored: Vec<PresetStates> = serde_json::from_slice(&encoded).unwrap();
    let load = start.elapsed();
    assert_eq!(restored.len(), PRESET_COUNT as usize);
    for (preset, store) in restored.iter().enumerate() {
        assert_eq!(store.len(), MEMBER_COUNT as usize);
        for (index, (stored_key, entry)) in store.iter().enumerate() {
            assert_eq!(*stored_key, key(index as u64));
            assert_eq!(
                *entry,
                PresetEntry::local(ParamValue::Float(value(preset as u64, index as u64)))
            );
        }
    }
    println!(
        "{} states, {} JSON bytes, build {build:?}, save {save:?}, load {load:?}",
        PRESET_COUNT * MEMBER_COUNT,
        encoded.len()
    );

    fn value(preset: u64, member: u64) -> f64 {
        (preset * MEMBER_COUNT + member) as f64 / 256.0
    }
}
