//! Strongly-typed opaque physics resource handles built on [`pp_base::Handle`].

use core::marker::PhantomData;

use pp_base::{EngineResult, Handle, SlotMap};

use crate::abi::PhysicsRawHandle;

/// Thin typed wrapper around [`SlotMap<R>`] keyed by opaque [`Handle<M>`] markers.
pub(crate) struct ResourceTable<M, R> {
    inner: SlotMap<R>,
    _marker: PhantomData<fn() -> M>,
}

impl<M, R> ResourceTable<M, R> {
    #[inline]
    pub(crate) const fn new() -> Self {
        Self {
            inner: SlotMap::new(),
            _marker: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn insert(&mut self, value: R) -> EngineResult<Handle<M>> {
        let raw = self.inner.insert(value)?;
        Ok(Handle::new(raw.index(), raw.generation()))
    }

    #[inline]
    pub(crate) fn get(&self, handle: Handle<M>) -> Option<&R> {
        self.inner
            .get(Handle::new(handle.index(), handle.generation()))
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, handle: Handle<M>) -> Option<&mut R> {
        self.inner
            .get_mut(Handle::new(handle.index(), handle.generation()))
    }

    #[inline]
    pub(crate) fn remove(&mut self, handle: Handle<M>) -> Option<R> {
        self.inner
            .remove(Handle::new(handle.index(), handle.generation()))
    }

    #[inline]
    pub(crate) const fn len(&self) -> usize {
        self.inner.len()
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (Handle<M>, &R)> {
        self.inner
            .iter()
            .map(|(h, v)| (Handle::new(h.index(), h.generation()), v))
    }
}

/// Zero-sized marker type for physics rigid-body handles.
pub struct BodyMarker;

/// Zero-sized marker type for physics collider handles.
pub struct ColliderMarker;

/// Zero-sized marker type for kinematic character controller handles.
pub struct CharacterMarker;

/// Strongly-typed generational handle to a physics rigid body.
pub type BodyHandle = Handle<BodyMarker>;

/// Strongly-typed generational handle to a physics collider.
pub type ColliderHandle = Handle<ColliderMarker>;

/// Strongly-typed generational handle to a kinematic character controller.
pub type CharacterHandle = Handle<CharacterMarker>;

/// Returns the canonical invalid/null [`PhysicsRawHandle`] sentinel.
#[inline]
pub const fn invalid_raw_handle() -> PhysicsRawHandle {
    PhysicsRawHandle::INVALID
}

/// Converts a strongly-typed [`Handle<T>`] into a C-ABI [`PhysicsRawHandle`].
#[inline]
pub const fn to_raw_handle<T>(handle: Handle<T>) -> PhysicsRawHandle {
    PhysicsRawHandle {
        index: handle.index(),
        generation: handle.generation(),
    }
}

/// Converts a C-ABI [`PhysicsRawHandle`] into a strongly-typed [`Handle<T>`].
///
/// Backends validate slot liveness and generation counters on every use.
#[inline]
pub const fn from_raw_handle<T>(raw: PhysicsRawHandle) -> Handle<T> {
    Handle::new(raw.index, raw.generation)
}
