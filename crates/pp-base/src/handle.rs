//! Strongly-typed generational handles and ABA-safe slot-map storage.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;

use crate::error::{EngineError, EngineResult};

/// First valid generation counter assigned to live slots.
pub(crate) const INITIAL_GENERATION: u32 = 1;

/// Advances a slot generation counter, returning `None` when the counter is
/// exhausted so the slot can be permanently retired to prevent ABA aliasing.
#[inline]
pub(crate) const fn next_generation(current: u32) -> Option<u32> {
    current.checked_add(1)
}

/// Strongly-typed, copyable generational handle referencing an entry of type `T`.
///
/// Uses `PhantomData<fn() -> T>` so `Handle<T>` implements `Send`, `Sync`, `Copy`,
/// `Eq`, `Hash`, and `Debug` regardless of the traits implemented by `T`.
pub struct Handle<T> {
    index: u32,
    generation: u32,
    _marker: PhantomData<fn() -> T>,
}

impl<T> Handle<T> {
    /// Creates a new handle from a slot index and generation counter.
    #[inline]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self {
            index,
            generation,
            _marker: PhantomData,
        }
    }

    /// Returns the slot index component of this handle.
    #[inline]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Returns the generation counter component of this handle.
    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }
}

impl<T> Clone for Handle<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Handle<T> {}

impl<T> PartialEq for Handle<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}

impl<T> Eq for Handle<T> {}

impl<T> Hash for Handle<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.index.hash(state);
        self.generation.hash(state);
    }
}

impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("index", &self.index)
            .field("generation", &self.generation)
            .finish()
    }
}

enum SlotState<T> {
    Occupied(T),
    Vacant { next_free: Option<u32> },
    Retired,
}

struct Slot<T> {
    generation: u32,
    state: SlotState<T>,
}

/// Safe generational arena mapping [`Handle<T>`] keys to owned values of type `T`.
///
/// Removing an entry bumps its slot generation. If a slot's generation reaches
/// `u32::MAX`, the slot is permanently retired instead of being recycled,
/// guaranteeing ABA safety without `unsafe` code.
pub struct SlotMap<T> {
    slots: Vec<Slot<T>>,
    free_head: Option<u32>,
    len: usize,
}

impl<T> SlotMap<T> {
    /// Creates an empty slot map.
    #[inline]
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_head: None,
            len: 0,
        }
    }

    /// Creates an empty slot map with pre-allocated slot capacity.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: Vec::with_capacity(capacity),
            free_head: None,
            len: 0,
        }
    }

    /// Inserts a value and returns its unique generational handle.
    ///
    /// Returns [`EngineError::OutOfCapacity`] if the backing slot index exceeds `u32::MAX`.
    pub fn insert(&mut self, value: T) -> EngineResult<Handle<T>> {
        if let Some(index) = self.free_head {
            let slot = self
                .slots
                .get_mut(index as usize)
                .ok_or_else(|| EngineError::Internal("corrupt slot map free list".to_owned()))?;
            let next_free = match slot.state {
                SlotState::Vacant { next_free } => next_free,
                SlotState::Occupied(_) | SlotState::Retired => {
                    return Err(EngineError::Internal(
                        "slot map free list pointed to non-vacant slot".to_owned(),
                    ));
                }
            };
            slot.state = SlotState::Occupied(value);
            self.free_head = next_free;
            self.len += 1;
            return Ok(Handle::new(index, slot.generation));
        }

        let index = u32::try_from(self.slots.len()).map_err(|_| {
            EngineError::OutOfCapacity("slot map exceeded u32 index range".to_owned())
        })?;
        self.slots.push(Slot {
            generation: INITIAL_GENERATION,
            state: SlotState::Occupied(value),
        });
        self.len += 1;
        Ok(Handle::new(index, INITIAL_GENERATION))
    }

    /// Returns a shared reference to the value referenced by `handle`, if still live.
    #[inline]
    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        let slot = self.slots.get(handle.index as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        match &slot.state {
            SlotState::Occupied(value) => Some(value),
            SlotState::Vacant { .. } | SlotState::Retired => None,
        }
    }

    /// Returns a mutable reference to the value referenced by `handle`, if still live.
    #[inline]
    pub fn get_mut(&mut self, handle: Handle<T>) -> Option<&mut T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        match &mut slot.state {
            SlotState::Occupied(value) => Some(value),
            SlotState::Vacant { .. } | SlotState::Retired => None,
        }
    }

    /// Removes and returns the value referenced by `handle`, invalidating the handle.
    pub fn remove(&mut self, handle: Handle<T>) -> Option<T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        if !matches!(slot.state, SlotState::Occupied(_)) {
            return None;
        }

        let (next_state, next_free_head) = match next_generation(slot.generation) {
            Some(next_gen) => {
                slot.generation = next_gen;
                (
                    SlotState::Vacant {
                        next_free: self.free_head,
                    },
                    Some(handle.index),
                )
            }
            None => (SlotState::Retired, self.free_head),
        };

        let previous = std::mem::replace(&mut slot.state, next_state);
        self.free_head = next_free_head;
        self.len -= 1;

        match previous {
            SlotState::Occupied(value) => Some(value),
            SlotState::Vacant { .. } | SlotState::Retired => None,
        }
    }

    /// Returns `true` if `handle` currently resolves to a live value.
    #[inline]
    pub fn contains(&self, handle: Handle<T>) -> bool {
        self.get(handle).is_some()
    }

    /// Returns the number of live entries stored in the map.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the map contains no live entries.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the allocated slot capacity of the backing vector.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    /// Removes all live entries and invalidates all previously issued handles.
    pub fn clear(&mut self) {
        self.free_head = None;
        self.len = 0;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let Ok(index) = u32::try_from(idx) else {
                slot.state = SlotState::Retired;
                continue;
            };
            match &slot.state {
                SlotState::Occupied(_) => match next_generation(slot.generation) {
                    Some(next_gen) => {
                        slot.generation = next_gen;
                        slot.state = SlotState::Vacant {
                            next_free: self.free_head,
                        };
                        self.free_head = Some(index);
                    }
                    None => {
                        slot.state = SlotState::Retired;
                    }
                },
                SlotState::Vacant { .. } => {
                    slot.state = SlotState::Vacant {
                        next_free: self.free_head,
                    };
                    self.free_head = Some(index);
                }
                SlotState::Retired => {}
            }
        }
    }

    /// Iterates over all live `(Handle<T>, &T)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (Handle<T>, &T)> {
        self.slots.iter().enumerate().filter_map(|(idx, slot)| {
            let index = u32::try_from(idx).ok()?;
            match &slot.state {
                SlotState::Occupied(value) => Some((Handle::new(index, slot.generation), value)),
                SlotState::Vacant { .. } | SlotState::Retired => None,
            }
        })
    }

    /// Iterates over all live `(Handle<T>, &mut T)` pairs.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Handle<T>, &mut T)> {
        self.slots.iter_mut().enumerate().filter_map(|(idx, slot)| {
            let index = u32::try_from(idx).ok()?;
            match &mut slot.state {
                SlotState::Occupied(value) => Some((Handle::new(index, slot.generation), value)),
                SlotState::Vacant { .. } | SlotState::Retired => None,
            }
        })
    }
}

impl<T> Default for SlotMap<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::HashMap;

    #[test]
    fn handle_round_trips_and_is_independent_of_marker_traits() {
        struct NonCopyEntity;
        let h: Handle<NonCopyEntity> = Handle::new(7, 3);
        let h2 = h;
        assert_eq!(h, h2);
        assert_eq!(h.index(), 7);
        assert_eq!(h.generation(), 3);
    }

    #[test]
    fn slot_map_rejects_stale_handles_after_reuse() {
        let mut map = SlotMap::new();
        let h1 = map.insert("alpha").unwrap();
        assert_eq!(map.remove(h1), Some("alpha"));
        assert!(!map.contains(h1));
        assert_eq!(map.get(h1), None);
        assert_eq!(map.remove(h1), None);

        let h2 = map.insert("beta").unwrap();
        assert_eq!(h1.index(), h2.index());
        assert_ne!(h1.generation(), h2.generation());
        assert_eq!(map.get(h1), None);
        assert_eq!(map.get_mut(h1), None);
        assert_eq!(map.remove(h1), None);
        assert_eq!(map.get(h2), Some(&"beta"));
    }

    #[test]
    fn slot_map_clear_invalidates_existing_handles() {
        let mut map = SlotMap::new();
        let h1 = map.insert(10).unwrap();
        let h2 = map.insert(20).unwrap();
        map.clear();
        assert!(map.is_empty());
        assert_eq!(map.get(h1), None);
        assert_eq!(map.get(h2), None);
        let h3 = map.insert(30).unwrap();
        assert_eq!(map.get(h3), Some(&30));
        assert_eq!(map.get(h1), None);
        assert_eq!(map.get(h2), None);
    }

    #[test]
    fn slot_map_retires_slot_at_max_generation() {
        let mut map = SlotMap::new();
        let h = map.insert(42).unwrap();
        map.slots[h.index() as usize].generation = u32::MAX;
        let max_handle = Handle::new(h.index(), u32::MAX);
        assert_eq!(map.remove(max_handle), Some(42));
        assert!(map.is_empty());
        let h_new = map.insert(99).unwrap();
        assert_ne!(h_new.index(), h.index());
        assert_eq!(map.get(max_handle), None);
        assert_eq!(map.get(h_new), Some(&99));
    }

    #[test]
    fn slot_map_iter_and_iter_mut_visit_live_entries() {
        let mut map = SlotMap::new();
        let a = map.insert(1).unwrap();
        let b = map.insert(2).unwrap();
        let c = map.insert(3).unwrap();
        map.remove(b);

        for (_, v) in map.iter_mut() {
            *v *= 10;
        }
        let collected: Vec<_> = map.iter().map(|(h, &v)| (h, v)).collect();
        assert_eq!(collected, vec![(a, 10), (c, 30)]);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Insert(i32),
        Remove(usize),
        Read(usize),
        Clear,
    }

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            3 => any::<i32>().prop_map(Op::Insert),
            2 => (0usize..32).prop_map(Op::Remove),
            2 => (0usize..32).prop_map(Op::Read),
            1 => Just(Op::Clear),
        ]
    }

    proptest! {
        #[test]
        fn slot_map_matches_reference_model(ops in prop::collection::vec(op_strategy(), 1..200)) {
            let mut map = SlotMap::new();
            let mut model: HashMap<Handle<i32>, i32> = HashMap::new();
            let mut issued: Vec<Handle<i32>> = Vec::new();

            for op in ops {
                match op {
                    Op::Insert(value) => {
                        let h = map.insert(value).unwrap();
                        prop_assert!(!model.contains_key(&h));
                        model.insert(h, value);
                        issued.push(h);
                    }
                    Op::Remove(idx) if !issued.is_empty() => {
                        let h = issued[idx % issued.len()];
                        prop_assert_eq!(map.remove(h), model.remove(&h));
                    }
                    Op::Read(idx) if !issued.is_empty() => {
                        let h = issued[idx % issued.len()];
                        prop_assert_eq!(map.get(h), model.get(&h));
                        prop_assert_eq!(map.contains(h), model.contains_key(&h));
                    }
                    Op::Clear => {
                        map.clear();
                        model.clear();
                    }
                    _ => {}
                }
                prop_assert_eq!(map.len(), model.len());
                prop_assert_eq!(map.is_empty(), model.is_empty());
            }

            // Every previously issued handle that is not in the model must stay invalid.
            for h in issued {
                prop_assert_eq!(map.get(h), model.get(&h));
            }
        }
    }
}
