//! Double-precision (`f64`) parent-child transform hierarchy propagation.

use pp_base::{EngineError, EngineResult, WorldTransform};

use crate::archetype::TypedColumn;
use crate::entity::EntityId;
use crate::world::World;

/// Parent link associating an entity with its parent in the transform hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Parent(pub EntityId);

/// Local-space transform component stored in double precision (`f64` position & rotation).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LocalTransform(pub WorldTransform);

impl LocalTransform {
    /// Creates a new local transform component.
    #[inline]
    pub const fn new(transform: WorldTransform) -> Self {
        Self(transform)
    }
}

impl From<WorldTransform> for LocalTransform {
    #[inline]
    fn from(transform: WorldTransform) -> Self {
        Self(transform)
    }
}

/// World-space transform component derived from propagating [`LocalTransform`] down the hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GlobalTransform(pub WorldTransform);

impl GlobalTransform {
    /// Creates a new global transform component.
    #[inline]
    pub const fn new(transform: WorldTransform) -> Self {
        Self(transform)
    }
}

impl From<WorldTransform> for GlobalTransform {
    #[inline]
    fn from(transform: WorldTransform) -> Self {
        Self(transform)
    }
}

const STATE_UNVISITED: u8 = 0;
const STATE_VISITING: u8 = 1;
const STATE_VISITED: u8 = 2;

/// Propagates [`LocalTransform`] components top-down through [`Parent`] relationships
/// into [`GlobalTransform`] using `f64` [`WorldTransform::compose_child`].
///
/// Detects cycles anywhere in the hierarchy before mutating any world state and
/// returns [`EngineError::InvalidArgument`] if a cycle is encountered.
/// Entities with [`LocalTransform`] that lack [`GlobalTransform`] receive one
/// automatically. Returns the number of entities updated.
pub fn propagate_transforms(world: &mut World) -> EngineResult<usize> {
    let mut entities: Vec<EntityId> = Vec::new();
    let mut locals: Vec<WorldTransform> = Vec::new();
    let mut parents: Vec<Option<EntityId>> = Vec::new();
    let mut has_global: Vec<bool> = Vec::new();
    let mut locations: Vec<(usize, usize)> = Vec::new();

    for arch in world.archetypes() {
        let Some(local_col) = arch.column::<LocalTransform>() else {
            continue;
        };
        let arch_entities = arch.entities();
        let arch_len = arch_entities.len();
        if arch_len == 0 {
            continue;
        }
        let arch_id = arch.id();
        let arch_locals = local_col.values();
        let arch_parents = arch.column::<Parent>().map(TypedColumn::values);
        let arch_has_global = arch.has_column::<GlobalTransform>();

        entities.reserve(arch_len);
        locals.reserve(arch_len);
        parents.reserve(arch_len);
        has_global.reserve(arch_len);
        locations.reserve(arch_len);

        for row in 0..arch_len {
            entities.push(arch_entities[row]);
            locals.push(arch_locals[row].0);
            parents.push(arch_parents.map(|ps| ps[row].0));
            has_global.push(arch_has_global);
            locations.push((arch_id, row));
        }
    }

    let count = entities.len();
    if count == 0 {
        return Ok(0);
    }

    let slot_bound = world.slot_upper_bound();
    let mut slot_to_node = vec![usize::MAX; slot_bound];
    for (node_idx, &entity) in entities.iter().enumerate() {
        let slot_idx = entity.index() as usize;
        if let Some(entry) = slot_to_node.get_mut(slot_idx) {
            *entry = node_idx;
        }
    }

    let mut parent_nodes: Vec<Option<usize>> = Vec::with_capacity(count);
    let mut external_parents: Vec<Option<WorldTransform>> = vec![None; count];

    for (node_idx, &maybe_parent) in parents.iter().enumerate() {
        let Some(parent_id) = maybe_parent else {
            parent_nodes.push(None);
            continue;
        };
        if parent_id == entities[node_idx] {
            return Err(EngineError::InvalidArgument(format!(
                "transform hierarchy cycle detected: entity {parent_id:?} is its own parent"
            )));
        }
        let slot_idx = parent_id.index() as usize;
        if let Some(&candidate) = slot_to_node.get(slot_idx)
            && candidate != usize::MAX
            && entities[candidate] == parent_id
        {
            parent_nodes.push(Some(candidate));
            continue;
        }
        parent_nodes.push(None);
        if let Some(parent_global) = world.get::<GlobalTransform>(parent_id) {
            external_parents[node_idx] = Some(parent_global.0);
        }
    }

    // Iterative topological DFS so deep chains cannot overflow the call stack.
    let mut state = vec![STATE_UNVISITED; count];
    let mut order: Vec<usize> = Vec::with_capacity(count);
    let mut chain: Vec<usize> = Vec::new();

    for start in 0..count {
        if state[start] == STATE_VISITED {
            continue;
        }
        let mut cursor = Some(start);
        while let Some(node) = cursor {
            match state[node] {
                STATE_VISITED => {
                    cursor = None;
                }
                STATE_VISITING => {
                    return Err(EngineError::InvalidArgument(format!(
                        "transform hierarchy cycle detected involving entity {:?}",
                        entities[node]
                    )));
                }
                _ => {
                    state[node] = STATE_VISITING;
                    chain.push(node);
                    cursor = parent_nodes[node];
                }
            }
        }
        while let Some(node) = chain.pop() {
            state[node] = STATE_VISITED;
            order.push(node);
        }
    }

    let mut globals: Vec<WorldTransform> = locals;
    for node in order {
        let local = globals[node];
        if let Some(parent_node) = parent_nodes[node] {
            globals[node] = globals[parent_node].compose_child(&local);
        } else if let Some(ext_parent) = external_parents[node] {
            globals[node] = ext_parent.compose_child(&local);
        }
    }

    let tick = world.current_tick();
    let mut missing_global: Vec<(EntityId, WorldTransform)> = Vec::new();
    {
        let archetypes = world.archetypes_mut();
        for node in 0..count {
            let computed = GlobalTransform(globals[node]);
            if has_global[node] {
                let (arch_id, row) = locations[node];
                if let Some(dst) = archetypes
                    .get_mut(arch_id)
                    .and_then(|arch| arch.column_mut::<GlobalTransform>())
                    .and_then(|col| col.get_mut(row, tick))
                {
                    *dst = computed;
                }
            } else {
                missing_global.push((entities[node], computed.0));
            }
        }
    }
    for (entity, transform) in missing_global {
        let _ = world.insert(entity, GlobalTransform(transform))?;
    }

    Ok(count)
}
