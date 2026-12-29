//! Generational entity identifiers and archetype location metadata.

use pp_base::Handle;

use crate::archetype::ArchetypeId;

/// Zero-sized marker type distinguishing entity handles from other handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityMarker;

/// Strongly-typed, ABA-safe generational entity identifier.
pub type EntityId = Handle<EntityMarker>;

/// Location metadata tracking where a live entity resides inside the world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityMeta {
    archetype_id: ArchetypeId,
    row: usize,
    generation: u32,
}

impl EntityMeta {
    /// Creates metadata pointing to `row` inside `archetype_id` at `generation`.
    #[inline]
    pub const fn new(archetype_id: ArchetypeId, row: usize, generation: u32) -> Self {
        Self {
            archetype_id,
            row,
            generation,
        }
    }

    /// Returns the archetype ID currently storing this entity's components.
    #[inline]
    pub const fn archetype_id(&self) -> ArchetypeId {
        self.archetype_id
    }

    /// Returns the dense row index within the entity's archetype columns.
    #[inline]
    pub const fn row(&self) -> usize {
        self.row
    }

    /// Returns the generation counter associated with this entity slot.
    #[inline]
    pub const fn generation(&self) -> u32 {
        self.generation
    }

    #[inline]
    pub(crate) fn set_location(&mut self, archetype_id: ArchetypeId, row: usize) {
        self.archetype_id = archetype_id;
        self.row = row;
    }

    #[inline]
    pub(crate) fn set_row(&mut self, row: usize) {
        self.row = row;
    }

    #[inline]
    pub(crate) fn set_generation(&mut self, generation: u32) {
        self.generation = generation;
    }
}
