//! Reusable per-frame bump arena and free-list object pool allocators.

use std::ops::Range;

use crate::error::{EngineError, EngineResult};
use crate::handle::{Handle, INITIAL_GENERATION, next_generation};

/// Reusable typed arena for transient per-frame values.
///
/// Calling [`FrameArena::reset`] drops active values while retaining the backing
/// heap allocation so steady-state frames incur zero heap allocations.
#[derive(Debug, Clone)]
pub struct FrameArena<T> {
    items: Vec<T>,
}

impl<T> FrameArena<T> {
    /// Creates an empty frame arena.
    #[inline]
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// Creates an empty frame arena with pre-allocated capacity.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            items: Vec::with_capacity(capacity),
        }
    }

    /// Appends `value` to the arena and returns its frame-local index.
    #[inline]
    pub fn alloc(&mut self, value: T) -> usize {
        let index = self.items.len();
        self.items.push(value);
        index
    }

    /// Clones a slice of values into the arena and returns their frame-local range.
    #[inline]
    pub fn alloc_slice(&mut self, values: &[T]) -> Range<usize>
    where
        T: Clone,
    {
        let start = self.items.len();
        self.items.extend_from_slice(values);
        start..self.items.len()
    }

    /// Returns a shared reference to the element at `index`, if present.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }

    /// Returns a mutable reference to the element at `index`, if present.
    #[inline]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.items.get_mut(index)
    }

    /// Returns all elements allocated in the current frame.
    #[inline]
    pub fn as_slice(&self) -> &[T] {
        &self.items
    }

    /// Returns a mutable slice over all elements allocated in the current frame.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.items
    }

    /// Clears all frame-local allocations while retaining backing capacity.
    #[inline]
    pub fn reset(&mut self) {
        self.items.clear();
    }

    /// Returns the number of elements currently allocated in the arena.
    #[inline]
    pub const fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` if no elements are currently allocated.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Returns the total element capacity retained by the arena.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }
}

impl<T> Default for FrameArena<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

enum PoolState {
    Active,
    Idle,
    Retired,
}

struct PoolSlot<T> {
    generation: u32,
    state: PoolState,
    value: Option<T>,
}

/// Free-list reusable object pool with generational handles.
///
/// Unlike [`crate::SlotMap`], releasing an object keeps its storage alive so
/// subsequent acquisitions reuse inner heap buffers without reallocating.
/// Double-releases and stale handles are safely rejected.
pub struct Pool<T> {
    slots: Vec<PoolSlot<T>>,
    free_list: Vec<u32>,
    active_count: usize,
}

impl<T> Pool<T> {
    /// Creates an empty object pool.
    #[inline]
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_list: Vec::new(),
            active_count: 0,
        }
    }

    /// Creates an empty object pool with pre-allocated slot capacity.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: Vec::with_capacity(capacity),
            free_list: Vec::with_capacity(capacity),
            active_count: 0,
        }
    }

    /// Acquires a pooled object using `Default::default` when growing the pool.
    #[inline]
    pub fn acquire(&mut self) -> EngineResult<Handle<T>>
    where
        T: Default,
    {
        self.acquire_with(T::default)
    }

    /// Acquires a pooled object, invoking `init` only when no idle slot is available.
    pub fn acquire_with(&mut self, init: impl FnOnce() -> T) -> EngineResult<Handle<T>> {
        if let Some(index) = self.free_list.pop() {
            let slot = self
                .slots
                .get_mut(index as usize)
                .ok_or_else(|| EngineError::Internal("corrupt pool free list".to_owned()))?;
            if !matches!(slot.state, PoolState::Idle) || slot.value.is_none() {
                return Err(EngineError::Internal(
                    "pool free list pointed to unavailable slot".to_owned(),
                ));
            }
            slot.state = PoolState::Active;
            self.active_count += 1;
            return Ok(Handle::new(index, slot.generation));
        }

        let index = u32::try_from(self.slots.len()).map_err(|_| {
            EngineError::OutOfCapacity("object pool exceeded u32 index range".to_owned())
        })?;
        self.slots.push(PoolSlot {
            generation: INITIAL_GENERATION,
            state: PoolState::Active,
            value: Some(init()),
        });
        self.active_count += 1;
        Ok(Handle::new(index, INITIAL_GENERATION))
    }

    /// Returns a pooled object back to the free list without dropping it.
    ///
    /// Returns `true` if `handle` was active and released, or `false` if stale.
    #[inline]
    pub fn release(&mut self, handle: Handle<T>) -> bool {
        self.release_with(handle, |_| {})
    }

    /// Resets and returns a pooled object back to the free list.
    ///
    /// Returns `true` if `handle` was active and released, or `false` if stale.
    pub fn release_with(&mut self, handle: Handle<T>, reset: impl FnOnce(&mut T)) -> bool {
        let Some(slot) = self.slots.get_mut(handle.index() as usize) else {
            return false;
        };
        if slot.generation != handle.generation() || !matches!(slot.state, PoolState::Active) {
            return false;
        }

        if let Some(value) = slot.value.as_mut() {
            reset(value);
        }

        match next_generation(slot.generation) {
            Some(next_gen) => {
                slot.generation = next_gen;
                slot.state = PoolState::Idle;
                self.free_list.push(handle.index());
            }
            None => {
                slot.state = PoolState::Retired;
                slot.value = None;
            }
        }
        self.active_count -= 1;
        true
    }

    /// Returns a shared reference to the active object referenced by `handle`.
    #[inline]
    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        let slot = self.slots.get(handle.index() as usize)?;
        if slot.generation != handle.generation() || !matches!(slot.state, PoolState::Active) {
            return None;
        }
        slot.value.as_ref()
    }

    /// Returns a mutable reference to the active object referenced by `handle`.
    #[inline]
    pub fn get_mut(&mut self, handle: Handle<T>) -> Option<&mut T> {
        let slot = self.slots.get_mut(handle.index() as usize)?;
        if slot.generation != handle.generation() || !matches!(slot.state, PoolState::Active) {
            return None;
        }
        slot.value.as_mut()
    }

    /// Returns the number of currently checked-out objects.
    #[inline]
    pub const fn active_count(&self) -> usize {
        self.active_count
    }

    /// Returns the number of idle objects ready for immediate reuse.
    #[inline]
    pub fn idle_count(&self) -> usize {
        self.free_list.len()
    }

    /// Returns the allocated slot capacity of the pool.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }
}

impl<T> Default for Pool<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_arena_resets_length_and_reuses_capacity() {
        let mut arena = FrameArena::with_capacity(8);
        let first = arena.alloc(10u32);
        let range = arena.alloc_slice(&[20, 30, 40]);
        assert_eq!(arena.get(first), Some(&10));
        assert_eq!(&arena.as_slice()[range], &[20, 30, 40]);
        assert_eq!(arena.len(), 4);

        let cap = arena.capacity();
        arena.reset();
        assert!(arena.is_empty());
        assert_eq!(arena.capacity(), cap);
        assert_eq!(arena.get(first), None);

        let reused = arena.alloc(99);
        assert_eq!(reused, 0);
        assert_eq!(arena.get(reused), Some(&99));
        assert_eq!(arena.capacity(), cap);
    }

    #[test]
    fn pool_reuses_existing_object_storage_and_rejects_double_release() {
        let mut pool: Pool<Vec<u8>> = Pool::new();
        let mut init_calls = 0usize;
        let h1 = pool
            .acquire_with(|| {
                init_calls += 1;
                Vec::with_capacity(64)
            })
            .unwrap();
        assert_eq!(init_calls, 1);
        assert_eq!(pool.active_count(), 1);
        pool.get_mut(h1).unwrap().extend_from_slice(b"hello");
        let retained_cap = pool.get(h1).unwrap().capacity();

        assert!(pool.release_with(h1, Vec::clear));
        assert!(!pool.release(h1));
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.idle_count(), 1);
        assert_eq!(pool.get(h1), None);

        let h2 = pool
            .acquire_with(|| {
                init_calls += 1;
                Vec::new()
            })
            .unwrap();
        assert_eq!(init_calls, 1);
        assert_eq!(pool.active_count(), 1);
        assert_eq!(pool.idle_count(), 0);
        assert_eq!(h1.index(), h2.index());
        assert_ne!(h1.generation(), h2.generation());
        assert!(pool.get(h2).unwrap().is_empty());
        assert_eq!(pool.get(h2).unwrap().capacity(), retained_cap);
    }

    #[test]
    fn pool_retires_slot_when_generation_exhausts() {
        let mut pool: Pool<u32> = Pool::new();
        let h = pool.acquire().unwrap();
        pool.slots[h.index() as usize].generation = u32::MAX;
        let exhausted = Handle::new(h.index(), u32::MAX);
        assert!(pool.release(exhausted));
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.idle_count(), 0);

        let h_next = pool.acquire().unwrap();
        assert_ne!(h_next.index(), h.index());
    }
}
