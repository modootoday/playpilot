//! Automatic Render Graph (DAG) with memory-aware topological scheduling, cycle
//! rejection, dead-pass and dead-write culling, transient VRAM aliasing, and
//! hazard-exact barrier emission.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use pp_base::{EngineError, EngineResult};
use pp_rhi::{
    BufferHandle, RhiBarrierKind, RhiBufferDesc, RhiClearColor, RhiColorAttachment, RhiCommand,
    RhiDepthAttachment, RhiDevice, RhiLoadOp, RhiRenderPassDesc, RhiStoreOp, RhiTextureDesc,
    RhiTextureUsage, TextureHandle,
};

/// Opaque handle referencing a resource node declared inside a [`RenderGraph`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GraphResourceId(pub u32);

/// Underlying GPU resource kind and descriptor stored in the render graph.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    /// Two-dimensional, array, or depth GPU texture.
    Texture {
        /// Allocation descriptor forwarded to [`RhiDevice::create_texture`].
        desc: RhiTextureDesc,
    },
    /// Linear GPU buffer.
    Buffer {
        /// Allocation descriptor forwarded to [`RhiDevice::create_buffer`].
        desc: RhiBufferDesc,
    },
}

/// Lifetime ownership classification of a graph resource.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ResourceStorage {
    /// Graph-managed transient resource eligible for lifetime memory aliasing.
    Transient,
    /// Caller-owned external resource (for example a swapchain backbuffer).
    External,
}

/// Full metadata describing a resource declared inside a [`RenderGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceDesc {
    /// Human-readable debug name for diagnostics.
    pub name: String,
    /// Texture or buffer descriptor.
    pub kind: ResourceKind,
    /// Transient (aliasable) or external ownership.
    pub storage: ResourceStorage,
    /// Estimated or exact GPU byte footprint.
    pub size_bytes: u64,
}

impl ResourceDesc {
    /// Creates a texture resource descriptor using checked byte estimation.
    pub fn texture(
        name: impl Into<String>,
        desc: RhiTextureDesc,
        storage: ResourceStorage,
    ) -> EngineResult<Self> {
        let size_bytes = desc
            .format
            .estimate_bytes(
                desc.width,
                desc.height,
                desc.depth_or_layers,
                desc.mip_levels,
                desc.sample_count,
            )
            .ok_or_else(|| {
                EngineError::InvalidArgument(
                    "invalid or overflowing texture descriptor for resource".into(),
                )
            })?;
        Ok(Self {
            name: name.into(),
            kind: ResourceKind::Texture { desc },
            storage,
            size_bytes,
        })
    }

    /// Creates a buffer resource descriptor.
    pub fn buffer(
        name: impl Into<String>,
        desc: RhiBufferDesc,
        storage: ResourceStorage,
    ) -> EngineResult<Self> {
        if desc.size_bytes == 0 {
            return Err(EngineError::InvalidArgument(
                "graph buffer size_bytes must be non-zero".into(),
            ));
        }
        Ok(Self {
            name: name.into(),
            kind: ResourceKind::Buffer { desc },
            storage,
            size_bytes: desc.size_bytes,
        })
    }
}

/// Pipeline execution domain of a render graph pass.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PassKind {
    /// Rasterization graphics pass with color/depth attachments.
    Graphics,
    /// Compute shader dispatch pass.
    Compute,
    /// Memory copy or layout transfer pass.
    Transfer,
}

/// Access mode declared by a pass on a [`GraphResourceId`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PassAccess {
    /// Read-only access (sampled texture, vertex/index/uniform/storage read).
    Read,
    /// Write-only access (render target clear+store, storage overwrite).
    Write,
    /// Combined read and write access (depth test+write, blending, in-place compute).
    ReadWrite,
}

impl PassAccess {
    /// Returns `true` if the access mutates the resource.
    #[inline]
    pub const fn is_write(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }
}

/// Pairs a graph resource handle with its pass access mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PassResourceAccess {
    /// Target resource handle.
    pub resource: GraphResourceId,
    /// Access mode performed by the pass.
    pub access: PassAccess,
}

impl PassResourceAccess {
    /// Creates a read-only access entry.
    #[inline]
    pub const fn read(resource: GraphResourceId) -> Self {
        Self {
            resource,
            access: PassAccess::Read,
        }
    }

    /// Creates a write-only access entry.
    #[inline]
    pub const fn write(resource: GraphResourceId) -> Self {
        Self {
            resource,
            access: PassAccess::Write,
        }
    }

    /// Creates a combined read-write access entry.
    #[inline]
    pub const fn read_write(resource: GraphResourceId) -> Self {
        Self {
            resource,
            access: PassAccess::ReadWrite,
        }
    }
}

/// Inclusive pass-index lifetime interval `[first_use, last_use]` of a live resource.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ResourceLifetime {
    /// Resource identifier.
    pub resource: GraphResourceId,
    /// Execution index of the first live pass touching this resource.
    pub first_use: usize,
    /// Execution index of the last live pass touching this resource.
    pub last_use: usize,
}

/// Physical alias pool slot assignment for one live transient resource.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AliasingAssignment {
    /// Transient resource assigned to this slot.
    pub resource: GraphResourceId,
    /// Index of the reusable physical memory slot.
    pub slot_index: usize,
    /// Logical byte size required by `resource`.
    pub size_bytes: u64,
    /// First execution index where this resource owns the slot.
    pub first_use: usize,
    /// Last execution index where this resource owns the slot.
    pub last_use: usize,
}

/// Memory footprint comparison between unaliased and lifetime-aliased transient allocations.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AliasingStats {
    /// Sum of all live transient resource sizes with no reuse.
    pub unaliased_bytes: u64,
    /// Sum of physical pool slot capacities after greedy lifetime aliasing.
    pub peak_aliased_bytes: u64,
    /// Total bytes saved (`unaliased_bytes - peak_aliased_bytes`).
    pub savings_bytes: u64,
    /// Fraction saved in `[0.0, 1.0]` (`0.0` if `unaliased_bytes == 0`).
    pub savings_ratio: f64,
    /// Number of distinct physical aliasing pool slots created.
    pub physical_slot_count: usize,
}

/// Memory hazard that makes a [`CompiledBarrier`] necessary.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BarrierHazard {
    /// A write must become visible to a later read.
    ReadAfterWrite,
    /// Earlier reads must finish before the contents are overwritten.
    WriteAfterRead,
    /// Two writes with no read in between must keep their order.
    WriteAfterWrite,
    /// Physical memory changes owner between two aliased transient resources.
    AliasHandoff,
}

/// Synchronization barrier scheduled before a compiled pass executes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CompiledBarrier {
    /// Execution index of the pass this barrier precedes.
    pub before_pass: usize,
    /// Resource synchronized by this barrier.
    pub resource: GraphResourceId,
    /// RHI pipeline barrier classification.
    pub kind: RhiBarrierKind,
    /// Hazard resolved by this barrier.
    pub hazard: BarrierHazard,
}

/// Topologically sorted, live pass metadata stored inside [`CompiledGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledPass {
    /// Execution order index (`0..compiled.passes.len()`).
    pub exec_index: usize,
    /// Original declaration index inside [`RenderGraph`].
    pub original_index: usize,
    /// Pass debug name.
    pub name: String,
    /// Graphics, compute, or transfer domain.
    pub kind: PassKind,
    /// Declared input accesses.
    pub inputs: Vec<PassResourceAccess>,
    /// Declared output accesses.
    pub outputs: Vec<PassResourceAccess>,
}

/// Compiled, validated, culled, and memory-aliased render graph ready for execution.
#[derive(Clone, Debug)]
pub struct CompiledGraph {
    /// All declared resource descriptors indexed by `GraphResourceId.0`.
    pub resources: Vec<ResourceDesc>,
    /// Live passes ordered in valid topological execution sequence.
    pub passes: Vec<CompiledPass>,
    /// Names of passes eliminated by dead-pass culling.
    pub culled_passes: Vec<String>,
    /// Lifetimes `[first_use, last_use]` for all live resources.
    pub lifetimes: Vec<ResourceLifetime>,
    /// Slot assignments for all live transient resources.
    pub aliasing: Vec<AliasingAssignment>,
    /// Aggregate memory savings achieved by transient aliasing.
    pub aliasing_stats: AliasingStats,
    /// Automatically emitted pipeline barriers ordered by `before_pass`.
    pub barriers: Vec<CompiledBarrier>,
}

impl CompiledGraph {
    /// Executes this compiled graph against `device`, guaranteeing zero leaked allocations.
    pub fn execute(&self, device: &mut dyn RhiDevice) -> EngineResult<GraphExecStats> {
        execute(self, device)
    }

    /// Looks up the computed lifetime for `resource`, if it is used by any live pass.
    pub fn lifetime_of(&self, resource: GraphResourceId) -> Option<ResourceLifetime> {
        self.lifetimes
            .iter()
            .copied()
            .find(|life| life.resource == resource)
    }

    /// Looks up the transient alias slot assignment for `resource`.
    pub fn aliasing_of(&self, resource: GraphResourceId) -> Option<AliasingAssignment> {
        self.aliasing
            .iter()
            .copied()
            .find(|entry| entry.resource == resource)
    }
}

/// Telemetry returned by [`execute`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GraphExecStats {
    /// Number of live passes executed.
    pub passes_executed: usize,
    /// Number of dead passes culled during compilation.
    pub passes_culled: usize,
    /// Number of barrier commands submitted after coalescing per pass.
    pub barriers_emitted: usize,
    /// Total [`RhiCommand`] entries submitted to the device.
    pub commands_submitted: usize,
    /// Transient textures allocated and released during execution.
    pub transient_textures_created: usize,
    /// Transient buffers allocated and released during execution.
    pub transient_buffers_created: usize,
    /// Total unaliased transient byte footprint.
    pub unaliased_bytes: u64,
    /// Peak aliased transient pool footprint.
    pub peak_aliased_bytes: u64,
    /// Bytes saved via transient memory aliasing.
    pub aliasing_savings_bytes: u64,
    /// Fraction of transient memory saved in `[0.0, 1.0]`.
    pub aliasing_savings_ratio: f64,
}

/// Predecessor sets of every pass, split by why the predecessor must run first.
struct Dependencies {
    /// Passes whose results are consumed.
    data: Vec<BTreeSet<usize>>,
    /// Every predecessor, including pure ordering constraints (WAR and WAW).
    all: Vec<BTreeSet<usize>>,
}

#[derive(Clone, Debug)]
struct PassDecl {
    name: String,
    kind: PassKind,
    inputs: Vec<PassResourceAccess>,
    outputs: Vec<PassResourceAccess>,
}

/// Declarative frame render graph builder compiled into a [`CompiledGraph`].
#[derive(Clone, Debug, Default)]
pub struct RenderGraph {
    resources: Vec<ResourceDesc>,
    passes: Vec<PassDecl>,
    explicit_sinks: BTreeSet<GraphResourceId>,
}

impl RenderGraph {
    /// Creates an empty render graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares a graph-managed transient texture eligible for aliasing.
    pub fn create_transient_texture(
        &mut self,
        name: impl Into<String>,
        desc: RhiTextureDesc,
    ) -> EngineResult<GraphResourceId> {
        let res = ResourceDesc::texture(name, desc, ResourceStorage::Transient)?;
        self.push_resource(res)
    }

    /// Declares a graph-managed transient buffer eligible for aliasing.
    pub fn create_transient_buffer(
        &mut self,
        name: impl Into<String>,
        desc: RhiBufferDesc,
    ) -> EngineResult<GraphResourceId> {
        let res = ResourceDesc::buffer(name, desc, ResourceStorage::Transient)?;
        self.push_resource(res)
    }

    /// Imports an externally owned resource (such as the presentation backbuffer).
    ///
    /// External resources written by any pass are automatically treated as graph sinks.
    pub fn import_external(&mut self, desc: ResourceDesc) -> EngineResult<GraphResourceId> {
        let mut external = desc;
        external.storage = ResourceStorage::External;
        self.push_resource(external)
    }

    /// Explicitly marks a resource as a graph output sink so writers stay live.
    pub fn mark_sink(&mut self, resource: GraphResourceId) -> EngineResult<()> {
        self.validate_resource(resource)?;
        self.explicit_sinks.insert(resource);
        Ok(())
    }

    /// Adds a render, compute, or transfer pass declaring its input and output accesses.
    pub fn add_pass(
        &mut self,
        name: impl Into<String>,
        kind: PassKind,
        inputs: Vec<PassResourceAccess>,
        outputs: Vec<PassResourceAccess>,
    ) -> EngineResult<usize> {
        let name = name.into();
        if name.is_empty() {
            return Err(EngineError::InvalidArgument(
                "render pass name must be non-empty".into(),
            ));
        }
        for access in inputs.iter().chain(outputs.iter()) {
            self.validate_resource(access.resource)?;
        }
        let pass_idx = self.passes.len();
        self.passes.push(PassDecl {
            name,
            kind,
            inputs,
            outputs,
        });
        Ok(pass_idx)
    }

    /// Compiles the declared DAG.
    ///
    /// Rejects cycles anywhere in the graph, culls passes whose results never reach a sink
    /// (including writes that are fully overwritten before being read), schedules the live
    /// passes in the topological order with the smaller transient footprint, and emits the
    /// barriers that order requires.
    pub fn compile(&self) -> EngineResult<CompiledGraph> {
        let accesses = self.merged_accesses()?;
        let declared = self.dependencies(&accesses, &vec![true; self.passes.len()]);
        let full_order = topological_order(&declared, |ready| ready.iter().next().copied())?;

        let live = self.live_passes(&accesses, &declared);
        let culled_passes = full_order
            .iter()
            .filter(|&&idx| !live[idx])
            .map(|&idx| self.passes[idx].name.clone())
            .collect();

        // Culled passes no longer relay ordering, so edges are derived again without them.
        let deps = self.dependencies(&accesses, &live);
        let is_live = |idx: &usize| live[*idx];
        let by_declaration: Vec<usize> =
            topological_order(&deps, |ready| ready.iter().next().copied())?
                .into_iter()
                .filter(is_live)
                .collect();
        let by_memory: Vec<usize> = self
            .memory_aware_order(&accesses, &deps, &live)?
            .into_iter()
            .filter(is_live)
            .collect();

        let declared_plan = self.plan(&by_declaration);
        let memory_plan = self.plan(&by_memory);
        let plan = if memory_plan.stats.peak_aliased_bytes < declared_plan.stats.peak_aliased_bytes
        {
            memory_plan
        } else {
            declared_plan
        };
        let barriers = emit_barriers(&self.resources, &plan.passes, &accesses, &plan.aliasing);

        Ok(CompiledGraph {
            resources: self.resources.clone(),
            passes: plan.passes,
            culled_passes,
            lifetimes: plan.lifetimes,
            aliasing: plan.aliasing,
            aliasing_stats: plan.stats,
            barriers,
        })
    }

    /// Collapses each pass to one access per resource, rejecting conflicting modes.
    fn merged_accesses(&self) -> EngineResult<Vec<AccessMap>> {
        self.passes
            .iter()
            .map(|pass| {
                let mut merged = AccessMap::new();
                for acc in pass.inputs.iter().chain(&pass.outputs) {
                    if let Some(previous) = merged.insert(acc.resource, acc.access)
                        && previous != acc.access
                    {
                        return Err(EngineError::InvalidArgument(format!(
                            "render graph conflict: pass '{}' declares conflicting access modes for resource {}",
                            pass.name, acc.resource.0
                        )));
                    }
                }
                Ok(merged)
            })
            .collect()
    }

    /// Marks passes that contribute to a sink through a chain of consumed results.
    fn live_passes(&self, accesses: &[AccessMap], deps: &Dependencies) -> Vec<bool> {
        let mut stack: Vec<usize> = Vec::new();
        for (index, desc) in self.resources.iter().enumerate() {
            let id = GraphResourceId(index as u32);
            if desc.storage == ResourceStorage::External || self.explicit_sinks.contains(&id) {
                // Earlier writers stay live only if a later mutator or reader consumes them.
                stack.extend(accesses.iter().rposition(|pass| writes(pass, id)));
            }
        }
        let mut live = vec![false; self.passes.len()];
        while let Some(pass) = stack.pop() {
            if !live[pass] {
                live[pass] = true;
                stack.extend(&deps.data[pass]);
            }
        }
        live
    }

    /// Derives predecessor sets between the `included` passes.
    ///
    /// Mutators of a resource are versioned in declaration order. A reader consumes the
    /// latest earlier version. Reading a transient before any writer is a forward reference
    /// to its first writer, while an external resource then still holds imported contents.
    fn dependencies(&self, accesses: &[AccessMap], included: &[bool]) -> Dependencies {
        let count = self.passes.len();
        let mut deps = Dependencies {
            data: vec![BTreeSet::new(); count],
            all: vec![BTreeSet::new(); count],
        };
        for (index, desc) in self.resources.iter().enumerate() {
            let id = GraphResourceId(index as u32);
            let users: Vec<(usize, PassAccess)> = accesses
                .iter()
                .enumerate()
                .filter(|(pass, _)| included[*pass])
                .filter_map(|(pass, map)| map.get(&id).map(|&access| (pass, access)))
                .collect();
            let mutators: Vec<(usize, PassAccess)> = users
                .iter()
                .copied()
                .filter(|(_, access)| access.is_write())
                .collect();

            for pair in mutators.windows(2) {
                let ((previous, _), (next, access)) = (pair[0], pair[1]);
                deps.all[next].insert(previous);
                if access == PassAccess::ReadWrite {
                    deps.data[next].insert(previous);
                }
            }
            for &(reader, _) in users.iter().filter(|(_, access)| !access.is_write()) {
                let later = mutators.partition_point(|&(mutator, _)| mutator < reader);
                let forward = later == 0 && desc.storage == ResourceStorage::Transient;
                let version = if forward {
                    Some(0)
                } else {
                    later.checked_sub(1)
                };
                if let Some(&(producer, _)) = version.and_then(|v| mutators.get(v)) {
                    deps.data[reader].insert(producer);
                    deps.all[reader].insert(producer);
                }
                // Keep the next version from clobbering what this reader observes.
                if let Some(&(next, _)) = mutators.get(version.map_or(0, |v| v + 1)) {
                    deps.all[next].insert(reader);
                }
            }
        }
        deps
    }

    /// Topological order that greedily minimizes live transient bytes at every step.
    fn memory_aware_order(
        &self,
        accesses: &[AccessMap],
        deps: &Dependencies,
        live: &[bool],
    ) -> EngineResult<Vec<usize>> {
        let mut remaining_users = vec![0_usize; self.resources.len()];
        for (map, _) in accesses.iter().zip(live).filter(|(_, live)| **live) {
            for id in map.keys() {
                remaining_users[id.0 as usize] += 1;
            }
        }
        let mut allocated = vec![false; self.resources.len()];
        topological_order(deps, |ready| {
            // Net growth of the live set if `pass` runs next: allocations minus releases.
            let growth = |pass: usize| -> i128 {
                accesses[pass]
                    .keys()
                    .map(|id| id.0 as usize)
                    .filter(|&id| self.resources[id].storage == ResourceStorage::Transient)
                    .map(|id| {
                        let bytes = i128::from(self.resources[id].size_bytes);
                        let acquired = if allocated[id] { 0 } else { bytes };
                        let released = if remaining_users[id] <= 1 { bytes } else { 0 };
                        acquired - released
                    })
                    .sum()
            };
            let next = ready
                .iter()
                .copied()
                .min_by_key(|&pass| (live[pass], growth(pass), pass))?;
            if live[next] {
                for id in accesses[next].keys() {
                    allocated[id.0 as usize] = true;
                    remaining_users[id.0 as usize] -= 1;
                }
            }
            Some(next)
        })
    }

    /// Computes lifetimes and transient aliasing for one execution order.
    fn plan(&self, order: &[usize]) -> SchedulePlan {
        let passes: Vec<CompiledPass> = order
            .iter()
            .enumerate()
            .map(|(exec_index, &original_index)| {
                let decl = &self.passes[original_index];
                CompiledPass {
                    exec_index,
                    original_index,
                    name: decl.name.clone(),
                    kind: decl.kind,
                    inputs: decl.inputs.clone(),
                    outputs: decl.outputs.clone(),
                }
            })
            .collect();
        let lifetimes = compute_lifetimes(&passes);
        let (aliasing, stats) = compute_transient_aliasing(&self.resources, &lifetimes);
        SchedulePlan {
            passes,
            lifetimes,
            aliasing,
            stats,
        }
    }

    fn push_resource(&mut self, desc: ResourceDesc) -> EngineResult<GraphResourceId> {
        let id = u32::try_from(self.resources.len()).map_err(|_| {
            EngineError::OutOfCapacity("render graph resource ID space exhausted".into())
        })?;
        self.resources.push(desc);
        Ok(GraphResourceId(id))
    }

    fn validate_resource(&self, id: GraphResourceId) -> EngineResult<()> {
        if (id.0 as usize) >= self.resources.len() {
            return Err(EngineError::NotFound(format!(
                "render graph resource {} does not exist",
                id.0
            )));
        }
        Ok(())
    }
}

/// Access mode of every resource a pass touches.
type AccessMap = BTreeMap<GraphResourceId, PassAccess>;

fn writes(accesses: &AccessMap, id: GraphResourceId) -> bool {
    accesses.get(&id).is_some_and(|access| access.is_write())
}

/// One candidate execution order with its derived memory plan.
struct SchedulePlan {
    passes: Vec<CompiledPass>,
    lifetimes: Vec<ResourceLifetime>,
    aliasing: Vec<AliasingAssignment>,
    stats: AliasingStats,
}

/// Kahn's algorithm with a caller-chosen pick among the currently ready passes.
fn topological_order(
    deps: &Dependencies,
    mut pick: impl FnMut(&BTreeSet<usize>) -> Option<usize>,
) -> EngineResult<Vec<usize>> {
    let count = deps.all.len();
    let mut successors = vec![Vec::new(); count];
    let mut blocked_by: Vec<usize> = deps.all.iter().map(BTreeSet::len).collect();
    for (pass, predecessors) in deps.all.iter().enumerate() {
        for &predecessor in predecessors {
            successors[predecessor].push(pass);
        }
    }
    let mut ready: BTreeSet<usize> = (0..count).filter(|&pass| blocked_by[pass] == 0).collect();
    let mut order = Vec::with_capacity(count);
    while let Some(pass) = pick(&ready) {
        ready.remove(&pass);
        order.push(pass);
        for &next in &successors[pass] {
            blocked_by[next] -= 1;
            if blocked_by[next] == 0 {
                ready.insert(next);
            }
        }
    }
    if order.len() != count {
        return Err(EngineError::InvalidArgument(
            "render graph contains a dependency cycle".into(),
        ));
    }
    Ok(order)
}

fn compute_lifetimes(passes: &[CompiledPass]) -> Vec<ResourceLifetime> {
    let mut map: BTreeMap<GraphResourceId, (usize, usize)> = BTreeMap::new();
    for pass in passes {
        for acc in pass.inputs.iter().chain(pass.outputs.iter()) {
            map.entry(acc.resource)
                .and_modify(|span| {
                    span.0 = span.0.min(pass.exec_index);
                    span.1 = span.1.max(pass.exec_index);
                })
                .or_insert((pass.exec_index, pass.exec_index));
        }
    }
    map.into_iter()
        .map(|(resource, (first_use, last_use))| ResourceLifetime {
            resource,
            first_use,
            last_use,
        })
        .collect()
}

/// Reusable physical allocation shared by transients with disjoint lifetimes.
#[derive(Default)]
struct AliasPoolSlot {
    capacity_bytes: u64,
    occupied: Vec<ResourceLifetime>,
}

impl AliasPoolSlot {
    fn is_free_during(&self, life: &ResourceLifetime) -> bool {
        self.occupied
            .iter()
            .all(|other| other.last_use < life.first_use || life.last_use < other.first_use)
    }
}

/// Places transients in the given order, growing the pool as little as possible each time.
fn pack_slots(items: &[(ResourceLifetime, u64)]) -> (Vec<AliasingAssignment>, Vec<AliasPoolSlot>) {
    let mut slots: Vec<AliasPoolSlot> = Vec::new();
    let mut assignments = Vec::with_capacity(items.len());
    for &(life, size_bytes) in items {
        let slot_index = slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.is_free_during(&life))
            .min_by_key(|(index, slot)| {
                let growth = size_bytes.saturating_sub(slot.capacity_bytes);
                let waste = slot.capacity_bytes.saturating_sub(size_bytes);
                (growth, waste, *index)
            })
            .map_or(slots.len(), |(index, _)| index);
        if slot_index == slots.len() {
            slots.push(AliasPoolSlot::default());
        }
        let slot = &mut slots[slot_index];
        slot.capacity_bytes = slot.capacity_bytes.max(size_bytes);
        slot.occupied.push(life);
        assignments.push(AliasingAssignment {
            resource: life.resource,
            slot_index,
            size_bytes,
            first_use: life.first_use,
            last_use: life.last_use,
        });
    }
    assignments.sort_by_key(|assignment| assignment.resource);
    (assignments, slots)
}

fn pool_bytes(slots: &[AliasPoolSlot]) -> u64 {
    slots
        .iter()
        .fold(0, |sum, slot| sum.saturating_add(slot.capacity_bytes))
}

fn compute_transient_aliasing(
    resources: &[ResourceDesc],
    lifetimes: &[ResourceLifetime],
) -> (Vec<AliasingAssignment>, AliasingStats) {
    let mut items: Vec<(ResourceLifetime, u64)> = lifetimes
        .iter()
        .filter_map(|&life| {
            let desc = resources.get(life.resource.0 as usize)?;
            (desc.storage == ResourceStorage::Transient).then_some((life, desc.size_bytes))
        })
        .collect();
    let unaliased_bytes = items
        .iter()
        .fold(0_u64, |sum, (_, size)| sum.saturating_add(*size));

    // Neither packing order wins on every graph, so keep whichever needs the smaller pool.
    items.sort_by_key(|(life, size)| (life.first_use, Reverse(*size), life.resource));
    let by_time = pack_slots(&items);
    items.sort_by_key(|(life, size)| (Reverse(*size), life.first_use, life.resource));
    let by_size = pack_slots(&items);
    let (assignments, slots) = if pool_bytes(&by_size.1) < pool_bytes(&by_time.1) {
        by_size
    } else {
        by_time
    };

    let peak_aliased_bytes = pool_bytes(&slots);
    let savings_bytes = unaliased_bytes.saturating_sub(peak_aliased_bytes);
    let savings_ratio = if unaliased_bytes > 0 {
        (savings_bytes as f64) / (unaliased_bytes as f64)
    } else {
        0.0
    };
    let stats = AliasingStats {
        unaliased_bytes,
        peak_aliased_bytes,
        savings_bytes,
        savings_ratio,
        physical_slot_count: slots.len(),
    };
    (assignments, stats)
}

/// Accesses of the current version of a resource that later passes may conflict with.
#[derive(Default)]
struct HazardState {
    writer: Option<PassKind>,
    /// Pass kinds that read the current version, in first-read order.
    readers: Vec<PassKind>,
}

impl HazardState {
    /// Records an access and returns the hazard that must be resolved before it.
    fn access(&mut self, kind: PassKind, access: PassAccess) -> Option<BarrierHazard> {
        let hazard = if access.is_write() && !self.readers.is_empty() {
            Some(BarrierHazard::WriteAfterRead)
        } else if self.writer.is_none() || self.readers.contains(&kind) {
            None
        } else if access == PassAccess::Write {
            Some(BarrierHazard::WriteAfterWrite)
        } else {
            Some(BarrierHazard::ReadAfterWrite)
        };
        if access.is_write() {
            self.writer = Some(kind);
            self.readers.clear();
        } else if !self.readers.contains(&kind) {
            self.readers.push(kind);
        }
        hazard
    }
}

fn barrier_kind(
    hazard: BarrierHazard,
    writer: Option<PassKind>,
    consumer: PassKind,
    resource: &ResourceKind,
) -> RhiBarrierKind {
    match (hazard, writer, consumer, resource) {
        (BarrierHazard::ReadAfterWrite, Some(PassKind::Compute), PassKind::Graphics, _) => {
            RhiBarrierKind::ComputeToGraphics
        }
        (BarrierHazard::ReadAfterWrite, _, _, ResourceKind::Texture { .. }) => {
            RhiBarrierKind::TextureWriteToSampled
        }
        (BarrierHazard::ReadAfterWrite, _, _, ResourceKind::Buffer { .. }) => {
            RhiBarrierKind::BufferWriteToRead
        }
        // The RHI has no narrower kind that orders reads or writes before an overwrite.
        _ => RhiBarrierKind::FullPipeline,
    }
}

fn emit_barriers(
    resources: &[ResourceDesc],
    passes: &[CompiledPass],
    accesses: &[AccessMap],
    aliasing: &[AliasingAssignment],
) -> Vec<CompiledBarrier> {
    let mut barriers = Vec::new();
    let mut states: BTreeMap<GraphResourceId, HazardState> = BTreeMap::new();
    let mut slot_owner: BTreeMap<usize, GraphResourceId> = BTreeMap::new();
    let slot_of: BTreeMap<GraphResourceId, usize> = aliasing
        .iter()
        .map(|assignment| (assignment.resource, assignment.slot_index))
        .collect();

    for pass in passes {
        for (&resource, &access) in &accesses[pass.original_index] {
            let state = states.entry(resource).or_default();
            let writer = state.writer;
            let mut hazard = state.access(pass.kind, access);
            if let Some(&slot) = slot_of.get(&resource)
                && slot_owner
                    .insert(slot, resource)
                    .is_some_and(|previous| previous != resource)
            {
                hazard = Some(BarrierHazard::AliasHandoff);
            }
            if let Some(hazard) = hazard {
                barriers.push(CompiledBarrier {
                    before_pass: pass.exec_index,
                    resource,
                    kind: barrier_kind(
                        hazard,
                        writer,
                        pass.kind,
                        &resources[resource.0 as usize].kind,
                    ),
                    hazard,
                });
            }
        }
    }
    barriers
}

/// Smallest set of RHI barrier commands covering `barriers`.
///
/// RHI barriers are global, so repeats are redundant and a full barrier subsumes the rest.
fn coalesce_barriers(barriers: &[CompiledBarrier]) -> Vec<RhiBarrierKind> {
    let mut kinds: Vec<RhiBarrierKind> = Vec::new();
    for barrier in barriers {
        if barrier.kind == RhiBarrierKind::FullPipeline {
            return vec![RhiBarrierKind::FullPipeline];
        }
        if !kinds.contains(&barrier.kind) {
            kinds.push(barrier.kind);
        }
    }
    kinds
}

/// Executes a [`CompiledGraph`] on `device`, allocating live resources and
/// releasing every temporary handle before returning (including on error).
pub fn execute(
    compiled: &CompiledGraph,
    device: &mut dyn RhiDevice,
) -> EngineResult<GraphExecStats> {
    let mut textures: BTreeMap<GraphResourceId, TextureHandle> = BTreeMap::new();
    let mut buffers: BTreeMap<GraphResourceId, BufferHandle> = BTreeMap::new();
    let mut transient_textures_created = 0usize;
    let mut transient_buffers_created = 0usize;
    let mut barriers_emitted = 0usize;

    let setup_result: EngineResult<Vec<RhiCommand>> = (|| {
        for life in &compiled.lifetimes {
            let desc = compiled
                .resources
                .get(life.resource.0 as usize)
                .ok_or_else(|| {
                    EngineError::Internal("compiled graph references missing resource".into())
                })?;
            match desc.kind {
                ResourceKind::Texture { desc: tex_desc } => {
                    let handle = device.create_texture(&tex_desc)?;
                    textures.insert(life.resource, handle);
                    if desc.storage == ResourceStorage::Transient {
                        transient_textures_created += 1;
                    }
                }
                ResourceKind::Buffer { desc: buf_desc } => {
                    let handle = device.create_buffer(&buf_desc)?;
                    buffers.insert(life.resource, handle);
                    if desc.storage == ResourceStorage::Transient {
                        transient_buffers_created += 1;
                    }
                }
            }
        }

        let mut commands = Vec::new();
        for pass in &compiled.passes {
            // Barriers are sorted by the pass they precede.
            let start = compiled
                .barriers
                .partition_point(|barrier| barrier.before_pass < pass.exec_index);
            let end = compiled
                .barriers
                .partition_point(|barrier| barrier.before_pass <= pass.exec_index);
            for kind in coalesce_barriers(&compiled.barriers[start..end]) {
                barriers_emitted += 1;
                commands.push(RhiCommand::Barrier(kind));
            }

            match pass.kind {
                PassKind::Graphics => {
                    let mut color_attachments = Vec::new();
                    let mut depth_attachment = None;
                    let mut seen_targets = BTreeSet::new();

                    for acc in pass.outputs.iter().chain(pass.inputs.iter()) {
                        if !acc.access.is_write() || !seen_targets.insert(acc.resource) {
                            continue;
                        }
                        let Some(res_desc) = compiled.resources.get(acc.resource.0 as usize) else {
                            continue;
                        };
                        let ResourceKind::Texture { desc: tex_desc } = res_desc.kind else {
                            continue;
                        };
                        if !tex_desc.usage.contains(RhiTextureUsage::RENDER_ATTACHMENT) {
                            continue;
                        }
                        let Some(&target) = textures.get(&acc.resource) else {
                            continue;
                        };
                        let load_op = match acc.access {
                            PassAccess::Write => RhiLoadOp::Clear,
                            PassAccess::ReadWrite | PassAccess::Read => RhiLoadOp::Load,
                        };
                        if tex_desc.format.is_depth() {
                            if depth_attachment.is_none() {
                                depth_attachment = Some(RhiDepthAttachment {
                                    target,
                                    load_op,
                                    store_op: RhiStoreOp::Store,
                                    clear_depth: 1.0,
                                });
                            }
                        } else {
                            color_attachments.push(RhiColorAttachment {
                                target,
                                load_op,
                                store_op: RhiStoreOp::Store,
                                clear_color: RhiClearColor::BLACK,
                            });
                        }
                    }

                    if !color_attachments.is_empty() || depth_attachment.is_some() {
                        commands.push(RhiCommand::BeginRenderPass(RhiRenderPassDesc {
                            color_attachments,
                            depth_attachment,
                        }));
                        commands.push(RhiCommand::EndPass);
                    }
                }
                PassKind::Compute => {
                    commands.push(RhiCommand::BeginComputePass);
                    commands.push(RhiCommand::EndPass);
                }
                PassKind::Transfer => {
                    commands.push(RhiCommand::Barrier(RhiBarrierKind::BufferWriteToRead));
                }
            }
        }

        Ok(commands)
    })();

    let submit_result = match setup_result {
        Ok(commands) => {
            let count = commands.len();
            device.submit_commands(&commands).map(|()| count)
        }
        Err(err) => Err(err),
    };

    // Always release every allocated handle, even if setup or submit failed.
    let mut cleanup_err: Option<EngineError> = None;
    for (_, handle) in textures {
        if let Err(err) = device.destroy_texture(handle)
            && cleanup_err.is_none()
        {
            cleanup_err = Some(err);
        }
    }
    for (_, handle) in buffers {
        if let Err(err) = device.destroy_buffer(handle)
            && cleanup_err.is_none()
        {
            cleanup_err = Some(err);
        }
    }

    let commands_submitted = submit_result?;
    if let Some(err) = cleanup_err {
        return Err(err);
    }

    Ok(GraphExecStats {
        passes_executed: compiled.passes.len(),
        passes_culled: compiled.culled_passes.len(),
        barriers_emitted,
        commands_submitted,
        transient_textures_created,
        transient_buffers_created,
        unaliased_bytes: compiled.aliasing_stats.unaliased_bytes,
        peak_aliased_bytes: compiled.aliasing_stats.peak_aliased_bytes,
        aliasing_savings_bytes: compiled.aliasing_stats.savings_bytes,
        aliasing_savings_ratio: compiled.aliasing_stats.savings_ratio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_rhi::{RhiBufferUsage, RhiTextureFormat};

    fn transient(graph: &mut RenderGraph, name: &str, size: u32) -> GraphResourceId {
        let usage = RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED;
        graph
            .create_transient_texture(
                name,
                RhiTextureDesc::new_2d(size, size, 1, RhiTextureFormat::Rgba8Unorm, usage),
            )
            .expect("transient")
    }

    fn external(graph: &mut RenderGraph, name: &str) -> GraphResourceId {
        let desc = RhiBufferDesc::new(256, RhiBufferUsage::STORAGE);
        graph
            .import_external(
                ResourceDesc::buffer(name, desc, ResourceStorage::External).expect("desc"),
            )
            .expect("external")
    }

    fn pass(
        graph: &mut RenderGraph,
        name: &str,
        kind: PassKind,
        reads: &[GraphResourceId],
        writes: &[GraphResourceId],
    ) {
        let inputs = reads.iter().copied().map(PassResourceAccess::read);
        let outputs = writes.iter().copied().map(PassResourceAccess::write);
        graph
            .add_pass(name, kind, inputs.collect(), outputs.collect())
            .expect("pass");
    }

    fn names(compiled: &CompiledGraph) -> Vec<&str> {
        compiled.passes.iter().map(|p| p.name.as_str()).collect()
    }

    fn hazards(compiled: &CompiledGraph, resource: GraphResourceId) -> Vec<BarrierHazard> {
        compiled
            .barriers
            .iter()
            .filter(|b| b.resource == resource)
            .map(|b| b.hazard)
            .collect()
    }

    #[test]
    fn overwritten_results_are_culled_but_loaded_results_stay_live() {
        let mut graph = RenderGraph::new();
        let color = transient(&mut graph, "Color", 64);
        let out = external(&mut graph, "Out");
        pass(&mut graph, "Wasted", PassKind::Graphics, &[], &[color]);
        pass(&mut graph, "Base", PassKind::Graphics, &[], &[color]);
        graph
            .add_pass(
                "Overlay",
                PassKind::Graphics,
                vec![],
                vec![PassResourceAccess::read_write(color)],
            )
            .expect("overlay");
        pass(&mut graph, "Present", PassKind::Graphics, &[color], &[out]);
        let compiled = graph.compile().expect("compile");
        assert_eq!(names(&compiled), ["Base", "Overlay", "Present"]);
        assert_eq!(compiled.culled_passes, ["Wasted"]);
    }

    #[test]
    fn culled_overwrite_still_leaves_readers_ordered_before_the_next_writer() {
        let mut graph = RenderGraph::new();
        let shared = transient(&mut graph, "Shared", 64);
        let a = external(&mut graph, "A");
        let b = external(&mut graph, "B");
        pass(&mut graph, "V0", PassKind::Graphics, &[], &[shared]);
        pass(&mut graph, "ReadV0", PassKind::Graphics, &[shared], &[a]);
        pass(&mut graph, "DeadV1", PassKind::Graphics, &[], &[shared]);
        pass(&mut graph, "V2", PassKind::Graphics, &[], &[shared]);
        pass(&mut graph, "ReadV2", PassKind::Graphics, &[shared], &[b]);
        let compiled = graph.compile().expect("compile");
        assert_eq!(names(&compiled), ["V0", "ReadV0", "V2", "ReadV2"]);
        assert_eq!(
            hazards(&compiled, shared),
            [
                BarrierHazard::ReadAfterWrite,
                BarrierHazard::WriteAfterRead,
                BarrierHazard::ReadAfterWrite
            ]
        );
    }

    #[test]
    fn history_reads_of_external_resources_run_before_the_update() {
        let mut graph = RenderGraph::new();
        let history = external(&mut graph, "History");
        let resolved = transient(&mut graph, "Resolved", 64);
        pass(
            &mut graph,
            "Resolve",
            PassKind::Compute,
            &[history],
            &[resolved],
        );
        pass(
            &mut graph,
            "Store",
            PassKind::Compute,
            &[resolved],
            &[history],
        );
        let compiled = graph.compile().expect("history is not a cycle");
        assert_eq!(names(&compiled), ["Resolve", "Store"]);
        assert_eq!(hazards(&compiled, history), [BarrierHazard::WriteAfterRead]);
    }

    #[test]
    fn repeated_reads_need_one_barrier_per_consuming_pipeline_kind() {
        let mut graph = RenderGraph::new();
        let depth = transient(&mut graph, "Depth", 64);
        let outs = ["O0", "O1", "O2"].map(|name| external(&mut graph, name));
        pass(&mut graph, "Prepass", PassKind::Graphics, &[], &[depth]);
        pass(
            &mut graph,
            "Raster0",
            PassKind::Graphics,
            &[depth],
            &[outs[0]],
        );
        pass(
            &mut graph,
            "Raster1",
            PassKind::Graphics,
            &[depth],
            &[outs[1]],
        );
        pass(
            &mut graph,
            "Compute",
            PassKind::Compute,
            &[depth],
            &[outs[2]],
        );
        let compiled = graph.compile().expect("compile");
        assert_eq!(
            hazards(&compiled, depth),
            [BarrierHazard::ReadAfterWrite; 2]
        );
    }

    #[test]
    fn scheduler_finishes_one_branch_before_starting_the_next() {
        let mut graph = RenderGraph::new();
        let big_a = transient(&mut graph, "BigA", 512);
        let big_b = transient(&mut graph, "BigB", 512);
        let small_a = transient(&mut graph, "SmallA", 64);
        let small_b = transient(&mut graph, "SmallB", 64);
        let out = external(&mut graph, "Out");
        // Declaration order would keep both large targets alive at the same time.
        pass(&mut graph, "DrawA", PassKind::Graphics, &[], &[big_a]);
        pass(&mut graph, "DrawB", PassKind::Graphics, &[], &[big_b]);
        pass(
            &mut graph,
            "ReduceA",
            PassKind::Compute,
            &[big_a],
            &[small_a],
        );
        pass(
            &mut graph,
            "ReduceB",
            PassKind::Compute,
            &[big_b],
            &[small_b],
        );
        pass(
            &mut graph,
            "Merge",
            PassKind::Compute,
            &[small_a, small_b],
            &[out],
        );
        let compiled = graph.compile().expect("compile");
        assert_eq!(
            names(&compiled),
            ["DrawA", "ReduceA", "DrawB", "ReduceB", "Merge"]
        );
        let big_bytes = 512 * 512 * 4;
        assert!(compiled.aliasing_stats.peak_aliased_bytes < 2 * big_bytes);
        assert_eq!(
            compiled.aliasing_of(big_a).map(|a| a.slot_index),
            compiled.aliasing_of(big_b).map(|a| a.slot_index)
        );
    }

    #[test]
    fn aliased_lifetimes_never_overlap_within_a_slot() {
        let mut graph = RenderGraph::new();
        let out = external(&mut graph, "Out");
        let targets: Vec<GraphResourceId> = (0..12_u32)
            .map(|i| transient(&mut graph, "T", 32 << (i * 7 % 4)))
            .collect();
        for i in 0..targets.len() {
            let reads: Vec<GraphResourceId> = [1, 3]
                .iter()
                .filter_map(|back| i.checked_sub(*back))
                .map(|j| targets[j])
                .collect();
            pass(&mut graph, "Step", PassKind::Compute, &reads, &[targets[i]]);
        }
        pass(&mut graph, "End", PassKind::Compute, &[targets[11]], &[out]);
        let compiled = graph.compile().expect("compile");
        for a in &compiled.aliasing {
            for b in &compiled.aliasing {
                if a.resource < b.resource && a.slot_index == b.slot_index {
                    assert!(a.last_use < b.first_use || b.last_use < a.first_use);
                }
            }
        }
        assert!(compiled.aliasing_stats.savings_ratio > 0.4);
    }
}
