//! Cache-friendly Structure-of-Arrays (SoA) archetype storage and change ticks.

use std::any::{Any, TypeId};
use std::collections::HashMap;

use pp_base::{EngineError, EngineResult};

use crate::entity::EntityId;

/// Dense identifier for an [`Archetype`] stored inside a world.
pub type ArchetypeId = usize;

/// Monotonic world tick used for component change detection.
pub type Tick = u64;

/// Marker trait automatically implemented for all valid ECS component types.
pub trait Component: 'static + Send + Sync {}

impl<T: 'static + Send + Sync> Component for T {}

/// Canonical sorted, deduplicated set of component [`TypeId`] values defining
/// an archetype's storage layout.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ComponentSet {
    types: Vec<TypeId>,
}

impl ComponentSet {
    /// Creates an empty component set (the signature of an entity with no components).
    #[inline]
    pub const fn new() -> Self {
        Self { types: Vec::new() }
    }

    /// Creates a canonical component set from an arbitrary list of type IDs.
    pub fn from_type_ids(mut types: Vec<TypeId>) -> Self {
        types.sort_unstable();
        types.dedup();
        Self { types }
    }

    /// Returns a new component set containing all existing types plus `T`.
    pub fn with<T: Component>(&self) -> Self {
        let target = TypeId::of::<T>();
        if self.types.binary_search(&target).is_ok() {
            return self.clone();
        }
        let mut types = Vec::with_capacity(self.types.len() + 1);
        types.extend_from_slice(&self.types);
        match types.binary_search(&target) {
            Ok(_) => {}
            Err(idx) => types.insert(idx, target),
        }
        Self { types }
    }

    /// Returns a new component set with `T` removed.
    pub fn without<T: Component>(&self) -> Self {
        let target = TypeId::of::<T>();
        let Ok(remove_idx) = self.types.binary_search(&target) else {
            return self.clone();
        };
        let mut types = Vec::with_capacity(self.types.len().saturating_sub(1));
        types.extend_from_slice(&self.types[..remove_idx]);
        types.extend_from_slice(&self.types[remove_idx + 1..]);
        Self { types }
    }

    /// Returns `true` if `T` is present in this signature.
    #[inline]
    pub fn contains<T: Component>(&self) -> bool {
        self.contains_type(TypeId::of::<T>())
    }

    /// Returns `true` if `type_id` is present in this signature.
    #[inline]
    pub fn contains_type(&self, type_id: TypeId) -> bool {
        self.types.binary_search(&type_id).is_ok()
    }

    /// Returns the number of component types in this signature.
    #[inline]
    pub fn len(&self) -> usize {
        self.types.len()
    }

    /// Returns `true` if this signature contains no component types.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    /// Returns the sorted slice of component [`TypeId`] values.
    #[inline]
    pub fn as_slice(&self) -> &[TypeId] {
        &self.types
    }
}

/// Type-erased interface over a single dense SoA component column.
///
/// Every operation is implemented in safe Rust via [`Any`] downcasting without
/// raw pointers or `unsafe` blocks.
pub trait ComponentColumn: Send + Sync {
    /// Returns the [`TypeId`] of the component stored in this column.
    fn component_type_id(&self) -> TypeId;

    /// Returns the number of component rows stored in this column.
    fn len(&self) -> usize;

    /// Returns `true` if this column contains no rows.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns a shared type-erased reference for downcasting to [`TypedColumn<T>`].
    fn as_any(&self) -> &dyn Any;

    /// Returns a mutable type-erased reference for downcasting to [`TypedColumn<T>`].
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// Constructs a new empty column of the same concrete component type.
    fn new_empty(&self) -> Box<dyn ComponentColumn>;

    /// Reserves space for at least `additional` more rows.
    fn reserve(&mut self, additional: usize);

    /// Removes `row` by swapping with the last row, dropping the removed value.
    fn swap_remove_drop(&mut self, row: usize) -> EngineResult<()>;

    /// Removes `row` by swapping with the last row and appends the value along
    /// with its original `(added_tick, changed_tick)` into `destination`.
    fn swap_remove_to_column(
        &mut self,
        row: usize,
        destination: &mut dyn ComponentColumn,
    ) -> EngineResult<()>;

    /// Returns the slice of ticks when each row was added.
    fn added_ticks(&self) -> &[Tick];

    /// Returns the slice of ticks when each row was last modified.
    fn changed_ticks(&self) -> &[Tick];

    /// Updates the `changed_tick` for `row`.
    fn mark_changed(&mut self, row: usize, tick: Tick) -> EngineResult<()>;

    /// Sets `changed_tick` to `tick` for every row currently in this column.
    fn mark_all_changed(&mut self, tick: Tick);
}

/// Typed dense SoA column holding component values and parallel change ticks.
pub struct TypedColumn<T: Component> {
    values: Vec<T>,
    added_ticks: Vec<Tick>,
    changed_ticks: Vec<Tick>,
}

impl<T: Component> TypedColumn<T> {
    /// Creates an empty typed column.
    #[inline]
    pub const fn new() -> Self {
        Self {
            values: Vec::new(),
            added_ticks: Vec::new(),
            changed_ticks: Vec::new(),
        }
    }

    /// Creates an empty typed column with pre-allocated row capacity.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            values: Vec::with_capacity(capacity),
            added_ticks: Vec::with_capacity(capacity),
            changed_ticks: Vec::with_capacity(capacity),
        }
    }

    /// Appends a new component value stamped with `tick` as both added and changed.
    #[inline]
    pub fn push(&mut self, value: T, tick: Tick) {
        self.push_with_ticks(value, tick, tick);
    }

    /// Appends a component value preserving explicit `added_tick` and `changed_tick`.
    #[inline]
    pub fn push_with_ticks(&mut self, value: T, added_tick: Tick, changed_tick: Tick) {
        self.values.push(value);
        self.added_ticks.push(added_tick);
        self.changed_ticks.push(changed_tick);
    }

    /// Returns a shared reference to the component at `row`.
    #[inline]
    pub fn get(&self, row: usize) -> Option<&T> {
        self.values.get(row)
    }

    /// Returns a mutable reference to the component at `row` and records `tick`
    /// as its `changed_tick`.
    #[inline]
    pub fn get_mut(&mut self, row: usize, tick: Tick) -> Option<&mut T> {
        let changed = self.changed_ticks.get_mut(row)?;
        let value = self.values.get_mut(row)?;
        *changed = tick;
        Some(value)
    }

    /// Replaces the component at `row`, returning the previous value and updating
    /// `changed_tick` while preserving `added_tick`.
    #[inline]
    pub fn replace(&mut self, row: usize, value: T, tick: Tick) -> Option<T> {
        let changed = self.changed_ticks.get_mut(row)?;
        let slot = self.values.get_mut(row)?;
        *changed = tick;
        Some(std::mem::replace(slot, value))
    }

    /// Returns the dense slice of component values.
    #[inline]
    pub fn values(&self) -> &[T] {
        &self.values
    }

    /// Returns the dense mutable slice of component values without modifying ticks.
    #[inline]
    pub fn values_mut(&mut self) -> &mut [T] {
        &mut self.values
    }

    /// Returns the parallel slice of added ticks.
    #[inline]
    pub fn added_ticks(&self) -> &[Tick] {
        &self.added_ticks
    }

    /// Returns the parallel slice of changed ticks.
    #[inline]
    pub fn changed_ticks(&self) -> &[Tick] {
        &self.changed_ticks
    }

    /// Returns `(added_tick, changed_tick)` for `row`, if present.
    #[inline]
    pub fn row_ticks(&self, row: usize) -> Option<(Tick, Tick)> {
        Some((*self.added_ticks.get(row)?, *self.changed_ticks.get(row)?))
    }

    /// Removes `row` by swapping with the last row, returning its value and ticks.
    #[inline]
    pub fn swap_remove(&mut self, row: usize) -> Option<(T, Tick, Tick)> {
        if row >= self.values.len() {
            return None;
        }
        let value = self.values.swap_remove(row);
        let added = self.added_ticks.swap_remove(row);
        let changed = self.changed_ticks.swap_remove(row);
        Some((value, added, changed))
    }
}

impl<T: Component> Default for TypedColumn<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Component> ComponentColumn for TypedColumn<T> {
    #[inline]
    fn component_type_id(&self) -> TypeId {
        TypeId::of::<T>()
    }

    #[inline]
    fn len(&self) -> usize {
        self.values.len()
    }

    #[inline]
    fn as_any(&self) -> &dyn Any {
        self
    }

    #[inline]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn new_empty(&self) -> Box<dyn ComponentColumn> {
        Box::new(Self::new())
    }

    fn reserve(&mut self, additional: usize) {
        self.values.reserve(additional);
        self.added_ticks.reserve(additional);
        self.changed_ticks.reserve(additional);
    }

    fn swap_remove_drop(&mut self, row: usize) -> EngineResult<()> {
        if row >= self.values.len() {
            return Err(EngineError::Internal(format!(
                "column row {row} out of bounds (len {})",
                self.values.len()
            )));
        }
        let _ = self.values.swap_remove(row);
        let _ = self.added_ticks.swap_remove(row);
        let _ = self.changed_ticks.swap_remove(row);
        Ok(())
    }

    fn swap_remove_to_column(
        &mut self,
        row: usize,
        destination: &mut dyn ComponentColumn,
    ) -> EngineResult<()> {
        let Some((value, added, changed)) = self.swap_remove(row) else {
            return Err(EngineError::Internal(format!(
                "column row {row} out of bounds during migration (len {})",
                self.values.len()
            )));
        };
        let dst = destination
            .as_any_mut()
            .downcast_mut::<Self>()
            .ok_or_else(|| {
                EngineError::Internal("archetype column type mismatch during migration".to_owned())
            })?;
        dst.push_with_ticks(value, added, changed);
        Ok(())
    }

    #[inline]
    fn added_ticks(&self) -> &[Tick] {
        &self.added_ticks
    }

    #[inline]
    fn changed_ticks(&self) -> &[Tick] {
        &self.changed_ticks
    }

    fn mark_changed(&mut self, row: usize, tick: Tick) -> EngineResult<()> {
        let len = self.changed_ticks.len();
        let changed = self.changed_ticks.get_mut(row).ok_or_else(|| {
            EngineError::Internal(format!(
                "column row {row} out of bounds when marking tick (len {len})"
            ))
        })?;
        *changed = tick;
        Ok(())
    }

    fn mark_all_changed(&mut self, tick: Tick) {
        self.changed_ticks.fill(tick);
    }
}

/// Disjoint entity and mutable component slice tuple for a two-component archetype query.
pub type QueryPairMutParts<'a, A, B> = (&'a [EntityId], &'a mut [A], &'a mut [B]);

/// Disjoint entity and mutable component slice tuple for a three-component archetype query.
pub type QueryTripleMutParts<'a, A, B, C> = (&'a [EntityId], &'a mut [A], &'a mut [B], &'a mut [C]);

/// Disjoint mutable typed column handles used for direct three-component batch pushes.
pub(crate) type TripleColumnsMut<'a, A, B, C> = (
    &'a mut Vec<EntityId>,
    &'a mut TypedColumn<A>,
    &'a mut TypedColumn<B>,
    &'a mut TypedColumn<C>,
);

/// Dense SoA table storing all entities sharing an identical [`ComponentSet`].
pub struct Archetype {
    id: ArchetypeId,
    signature: ComponentSet,
    entities: Vec<EntityId>,
    columns: Vec<Box<dyn ComponentColumn>>,
    column_index: HashMap<TypeId, usize>,
}

impl Archetype {
    /// Creates a new archetype validating that `columns` match `signature` without duplicates.
    pub fn new(
        id: ArchetypeId,
        signature: ComponentSet,
        columns: Vec<Box<dyn ComponentColumn>>,
    ) -> EngineResult<Self> {
        if columns.len() != signature.len() {
            return Err(EngineError::Internal(
                "archetype column count does not match signature".to_owned(),
            ));
        }
        let mut column_index = HashMap::with_capacity(columns.len());
        for (idx, col) in columns.iter().enumerate() {
            let type_id = col.component_type_id();
            if !signature.contains_type(type_id) {
                return Err(EngineError::Internal(
                    "archetype column type is absent from signature".to_owned(),
                ));
            }
            if column_index.insert(type_id, idx).is_some() {
                return Err(EngineError::Internal(
                    "duplicate component column in archetype".to_owned(),
                ));
            }
        }
        Ok(Self {
            id,
            signature,
            entities: Vec::new(),
            columns,
            column_index,
        })
    }

    /// Creates an empty archetype with no component columns.
    #[inline]
    pub fn empty(id: ArchetypeId) -> Self {
        Self {
            id,
            signature: ComponentSet::new(),
            entities: Vec::new(),
            columns: Vec::new(),
            column_index: HashMap::new(),
        }
    }

    /// Returns this archetype's unique ID within its owning world.
    #[inline]
    pub const fn id(&self) -> ArchetypeId {
        self.id
    }

    /// Returns this archetype's canonical component signature.
    #[inline]
    pub const fn signature(&self) -> &ComponentSet {
        &self.signature
    }

    /// Returns the dense slice of entities stored in this archetype.
    #[inline]
    pub fn entities(&self) -> &[EntityId] {
        &self.entities
    }

    /// Returns the number of live entities stored in this archetype.
    #[inline]
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Returns `true` if this archetype currently holds no entities.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Returns `true` if this archetype contains a column for `T`.
    #[inline]
    pub fn has_column<T: Component>(&self) -> bool {
        self.column_index.contains_key(&TypeId::of::<T>())
    }

    /// Returns `true` if this archetype contains a column for `type_id`.
    #[inline]
    pub fn has_column_type(&self, type_id: TypeId) -> bool {
        self.column_index.contains_key(&type_id)
    }

    /// Returns a shared reference to the typed column storing `T`.
    #[inline]
    pub fn column<T: Component>(&self) -> Option<&TypedColumn<T>> {
        let &idx = self.column_index.get(&TypeId::of::<T>())?;
        self.columns.get(idx)?.as_any().downcast_ref()
    }

    /// Returns a mutable reference to the typed column storing `T`.
    #[inline]
    pub fn column_mut<T: Component>(&mut self) -> Option<&mut TypedColumn<T>> {
        let &idx = self.column_index.get(&TypeId::of::<T>())?;
        self.columns.get_mut(idx)?.as_any_mut().downcast_mut()
    }

    /// Reserves space for at least `additional` more entities across all columns.
    pub fn reserve(&mut self, additional: usize) {
        self.entities.reserve(additional);
        for column in &mut self.columns {
            column.reserve(additional);
        }
    }

    /// Returns disjoint mutable references to columns `A`, `B`, and `C`, plus the
    /// archetype's entity slice, using safe `split_at_mut` borrowing.
    ///
    /// Returns [`EngineError::InvalidArgument`] if any two component types match.
    pub fn query_triple_mut_parts<A: Component, B: Component, C: Component>(
        &mut self,
        tick: Tick,
    ) -> EngineResult<Option<QueryTripleMutParts<'_, A, B, C>>> {
        let type_a = TypeId::of::<A>();
        let type_b = TypeId::of::<B>();
        let type_c = TypeId::of::<C>();
        if type_a == type_b || type_a == type_c || type_b == type_c {
            return Err(EngineError::InvalidArgument(
                "cannot mutably query the same component type twice".to_owned(),
            ));
        }
        let Some(&idx_a) = self.column_index.get(&type_a) else {
            return Ok(None);
        };
        let Some(&idx_b) = self.column_index.get(&type_b) else {
            return Ok(None);
        };
        let Some(&idx_c) = self.column_index.get(&type_c) else {
            return Ok(None);
        };

        let mut order = [(idx_a, 0u8), (idx_b, 1u8), (idx_c, 2u8)];
        order.sort_unstable_by_key(|&(idx, _)| idx);
        let (p0, t0) = order[0];
        let (p1, t1) = order[1];
        let (p2, t2) = order[2];

        let (slice0, rest) = self.columns.split_at_mut(p1);
        let (slice1, slice2) = rest.split_at_mut(p2 - p1);
        let slot0 = slice0.get_mut(p0).ok_or_else(|| {
            EngineError::Internal("archetype column index 0 out of bounds".to_owned())
        })?;
        let slot1 = slice1.get_mut(0).ok_or_else(|| {
            EngineError::Internal("archetype column index 1 out of bounds".to_owned())
        })?;
        let slot2 = slice2.get_mut(0).ok_or_else(|| {
            EngineError::Internal("archetype column index 2 out of bounds".to_owned())
        })?;

        let mut raw = [None, None, None];
        let mut slots = [Some(slot0), Some(slot1), Some(slot2)];
        for (slot_idx, tag) in [t0, t1, t2].into_iter().enumerate() {
            raw[tag as usize] = slots[slot_idx].take();
        }

        let col_a = raw[0]
            .take()
            .ok_or_else(|| EngineError::Internal("missing archetype column A".to_owned()))?
            .as_any_mut()
            .downcast_mut::<TypedColumn<A>>()
            .ok_or_else(|| EngineError::Internal("archetype column A type mismatch".to_owned()))?;
        let col_b = raw[1]
            .take()
            .ok_or_else(|| EngineError::Internal("missing archetype column B".to_owned()))?
            .as_any_mut()
            .downcast_mut::<TypedColumn<B>>()
            .ok_or_else(|| EngineError::Internal("archetype column B type mismatch".to_owned()))?;
        let col_c = raw[2]
            .take()
            .ok_or_else(|| EngineError::Internal("missing archetype column C".to_owned()))?
            .as_any_mut()
            .downcast_mut::<TypedColumn<C>>()
            .ok_or_else(|| EngineError::Internal("archetype column C type mismatch".to_owned()))?;

        col_a.mark_all_changed(tick);
        col_b.mark_all_changed(tick);
        col_c.mark_all_changed(tick);

        Ok(Some((
            &self.entities,
            col_a.values_mut(),
            col_b.values_mut(),
            col_c.values_mut(),
        )))
    }

    /// Returns disjoint mutable references to typed columns `A` and `B` for direct batch pushes.
    pub(crate) fn columns_pair_mut<A: Component, B: Component>(
        &mut self,
    ) -> EngineResult<(&mut Vec<EntityId>, &mut TypedColumn<A>, &mut TypedColumn<B>)> {
        let idx_a = self
            .column_index
            .get(&TypeId::of::<A>())
            .copied()
            .ok_or_else(|| EngineError::Internal("archetype missing column A".to_owned()))?;
        let idx_b = self
            .column_index
            .get(&TypeId::of::<B>())
            .copied()
            .ok_or_else(|| EngineError::Internal("archetype missing column B".to_owned()))?;
        if idx_a == idx_b {
            return Err(EngineError::InvalidArgument(
                "duplicate component types in archetype pair".to_owned(),
            ));
        }

        let (col_a_dyn, col_b_dyn) = if idx_a < idx_b {
            let (left, right) = self.columns.split_at_mut(idx_b);
            let a = left
                .get_mut(idx_a)
                .ok_or_else(|| EngineError::Internal("column A out of bounds".to_owned()))?;
            let b = right
                .get_mut(0)
                .ok_or_else(|| EngineError::Internal("column B out of bounds".to_owned()))?;
            (a, b)
        } else {
            let (left, right) = self.columns.split_at_mut(idx_a);
            let b = left
                .get_mut(idx_b)
                .ok_or_else(|| EngineError::Internal("column B out of bounds".to_owned()))?;
            let a = right
                .get_mut(0)
                .ok_or_else(|| EngineError::Internal("column A out of bounds".to_owned()))?;
            (a, b)
        };

        let col_a = col_a_dyn
            .as_any_mut()
            .downcast_mut::<TypedColumn<A>>()
            .ok_or_else(|| EngineError::Internal("archetype column A type mismatch".to_owned()))?;
        let col_b = col_b_dyn
            .as_any_mut()
            .downcast_mut::<TypedColumn<B>>()
            .ok_or_else(|| EngineError::Internal("archetype column B type mismatch".to_owned()))?;
        Ok((&mut self.entities, col_a, col_b))
    }

    /// Returns disjoint mutable references to typed columns `A`, `B`, and `C` for direct batch pushes.
    pub(crate) fn columns_triple_mut<A: Component, B: Component, C: Component>(
        &mut self,
    ) -> EngineResult<TripleColumnsMut<'_, A, B, C>> {
        let idx_a = self
            .column_index
            .get(&TypeId::of::<A>())
            .copied()
            .ok_or_else(|| EngineError::Internal("archetype missing column A".to_owned()))?;
        let idx_b = self
            .column_index
            .get(&TypeId::of::<B>())
            .copied()
            .ok_or_else(|| EngineError::Internal("archetype missing column B".to_owned()))?;
        let idx_c = self
            .column_index
            .get(&TypeId::of::<C>())
            .copied()
            .ok_or_else(|| EngineError::Internal("archetype missing column C".to_owned()))?;
        if idx_a == idx_b || idx_a == idx_c || idx_b == idx_c {
            return Err(EngineError::InvalidArgument(
                "duplicate component types in archetype triple".to_owned(),
            ));
        }

        let mut order = [(idx_a, 0u8), (idx_b, 1u8), (idx_c, 2u8)];
        order.sort_unstable_by_key(|&(idx, _)| idx);
        let (p0, t0) = order[0];
        let (p1, t1) = order[1];
        let (p2, t2) = order[2];

        let (slice0, rest) = self.columns.split_at_mut(p1);
        let (slice1, slice2) = rest.split_at_mut(p2 - p1);
        let slot0 = slice0
            .get_mut(p0)
            .ok_or_else(|| EngineError::Internal("column 0 out of bounds".to_owned()))?;
        let slot1 = slice1
            .get_mut(0)
            .ok_or_else(|| EngineError::Internal("column 1 out of bounds".to_owned()))?;
        let slot2 = slice2
            .get_mut(0)
            .ok_or_else(|| EngineError::Internal("column 2 out of bounds".to_owned()))?;

        let mut raw = [None, None, None];
        let mut slots = [Some(slot0), Some(slot1), Some(slot2)];
        for (slot_idx, tag) in [t0, t1, t2].into_iter().enumerate() {
            raw[tag as usize] = slots[slot_idx].take();
        }

        let col_a = raw[0]
            .take()
            .ok_or_else(|| EngineError::Internal("missing column A".to_owned()))?
            .as_any_mut()
            .downcast_mut::<TypedColumn<A>>()
            .ok_or_else(|| EngineError::Internal("column A type mismatch".to_owned()))?;
        let col_b = raw[1]
            .take()
            .ok_or_else(|| EngineError::Internal("missing column B".to_owned()))?
            .as_any_mut()
            .downcast_mut::<TypedColumn<B>>()
            .ok_or_else(|| EngineError::Internal("column B type mismatch".to_owned()))?;
        let col_c = raw[2]
            .take()
            .ok_or_else(|| EngineError::Internal("missing column C".to_owned()))?
            .as_any_mut()
            .downcast_mut::<TypedColumn<C>>()
            .ok_or_else(|| EngineError::Internal("column C type mismatch".to_owned()))?;

        Ok((&mut self.entities, col_a, col_b, col_c))
    }

    /// Returns disjoint mutable references to columns `A` and `B`, plus the
    /// archetype's entity slice, using safe `split_at_mut` borrowing.
    ///
    /// Returns [`EngineError::InvalidArgument`] if `A` and `B` are the same type.
    pub fn query_pair_mut_parts<A: Component, B: Component>(
        &mut self,
        tick: Tick,
    ) -> EngineResult<Option<QueryPairMutParts<'_, A, B>>> {
        let type_a = TypeId::of::<A>();
        let type_b = TypeId::of::<B>();
        if type_a == type_b {
            return Err(EngineError::InvalidArgument(
                "cannot mutably query the same component type twice".to_owned(),
            ));
        }
        let Some(&idx_a) = self.column_index.get(&type_a) else {
            return Ok(None);
        };
        let Some(&idx_b) = self.column_index.get(&type_b) else {
            return Ok(None);
        };

        let (col_a_dyn, col_b_dyn) = if idx_a < idx_b {
            let (left, right) = self.columns.split_at_mut(idx_b);
            let a = left.get_mut(idx_a).ok_or_else(|| {
                EngineError::Internal("archetype column index A out of bounds".to_owned())
            })?;
            let b = right.get_mut(0).ok_or_else(|| {
                EngineError::Internal("archetype column index B out of bounds".to_owned())
            })?;
            (a, b)
        } else {
            let (left, right) = self.columns.split_at_mut(idx_a);
            let b = left.get_mut(idx_b).ok_or_else(|| {
                EngineError::Internal("archetype column index B out of bounds".to_owned())
            })?;
            let a = right.get_mut(0).ok_or_else(|| {
                EngineError::Internal("archetype column index A out of bounds".to_owned())
            })?;
            (a, b)
        };

        let col_a = col_a_dyn
            .as_any_mut()
            .downcast_mut::<TypedColumn<A>>()
            .ok_or_else(|| EngineError::Internal("archetype column A type mismatch".to_owned()))?;
        let col_b = col_b_dyn
            .as_any_mut()
            .downcast_mut::<TypedColumn<B>>()
            .ok_or_else(|| EngineError::Internal("archetype column B type mismatch".to_owned()))?;

        col_a.mark_all_changed(tick);
        col_b.mark_all_changed(tick);

        Ok(Some((
            &self.entities,
            col_a.values_mut(),
            col_b.values_mut(),
        )))
    }

    #[inline]
    pub(crate) fn push_entity(&mut self, entity: EntityId) -> usize {
        let row = self.entities.len();
        self.entities.push(entity);
        row
    }

    #[inline]
    pub(crate) fn column_index(&self, type_id: TypeId) -> Option<usize> {
        self.column_index.get(&type_id).copied()
    }

    #[inline]
    pub(crate) fn columns(&self) -> &[Box<dyn ComponentColumn>] {
        &self.columns
    }

    #[inline]
    pub(crate) fn columns_mut(&mut self) -> &mut [Box<dyn ComponentColumn>] {
        &mut self.columns
    }

    #[inline]
    pub(crate) fn entities_and_columns_mut(
        &mut self,
    ) -> (&[EntityId], &mut [Box<dyn ComponentColumn>]) {
        (&self.entities, &mut self.columns)
    }

    /// Removes `row` from the entity list and every component column via swap-remove.
    ///
    /// Returns the entity that was moved from the last row into `row`, if one existed.
    pub(crate) fn swap_remove_entity_and_drop(
        &mut self,
        row: usize,
    ) -> EngineResult<Option<EntityId>> {
        if row >= self.entities.len() {
            return Err(EngineError::Internal(format!(
                "archetype row {row} out of bounds (len {})",
                self.entities.len()
            )));
        }
        let last_row = self.entities.len() - 1;
        let _ = self.entities.swap_remove(row);
        for column in &mut self.columns {
            column.swap_remove_drop(row)?;
        }
        if row < last_row {
            Ok(self.entities.get(row).copied())
        } else {
            Ok(None)
        }
    }

    /// Removes `row` from this archetype, returning the entity moved into `row` (if any).
    ///
    /// Caller must have already swap-removed every column row so column lengths stay in sync.
    pub(crate) fn swap_remove_entity_only(&mut self, row: usize) -> EngineResult<Option<EntityId>> {
        if row >= self.entities.len() {
            return Err(EngineError::Internal(format!(
                "archetype row {row} out of bounds (len {})",
                self.entities.len()
            )));
        }
        let last_row = self.entities.len() - 1;
        let _ = self.entities.swap_remove(row);
        if row < last_row {
            Ok(self.entities.get(row).copied())
        } else {
            Ok(None)
        }
    }
}
