//! Archetype-backed ECS [`World`] and deferred [`CommandBuffer`].

use std::any::TypeId;
use std::collections::HashMap;

use pp_base::{EngineError, EngineResult, Handle, SlotMap};

use crate::archetype::{
    Archetype, ArchetypeId, Component, ComponentColumn, ComponentSet, Tick, TypedColumn,
};
use crate::entity::{EntityId, EntityMeta};

const EMPTY_ARCHETYPE_ID: ArchetypeId = 0;

#[inline]
fn entity_from_slot(handle: Handle<EntityMeta>) -> EntityId {
    Handle::new(handle.index(), handle.generation())
}

#[inline]
fn slot_from_entity(entity: EntityId) -> Handle<EntityMeta> {
    Handle::new(entity.index(), entity.generation())
}

/// Primary container owning entities, archetypes, component columns, and tick state.
pub struct World {
    entities: SlotMap<EntityMeta>,
    archetypes: Vec<Archetype>,
    signature_to_archetype: HashMap<ComponentSet, ArchetypeId>,
    add_edges: HashMap<(ArchetypeId, TypeId), ArchetypeId>,
    remove_edges: HashMap<(ArchetypeId, TypeId), ArchetypeId>,
    current_tick: Tick,
}

impl World {
    /// Creates an empty world initialized with the empty archetype and tick `1`.
    pub fn new() -> Self {
        let empty_archetype = Archetype::empty(EMPTY_ARCHETYPE_ID);
        let empty_signature = empty_archetype.signature().clone();
        let mut signature_to_archetype = HashMap::new();
        signature_to_archetype.insert(empty_signature, EMPTY_ARCHETYPE_ID);
        Self {
            entities: SlotMap::new(),
            archetypes: vec![empty_archetype],
            signature_to_archetype,
            add_edges: HashMap::new(),
            remove_edges: HashMap::new(),
            current_tick: 1,
        }
    }

    /// Creates a new live entity with no components.
    pub fn spawn(&mut self) -> EngineResult<EntityId> {
        let empty = self
            .archetypes
            .get_mut(EMPTY_ARCHETYPE_ID)
            .ok_or_else(|| EngineError::Internal("missing empty archetype".to_owned()))?;
        let row = empty.entities().len();
        let placeholder = EntityMeta::new(EMPTY_ARCHETYPE_ID, row, 0);
        let slot_handle = self.entities.insert(placeholder)?;
        let entity = entity_from_slot(slot_handle);
        if let Some(meta) = self.entities.get_mut(slot_handle) {
            meta.set_generation(entity.generation());
        }
        let empty = self
            .archetypes
            .get_mut(EMPTY_ARCHETYPE_ID)
            .ok_or_else(|| EngineError::Internal("missing empty archetype".to_owned()))?;
        let actual_row = empty.push_entity(entity);
        if actual_row != row {
            return Err(EngineError::Internal(
                "empty archetype row mismatch during spawn".to_owned(),
            ));
        }
        Ok(entity)
    }

    /// Despawns `entity` and invalidates its generational handle.
    ///
    /// Returns `Ok(false)` if `entity` is already dead or stale.
    pub fn despawn(&mut self, entity: EntityId) -> EngineResult<bool> {
        let slot_handle = slot_from_entity(entity);
        let Some(meta) = self.entities.remove(slot_handle) else {
            return Ok(false);
        };
        let archetype = self
            .archetypes
            .get_mut(meta.archetype_id())
            .ok_or_else(|| {
                EngineError::Internal(format!(
                    "entity {:?} referenced missing archetype {}",
                    entity,
                    meta.archetype_id()
                ))
            })?;
        let moved_entity = archetype.swap_remove_entity_and_drop(meta.row())?;
        if let Some(moved) = moved_entity {
            let moved_meta = self
                .entities
                .get_mut(slot_from_entity(moved))
                .ok_or_else(|| {
                    EngineError::Internal(format!(
                        "swap-removed entity {moved:?} missing from slot map"
                    ))
                })?;
            moved_meta.set_row(meta.row());
        }
        Ok(true)
    }

    /// Returns `true` if `entity` currently refers to a live entity.
    #[inline]
    pub fn is_alive(&self, entity: EntityId) -> bool {
        self.entities.contains(slot_from_entity(entity))
    }

    /// Returns the location metadata for `entity`, if alive.
    #[inline]
    pub fn entity_meta(&self, entity: EntityId) -> Option<&EntityMeta> {
        self.entities.get(slot_from_entity(entity))
    }

    /// Inserts component `T` on `entity`.
    ///
    /// If `entity` already has `T`, replaces the component in place, updates its
    /// `changed_tick`, and returns `Ok(Some(old_value))`. Otherwise migrates `entity`
    /// to the destination archetype and returns `Ok(None)`.
    pub fn insert<T: Component>(
        &mut self,
        entity: EntityId,
        component: T,
    ) -> EngineResult<Option<T>> {
        let meta = *self
            .entities
            .get(slot_from_entity(entity))
            .ok_or_else(|| EngineError::NotFound(format!("entity {entity:?} is not alive")))?;
        let src_arch_id = meta.archetype_id();
        let src_row = meta.row();
        let type_id = TypeId::of::<T>();

        if let Some(col) = self
            .archetypes
            .get_mut(src_arch_id)
            .and_then(|arch| arch.column_mut::<T>())
        {
            let previous = col
                .replace(src_row, component, self.current_tick)
                .ok_or_else(|| {
                    EngineError::Internal(format!(
                        "entity {entity:?} row {src_row} out of bounds on replace"
                    ))
                })?;
            return Ok(Some(previous));
        }

        let dst_arch_id = self.get_or_create_add_target::<T>(src_arch_id, type_id)?;
        let (src_arch, dst_arch) = borrow_two_mut(&mut self.archetypes, src_arch_id, dst_arch_id)?;

        let moved_entity = src_arch.swap_remove_entity_only(src_row)?;
        let dst_row = dst_arch.push_entity(entity);

        for src_col in src_arch.columns_mut() {
            let col_type = src_col.component_type_id();
            let dst_idx = dst_arch.column_index(col_type).ok_or_else(|| {
                EngineError::Internal("destination archetype missing preserved column".to_owned())
            })?;
            let dst_col = dst_arch.columns_mut().get_mut(dst_idx).ok_or_else(|| {
                EngineError::Internal("destination archetype column index out of bounds".to_owned())
            })?;
            src_col.swap_remove_to_column(src_row, dst_col.as_mut())?;
        }

        let new_col = dst_arch.column_mut::<T>().ok_or_else(|| {
            EngineError::Internal("destination archetype missing inserted column".to_owned())
        })?;
        new_col.push(component, self.current_tick);

        if let Some(moved) = moved_entity {
            let moved_meta = self
                .entities
                .get_mut(slot_from_entity(moved))
                .ok_or_else(|| {
                    EngineError::Internal(format!(
                        "swap-removed entity {moved:?} missing from slot map"
                    ))
                })?;
            moved_meta.set_row(src_row);
        }

        let entity_meta = self
            .entities
            .get_mut(slot_from_entity(entity))
            .ok_or_else(|| EngineError::Internal("inserted entity disappeared".to_owned()))?;
        entity_meta.set_location(dst_arch_id, dst_row);

        Ok(None)
    }

    /// Removes component `T` from `entity`, returning it if present.
    ///
    /// Returns [`EngineError::NotFound`] if `entity` is not alive.
    pub fn remove<T: Component>(&mut self, entity: EntityId) -> EngineResult<Option<T>> {
        let meta = *self
            .entities
            .get(slot_from_entity(entity))
            .ok_or_else(|| EngineError::NotFound(format!("entity {entity:?} is not alive")))?;
        let src_arch_id = meta.archetype_id();
        let src_row = meta.row();
        let type_id = TypeId::of::<T>();

        let has_component = self
            .archetypes
            .get(src_arch_id)
            .is_some_and(|arch| arch.has_column_type(type_id));
        if !has_component {
            return Ok(None);
        }

        let dst_arch_id = self.get_or_create_remove_target::<T>(src_arch_id, type_id)?;
        let (src_arch, dst_arch) = borrow_two_mut(&mut self.archetypes, src_arch_id, dst_arch_id)?;

        let moved_entity = src_arch.swap_remove_entity_only(src_row)?;
        let dst_row = dst_arch.push_entity(entity);

        let mut removed_value: Option<T> = None;
        for src_col in src_arch.columns_mut() {
            let col_type = src_col.component_type_id();
            if col_type == type_id {
                let typed = src_col
                    .as_any_mut()
                    .downcast_mut::<TypedColumn<T>>()
                    .ok_or_else(|| {
                        EngineError::Internal("source column type mismatch on remove".to_owned())
                    })?;
                let (value, _, _) = typed.swap_remove(src_row).ok_or_else(|| {
                    EngineError::Internal("source column row out of bounds on remove".to_owned())
                })?;
                removed_value = Some(value);
            } else {
                let dst_idx = dst_arch.column_index(col_type).ok_or_else(|| {
                    EngineError::Internal(
                        "destination archetype missing preserved column on remove".to_owned(),
                    )
                })?;
                let dst_col = dst_arch.columns_mut().get_mut(dst_idx).ok_or_else(|| {
                    EngineError::Internal(
                        "destination archetype column index out of bounds on remove".to_owned(),
                    )
                })?;
                src_col.swap_remove_to_column(src_row, dst_col.as_mut())?;
            }
        }

        if let Some(moved) = moved_entity {
            let moved_meta = self
                .entities
                .get_mut(slot_from_entity(moved))
                .ok_or_else(|| {
                    EngineError::Internal(format!(
                        "swap-removed entity {moved:?} missing from slot map"
                    ))
                })?;
            moved_meta.set_row(src_row);
        }

        let entity_meta = self
            .entities
            .get_mut(slot_from_entity(entity))
            .ok_or_else(|| EngineError::Internal("removed entity disappeared".to_owned()))?;
        entity_meta.set_location(dst_arch_id, dst_row);

        Ok(removed_value)
    }

    /// Returns a shared reference to component `T` on `entity`, if alive and present.
    #[inline]
    pub fn get<T: Component>(&self, entity: EntityId) -> Option<&T> {
        let meta = self.entities.get(slot_from_entity(entity))?;
        self.archetypes
            .get(meta.archetype_id())?
            .column::<T>()?
            .get(meta.row())
    }

    /// Returns a mutable reference to component `T` on `entity`, stamping `changed_tick`.
    #[inline]
    pub fn get_mut<T: Component>(&mut self, entity: EntityId) -> Option<&mut T> {
        let meta = *self.entities.get(slot_from_entity(entity))?;
        let tick = self.current_tick;
        self.archetypes
            .get_mut(meta.archetype_id())?
            .column_mut::<T>()?
            .get_mut(meta.row(), tick)
    }

    /// Returns `true` if `entity` is alive and currently owns component `T`.
    #[inline]
    pub fn has<T: Component>(&self, entity: EntityId) -> bool {
        let Some(meta) = self.entities.get(slot_from_entity(entity)) else {
            return false;
        };
        self.archetypes
            .get(meta.archetype_id())
            .is_some_and(|arch| arch.has_column::<T>())
    }

    /// Returns `(added_tick, changed_tick)` for component `T` on `entity`, if present.
    #[inline]
    pub fn component_ticks<T: Component>(&self, entity: EntityId) -> Option<(Tick, Tick)> {
        let meta = self.entities.get(slot_from_entity(entity))?;
        self.archetypes
            .get(meta.archetype_id())?
            .column::<T>()?
            .row_ticks(meta.row())
    }

    /// Iterates over all live entities carrying component `T`.
    pub fn query<T: Component>(&self) -> impl Iterator<Item = (EntityId, &T)> {
        self.archetypes
            .iter()
            .filter_map(|arch| {
                let col = arch.column::<T>()?;
                Some(arch.entities().iter().copied().zip(col.values().iter()))
            })
            .flatten()
    }

    /// Iterates mutably over all live entities carrying component `T`, stamping
    /// `changed_tick` for every matching archetype column.
    pub fn query_mut<T: Component>(&mut self) -> impl Iterator<Item = (EntityId, &mut T)> {
        let tick = self.current_tick;
        self.archetypes
            .iter_mut()
            .filter_map(move |arch| {
                if !arch.has_column::<T>() {
                    return None;
                }
                let entity_count = arch.entities().len();
                if entity_count == 0 {
                    return None;
                }
                let (entities, values) = borrow_entities_and_col_mut::<T>(arch, tick)?;
                Some(entities.iter().copied().zip(values.iter_mut()))
            })
            .flatten()
    }

    /// Iterates over all live entities carrying both components `A` and `B`.
    pub fn query_pair<A: Component, B: Component>(
        &self,
    ) -> impl Iterator<Item = (EntityId, &A, &B)> {
        self.archetypes
            .iter()
            .filter_map(|arch| {
                let col_a = arch.column::<A>()?;
                let col_b = arch.column::<B>()?;
                Some(
                    arch.entities()
                        .iter()
                        .copied()
                        .zip(col_a.values().iter())
                        .zip(col_b.values().iter())
                        .map(|((entity, a), b)| (entity, a, b)),
                )
            })
            .flatten()
    }

    /// Iterates mutably over all live entities carrying both distinct components `A` and `B`.
    ///
    /// Stamps `changed_tick` for every matching archetype column. Returns
    /// [`EngineError::InvalidArgument`] if `A` and `B` are the same type.
    pub fn query_pair_mut<A: Component, B: Component>(
        &mut self,
    ) -> EngineResult<impl Iterator<Item = (EntityId, &mut A, &mut B)>> {
        if TypeId::of::<A>() == TypeId::of::<B>() {
            return Err(EngineError::InvalidArgument(
                "cannot mutably query the same component type twice".to_owned(),
            ));
        }
        let tick = self.current_tick;
        let mut chunks = Vec::new();
        for arch in &mut self.archetypes {
            if let Some((entities, values_a, values_b)) = arch.query_pair_mut_parts::<A, B>(tick)? {
                chunks.push(
                    entities
                        .iter()
                        .copied()
                        .zip(values_a.iter_mut())
                        .zip(values_b.iter_mut())
                        .map(|((entity, a), b)| (entity, a, b)),
                );
            }
        }
        Ok(chunks.into_iter().flatten())
    }

    /// Advances the world change tick by one and returns the new tick value.
    #[inline]
    pub fn advance_tick(&mut self) -> Tick {
        self.current_tick = self.current_tick.wrapping_add(1);
        self.current_tick
    }

    /// Returns the world's current change tick.
    #[inline]
    pub const fn current_tick(&self) -> Tick {
        self.current_tick
    }

    /// Returns the number of live entities currently stored in the world.
    #[inline]
    pub const fn len(&self) -> usize {
        self.entities.len()
    }

    /// Returns `true` if the world contains no live entities.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Returns the number of allocated archetypes (including the empty archetype).
    #[inline]
    pub fn archetype_count(&self) -> usize {
        self.archetypes.len()
    }

    /// Iterates over all live entity identifiers in archetype order.
    pub fn iter_entities(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.archetypes
            .iter()
            .flat_map(|arch| arch.entities().iter().copied())
    }

    /// Returns the highest slot index ever allocated, useful for dense per-entity scratch arrays.
    #[inline]
    pub(crate) fn slot_upper_bound(&self) -> usize {
        self.entities
            .iter()
            .map(|(h, _)| h.index() as usize + 1)
            .max()
            .unwrap_or(0)
    }

    fn get_or_create_add_target<T: Component>(
        &mut self,
        src_arch_id: ArchetypeId,
        type_id: TypeId,
    ) -> EngineResult<ArchetypeId> {
        if let Some(&target_id) = self.add_edges.get(&(src_arch_id, type_id)) {
            return Ok(target_id);
        }
        let src_arch = self
            .archetypes
            .get(src_arch_id)
            .ok_or_else(|| EngineError::Internal("source archetype missing".to_owned()))?;
        let new_sig = src_arch.signature().with::<T>();
        if let Some(&existing_id) = self.signature_to_archetype.get(&new_sig) {
            self.add_edges.insert((src_arch_id, type_id), existing_id);
            self.remove_edges
                .insert((existing_id, type_id), src_arch_id);
            return Ok(existing_id);
        }

        let mut columns: Vec<Box<dyn ComponentColumn>> = src_arch
            .columns()
            .iter()
            .map(|col| col.new_empty())
            .collect();
        columns.push(Box::new(TypedColumn::<T>::new()));

        let new_id = self.archetypes.len();
        let new_arch = Archetype::new(new_id, new_sig.clone(), columns)?;
        self.archetypes.push(new_arch);
        self.signature_to_archetype.insert(new_sig, new_id);
        self.add_edges.insert((src_arch_id, type_id), new_id);
        self.remove_edges.insert((new_id, type_id), src_arch_id);
        Ok(new_id)
    }

    fn get_or_create_remove_target<T: Component>(
        &mut self,
        src_arch_id: ArchetypeId,
        type_id: TypeId,
    ) -> EngineResult<ArchetypeId> {
        if let Some(&target_id) = self.remove_edges.get(&(src_arch_id, type_id)) {
            return Ok(target_id);
        }
        let src_arch = self
            .archetypes
            .get(src_arch_id)
            .ok_or_else(|| EngineError::Internal("source archetype missing".to_owned()))?;
        let new_sig = src_arch.signature().without::<T>();
        if let Some(&existing_id) = self.signature_to_archetype.get(&new_sig) {
            self.remove_edges
                .insert((src_arch_id, type_id), existing_id);
            self.add_edges.insert((existing_id, type_id), src_arch_id);
            return Ok(existing_id);
        }

        let columns: Vec<Box<dyn ComponentColumn>> = src_arch
            .columns()
            .iter()
            .filter(|col| col.component_type_id() != type_id)
            .map(|col| col.new_empty())
            .collect();

        let new_id = self.archetypes.len();
        let new_arch = Archetype::new(new_id, new_sig.clone(), columns)?;
        self.archetypes.push(new_arch);
        self.signature_to_archetype.insert(new_sig, new_id);
        self.remove_edges.insert((src_arch_id, type_id), new_id);
        self.add_edges.insert((new_id, type_id), src_arch_id);
        Ok(new_id)
    }
}

impl Default for World {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

fn borrow_two_mut(
    archetypes: &mut [Archetype],
    first: ArchetypeId,
    second: ArchetypeId,
) -> EngineResult<(&mut Archetype, &mut Archetype)> {
    if first == second {
        return Err(EngineError::Internal(
            "cannot migrate an entity to its current archetype".to_owned(),
        ));
    }
    if first < second {
        let (left, right) = archetypes.split_at_mut(second);
        let a = left.get_mut(first).ok_or_else(|| {
            EngineError::Internal("first archetype index out of bounds".to_owned())
        })?;
        let b = right.get_mut(0).ok_or_else(|| {
            EngineError::Internal("second archetype index out of bounds".to_owned())
        })?;
        Ok((a, b))
    } else {
        let (left, right) = archetypes.split_at_mut(first);
        let b = left.get_mut(second).ok_or_else(|| {
            EngineError::Internal("second archetype index out of bounds".to_owned())
        })?;
        let a = right.get_mut(0).ok_or_else(|| {
            EngineError::Internal("first archetype index out of bounds".to_owned())
        })?;
        Ok((a, b))
    }
}

fn borrow_entities_and_col_mut<T: Component>(
    arch: &mut Archetype,
    tick: Tick,
) -> Option<(&[EntityId], &mut [T])> {
    let idx = arch.column_index(TypeId::of::<T>())?;
    let (entities, columns) = archetype_split_mut(arch);
    let col = columns
        .get_mut(idx)?
        .as_any_mut()
        .downcast_mut::<TypedColumn<T>>()?;
    col.mark_all_changed(tick);
    Some((entities, col.values_mut()))
}

fn archetype_split_mut(arch: &mut Archetype) -> (&[EntityId], &mut [Box<dyn ComponentColumn>]) {
    // Delegate through a helper keeping Archetype fields private in archetype.rs.
    arch.entities_and_columns_mut()
}

/// Token referencing an entity queued via [`CommandBuffer::spawn`] before flush.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpawnToken(usize);

type DeferredAction = Box<dyn FnOnce(&mut World, &[EntityId]) -> EngineResult<()> + Send>;

enum Command {
    Spawn,
    Despawn(EntityId),
    Action(DeferredAction),
}

/// Deferred command queue for applying structural ECS mutations safely after queries.
#[derive(Default)]
pub struct CommandBuffer {
    commands: Vec<Command>,
    spawn_count: usize,
}

impl CommandBuffer {
    /// Creates an empty command buffer.
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues spawning a new empty entity and returns a token usable with [`Self::insert_spawned`].
    pub fn spawn(&mut self) -> SpawnToken {
        let token = SpawnToken(self.spawn_count);
        self.spawn_count += 1;
        self.commands.push(Command::Spawn);
        token
    }

    /// Queues despawning `entity` when flushed. Dead or stale entities are ignored on flush.
    pub fn despawn(&mut self, entity: EntityId) {
        self.commands.push(Command::Despawn(entity));
    }

    /// Queues inserting `component` onto an existing `entity` when flushed.
    ///
    /// If `entity` is no longer alive at flush time, the command is skipped.
    pub fn insert<T: Component>(&mut self, entity: EntityId, component: T) {
        self.commands
            .push(Command::Action(Box::new(move |world, _| {
                if !world.is_alive(entity) {
                    return Ok(());
                }
                let _ = world.insert(entity, component)?;
                Ok(())
            })));
    }

    /// Queues inserting `component` onto an entity created earlier in this same buffer.
    pub fn insert_spawned<T: Component>(&mut self, token: SpawnToken, component: T) {
        self.commands
            .push(Command::Action(Box::new(move |world, spawned| {
                let Some(&entity) = spawned.get(token.0) else {
                    return Err(EngineError::InvalidArgument(format!(
                        "spawn token {} has not been spawned during flush",
                        token.0
                    )));
                };
                if !world.is_alive(entity) {
                    return Ok(());
                }
                let _ = world.insert(entity, component)?;
                Ok(())
            })));
    }

    /// Queues removing component `T` from `entity` when flushed.
    ///
    /// If `entity` is no longer alive at flush time, the command is skipped.
    pub fn remove<T: Component>(&mut self, entity: EntityId) {
        self.commands
            .push(Command::Action(Box::new(move |world, _| {
                if !world.is_alive(entity) {
                    return Ok(());
                }
                let _ = world.remove::<T>(entity)?;
                Ok(())
            })));
    }

    /// Returns the number of queued commands.
    #[inline]
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Returns `true` if no commands are currently queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Drops all queued commands without executing them.
    pub fn clear(&mut self) {
        self.commands.clear();
        self.spawn_count = 0;
    }

    /// Executes all queued commands in FIFO order against `world` and clears the buffer.
    ///
    /// Returns the list of entities spawned during this flush in creation order.
    pub fn flush(&mut self, world: &mut World) -> EngineResult<Vec<EntityId>> {
        let commands = std::mem::take(&mut self.commands);
        let mut spawned = Vec::with_capacity(self.spawn_count);
        self.spawn_count = 0;
        for cmd in commands {
            match cmd {
                Command::Spawn => {
                    let entity = world.spawn()?;
                    spawned.push(entity);
                }
                Command::Despawn(entity) => {
                    let _ = world.despawn(entity)?;
                }
                Command::Action(action) => {
                    action(world, &spawned)?;
                }
            }
        }
        Ok(spawned)
    }
}
