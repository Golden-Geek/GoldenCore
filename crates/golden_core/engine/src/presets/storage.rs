use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use serde::de::{Error, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::node::NodeUuid;

use super::PresetValue;

const PAGE_CAPACITY: usize = 256;
const NODE_ENABLED: &str = "node-enabled";

/// Persistent address of a parameter or a named aspect of a provider node.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PresetTarget {
    /// Persistent identity of the affected node.
    pub node: NodeUuid,
    /// Stable provider-defined aspect. A bare address identifies the parameter itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect: Option<Arc<str>>,
}

impl PresetTarget {
    /// Persistent address for the built-in enabled state of an ordinary node.
    pub fn node_enablement(node: NodeUuid) -> Self {
        Self {
            node,
            aspect: Some(NODE_ENABLED.into()),
        }
    }

    /// Whether this address represents the built-in enabled state of an ordinary node.
    pub fn is_node_enablement(&self) -> bool {
        self.aspect.as_deref() == Some(NODE_ENABLED)
    }
}

/// One local target within a preset, scoped to the membership that supplied it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PresetStateKey {
    /// Persistent identity of the membership.
    pub member: NodeUuid,
    /// Stable identity of the captured target.
    pub target: PresetTarget,
}

/// An authored entry. An absent entry inherits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresetEntry {
    /// Use the stored value.
    Local(PresetValue),
    /// Keep the stored value even when it matches the inherited value.
    Pinned(PresetValue),
    /// Block inheritance and leave this target alone.
    Excluded,
}

impl PresetEntry {
    /// Creates a local entry from typed state.
    pub fn local(value: impl Into<PresetValue>) -> Self {
        Self::Local(value.into())
    }

    /// Creates a pinned entry from typed state.
    pub fn pinned(value: impl Into<PresetValue>) -> Self {
        Self::Pinned(value.into())
    }

    /// Returns a typed local or pinned value, if this entry supplies one.
    pub fn value(&self) -> Option<&PresetValue> {
        match self {
            Self::Local(value) | Self::Pinned(value) => Some(value),
            Self::Excluded => None,
        }
    }

    fn value_mut(&mut self) -> Option<&mut PresetValue> {
        match self {
            Self::Local(value) | Self::Pinned(value) => Some(value),
            Self::Excluded => None,
        }
    }
}

type Record = (PresetStateKey, PresetEntry);
type Page = Arc<Vec<Record>>;
type PageIndex = BTreeMap<Option<PresetStateKey>, Page>;

/// Sparse, ordered typed storage for one preset.
///
/// Clones share pages for history and save captures. An edit copies the page index and the
/// affected page only when shared. Entries retain their stable keys across page splits and
/// storage round trips. Persistence streams typed records and carries no page metadata.
#[derive(Clone, Debug, Default)]
pub struct PresetStates {
    // Each index key is an inclusive lower bound. None sorts before every real key and lets the
    // first page grow in either direction. A bound may outlive removal of its matching record.
    pages: Arc<PageIndex>,
    len: usize,
}

impl PresetStates {
    /// Visits the old and new keys in changed pages. Keys relocated by a page
    /// split can occur on both sides and cancel when applying index deltas.
    pub(super) fn visit_changed_pages<'a>(
        &'a self,
        previous: &'a Self,
        mut visit: impl FnMut(&'a PresetStateKey, isize),
    ) {
        if Arc::ptr_eq(&previous.pages, &self.pages) {
            return;
        }
        let mut old = previous.pages.iter().peekable();
        let mut new = self.pages.iter().peekable();
        loop {
            use std::cmp::Ordering::*;
            let (before, after) = match (old.peek(), new.peek()) {
                (Some((before, _)), Some((after, _))) => match before.cmp(after) {
                    Less => (old.next(), None),
                    Equal => (old.next(), new.next()),
                    Greater => (None, new.next()),
                },
                (Some(_), None) => (old.next(), None),
                (None, Some(_)) => (None, new.next()),
                (None, None) => return,
            };
            if matches!((before, after), (Some((_, before)), Some((_, after))) if Arc::ptr_eq(before, after)) {
                continue;
            }
            if let Some((_, page)) = before {
                for (key, _) in page.iter() {
                    visit(key, -1);
                }
            }
            if let Some((_, page)) = after {
                for (key, _) in page.iter() {
                    visit(key, 1);
                }
            }
        }
    }

    /// Number of stored entries, including exclusions.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are any local entries.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns an exact local entry.
    pub fn get(&self, key: &PresetStateKey) -> Option<&PresetEntry> {
        let (_, page) = self.page_for(key)?;
        let index = find_in_page(page, key).ok()?;
        Some(&page[index].1)
    }

    /// Sets a local entry and returns the previous entry, if present.
    pub fn insert(&mut self, key: PresetStateKey, mut entry: PresetEntry) -> Result<Option<PresetEntry>, &'static str> {
        validate_record(&key, &entry)?;
        if let Some(value) = entry.value_mut() {
            value.clear_runtime_caches();
        }
        Ok(self.insert_record(key, entry))
    }

    /// Removes a local entry, restoring inheritance for this key.
    pub fn remove(&mut self, key: &PresetStateKey) -> Option<PresetEntry> {
        let (bound, page) = self.page_for(key)?;
        let index = find_in_page(page, key).ok()?;
        let bound = bound.clone();
        let last = page.len() == 1;
        let pages = Arc::make_mut(&mut self.pages);
        let removed = if last {
            let page = pages.remove(&bound).expect("located page");
            Arc::unwrap_or_clone(page).pop().expect("single record").1
        } else {
            Arc::make_mut(pages.get_mut(&bound).expect("located page"))
                .remove(index)
                .1
        };
        self.len -= 1;
        Some(removed)
    }

    /// Iterates local entries in canonical key order.
    pub fn iter(&self) -> impl Iterator<Item = (&PresetStateKey, &PresetEntry)> {
        self.pages
            .values()
            .flat_map(|page| page.iter().map(|(key, entry)| (key, entry)))
    }

    /// Reads a bounded page in key order. The cursor is exclusive and remains
    /// usable after removal of its entry.
    pub fn page<'a>(
        &'a self,
        after: Option<&PresetStateKey>,
        limit: usize,
    ) -> impl Iterator<Item = (&'a PresetStateKey, &'a PresetEntry)> + use<'a> {
        self.iter_after(after).take(limit)
    }

    pub(super) fn member_entries(&self, member: NodeUuid) -> impl Iterator<Item = (&PresetStateKey, &PresetEntry)> {
        let start = PresetStateKey {
            member,
            target: PresetTarget {
                node: NodeUuid::nil(),
                aspect: None,
            },
        };
        self.iter_after(Some(&start))
            .take_while(move |(key, _)| key.member == member)
    }

    fn iter_after<'a>(
        &'a self,
        after: Option<&PresetStateKey>,
    ) -> impl Iterator<Item = (&'a PresetStateKey, &'a PresetEntry)> + use<'a> {
        let (bound, skip) = match after {
            Some(key) => match self.page_for(key) {
                Some((bound, page)) => (
                    bound.clone(),
                    find_in_page(page, key).map_or_else(|index| index, |index| index + 1),
                ),
                None => (Some(key.clone()), 0),
            },
            None => (None, 0),
        };
        self.pages
            .range(bound..)
            .enumerate()
            .flat_map(move |(index, (_, page))| page.iter().skip(if index == 0 { skip } else { 0 }))
            .map(|(key, entry)| (key, entry))
    }

    pub(crate) fn visit_referenced_uuids(&self, mut visit: impl FnMut(NodeUuid)) {
        for (key, entry) in self.iter() {
            visit(key.member);
            visit(key.target.node);
            if let Some(value) = entry.value() {
                value.visit_uuids(&mut visit);
            }
        }
    }

    pub(super) fn remap(&mut self, uuids: &HashMap<NodeUuid, NodeUuid>) {
        let mut affected = false;
        self.visit_referenced_uuids(|uuid| affected |= uuids.contains_key(&uuid));
        if !affected {
            return;
        }
        let mut remapped = Self::default();
        for (key, entry) in self.iter() {
            let mut key = key.clone();
            if let Some(uuid) = uuids.get(&key.member) {
                key.member = *uuid;
            }
            if let Some(uuid) = uuids.get(&key.target.node) {
                key.target.node = *uuid;
            }
            let mut entry = entry.clone();
            if let Some(value) = entry.value_mut() {
                value.remap(uuids);
            }
            remapped.insert_record(key, entry);
        }
        *self = remapped;
    }

    fn page_for(&self, key: &PresetStateKey) -> Option<(&Option<PresetStateKey>, &Page)> {
        self.pages.range(..=Some(key.clone())).next_back()
    }

    fn insert_record(&mut self, key: PresetStateKey, entry: PresetEntry) -> Option<PresetEntry> {
        let bound = self.page_for(&key).map(|(bound, _)| bound.clone()).unwrap_or_default();
        let pages = Arc::make_mut(&mut self.pages);
        let page = pages.entry(bound).or_default();
        let index = match find_in_page(page, &key) {
            Ok(index) => return Some(std::mem::replace(&mut Arc::make_mut(page)[index].1, entry)),
            Err(index) => index,
        };
        if page.len() == PAGE_CAPACITY {
            if index == PAGE_CAPACITY {
                pages.insert(Some(key.clone()), Arc::new(vec![(key, entry)]));
            } else {
                let page = Arc::make_mut(page);
                let split = PAGE_CAPACITY / 2;
                let mut right = page.split_off(split);
                if index < split {
                    page.insert(index, (key, entry));
                } else {
                    right.insert(index - split, (key, entry));
                }
                pages.insert(Some(right[0].0.clone()), Arc::new(right));
            }
        } else {
            Arc::make_mut(page).insert(index, (key, entry));
        }
        self.len += 1;
        None
    }
}

fn find_in_page(page: &[Record], key: &PresetStateKey) -> Result<usize, usize> {
    page.binary_search_by(|(candidate, _)| candidate.cmp(key))
}

pub(super) fn validate_record(key: &PresetStateKey, entry: &PresetEntry) -> Result<(), &'static str> {
    if key.member.is_nil() || key.target.node.is_nil() {
        return Err("preset state requires a membership and target UUID");
    }
    if key
        .target
        .aspect
        .as_ref()
        .is_some_and(|aspect| aspect.trim().is_empty())
    {
        return Err("a provider target aspect cannot be empty");
    }
    if entry.value().is_some_and(|value| !value.values_are_finite()) {
        return Err("preset values must use finite numbers");
    }
    Ok(())
}

impl PartialEq for PresetStates {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        }
        if Arc::ptr_eq(&self.pages, &other.pages) {
            return true;
        }
        if self.pages.len() == other.pages.len() && self.pages.keys().eq(other.pages.keys()) {
            return self
                .pages
                .values()
                .zip(other.pages.values())
                .all(|(left, right)| Arc::ptr_eq(left, right) || left == right);
        }
        self.iter().eq(other.iter())
    }
}

impl Serialize for PresetStates {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for PresetStates {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StatesVisitor;

        impl<'de> Visitor<'de> for StatesVisitor {
            type Value = PresetStates;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a sequence of distinct typed preset states")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
                let mut states = PresetStates::default();
                while let Some((key, entry)) = sequence.next_element::<Record>()? {
                    if states.insert(key, entry).map_err(A::Error::custom)?.is_some() {
                        return Err(A::Error::custom("duplicate preset state key"));
                    }
                }
                Ok(states)
            }
        }

        deserializer.deserialize_seq(StatesVisitor)
    }
}
