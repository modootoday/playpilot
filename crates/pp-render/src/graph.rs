//! Automatic Render Graph (DAG) with topological sorting, cycle rejection,
//! dead-pass culling, transient VRAM aliasing, and barrier emission.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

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

/// Synchronization barrier scheduled before a compiled pass executes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CompiledBarrier {
    /// Execution index of the pass this barrier precedes.
    pub before_pass: usize,
    /// Resource synchronized by this barrier.
    pub resource: GraphResourceId,
    /// RHI pipeline barrier classification.
    pub kind: RhiBarrierKind,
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
    /// Number of pipeline barriers emitted.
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

struct DependencyGraph {
    adj: Vec<Vec<usize>>,
    rev_adj: Vec<Vec<usize>>,
    in_degree: Vec<usize>,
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

    /// Compiles the declared DAG: checks for cycles via Kahn's topological sort,
    /// culls dead passes unreachable from sinks, computes resource lifetimes,
    /// aliases transient memory slots, and emits automatic pipeline barriers.
    pub fn compile(&self) -> EngineResult<CompiledGraph> {
        let pass_count = self.passes.len();
        let deps = self.build_dependency_edges()?;

        // Step 1: Global Kahn topological sort (detects cycles anywhere in the DAG).
        let topo_order = kahn_topo_sort(pass_count, &deps.adj, deps.in_degree)?;

        // Step 2: Determine sink passes (explicit sinks + external resources written).
        let mut sinks = self.explicit_sinks.clone();
        for pass in &self.passes {
            for access in pass.inputs.iter().chain(pass.outputs.iter()) {
                if access.access.is_write()
                    && let Some(desc) = self.resources.get(access.resource.0 as usize)
                    && desc.storage == ResourceStorage::External
                {
                    sinks.insert(access.resource);
                }
            }
        }

        let mut live_flags = vec![false; pass_count];
        let mut queue = VecDeque::new();
        for (pass_idx, pass) in self.passes.iter().enumerate() {
            let writes_sink = pass
                .inputs
                .iter()
                .chain(pass.outputs.iter())
                .any(|acc| acc.access.is_write() && sinks.contains(&acc.resource));
            if writes_sink {
                live_flags[pass_idx] = true;
                queue.push_back(pass_idx);
            }
        }

        // Backward BFS from sink writers to keep all transitive producers live.
        while let Some(pass_idx) = queue.pop_front() {
            for &producer in &deps.rev_adj[pass_idx] {
                if !live_flags[producer] {
                    live_flags[producer] = true;
                    queue.push_back(producer);
                }
            }
        }

        let mut compiled_passes = Vec::new();
        let mut culled_passes = Vec::new();
        for &orig_idx in &topo_order {
            let decl = &self.passes[orig_idx];
            if live_flags[orig_idx] {
                let exec_index = compiled_passes.len();
                compiled_passes.push(CompiledPass {
                    exec_index,
                    original_index: orig_idx,
                    name: decl.name.clone(),
                    kind: decl.kind,
                    inputs: decl.inputs.clone(),
                    outputs: decl.outputs.clone(),
                });
            } else {
                culled_passes.push(decl.name.clone());
            }
        }

        // Step 3: Compute inclusive lifetimes [first_use, last_use] for live resources.
        let lifetimes = compute_lifetimes(&compiled_passes);

        // Step 4: Greedy first-fit transient memory aliasing pool.
        let (aliasing, aliasing_stats) = compute_transient_aliasing(&self.resources, &lifetimes);

        // Step 5: Automatic pipeline barrier emission (data hazards + alias handoffs).
        let barriers = emit_barriers(&self.resources, &compiled_passes, &aliasing);

        Ok(CompiledGraph {
            resources: self.resources.clone(),
            passes: compiled_passes,
            culled_passes,
            lifetimes,
            aliasing,
            aliasing_stats,
            barriers,
        })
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

    fn build_dependency_edges(&self) -> EngineResult<DependencyGraph> {
        let pass_count = self.passes.len();
        let mut adj_sets: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); pass_count];
        let mut rev_sets: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); pass_count];

        let mut pure_writers: BTreeMap<GraphResourceId, Vec<usize>> = BTreeMap::new();
        let mut rw_passes: BTreeMap<GraphResourceId, Vec<usize>> = BTreeMap::new();
        let mut readers: BTreeMap<GraphResourceId, Vec<usize>> = BTreeMap::new();

        for (pass_idx, pass) in self.passes.iter().enumerate() {
            let mut per_pass_read = BTreeSet::new();
            let mut per_pass_write = BTreeSet::new();
            let mut per_pass_rw = BTreeSet::new();

            for acc in pass.inputs.iter().chain(pass.outputs.iter()) {
                match acc.access {
                    PassAccess::Read => {
                        per_pass_read.insert(acc.resource);
                    }
                    PassAccess::Write => {
                        per_pass_write.insert(acc.resource);
                    }
                    PassAccess::ReadWrite => {
                        per_pass_rw.insert(acc.resource);
                    }
                }
            }

            // Reject conflicting duplicate access modes on the same (pass, resource).
            for &res in &per_pass_read {
                if per_pass_write.contains(&res) || per_pass_rw.contains(&res) {
                    return Err(EngineError::InvalidArgument(format!(
                        "render graph conflict: pass '{}' declares conflicting access modes for resource {}",
                        pass.name, res.0
                    )));
                }
            }
            for &res in &per_pass_write {
                if per_pass_rw.contains(&res) {
                    return Err(EngineError::InvalidArgument(format!(
                        "render graph conflict: pass '{}' declares conflicting access modes for resource {}",
                        pass.name, res.0
                    )));
                }
            }

            for res in per_pass_write {
                pure_writers.entry(res).or_default().push(pass_idx);
            }
            for res in per_pass_rw {
                rw_passes.entry(res).or_default().push(pass_idx);
            }
            for res in per_pass_read {
                readers.entry(res).or_default().push(pass_idx);
            }
        }

        let mut add_edge = |from: usize, to: usize| {
            adj_sets[from].insert(to);
            rev_sets[to].insert(from);
        };

        for res_idx in 0..self.resources.len() {
            let res = GraphResourceId(res_idx as u32);
            let writers = pure_writers.get(&res).map(Vec::as_slice).unwrap_or(&[]);
            let rws = rw_passes.get(&res).map(Vec::as_slice).unwrap_or(&[]);
            let rds = readers.get(&res).map(Vec::as_slice).unwrap_or(&[]);

            if rws.is_empty() && writers.len() == 1 {
                let w = writers[0];
                for &rd in rds {
                    add_edge(w, rd);
                }
                continue;
            }

            // Merge pure writers and read-write passes in declaration order to chain versions.
            let mut mutators: Vec<usize> = Vec::with_capacity(writers.len() + rws.len());
            mutators.extend_from_slice(writers);
            mutators.extend_from_slice(rws);
            mutators.sort_unstable();
            mutators.dedup();

            for pair in mutators.windows(2) {
                add_edge(pair[0], pair[1]);
            }

            if !mutators.is_empty() {
                for &rd in rds {
                    // Readers observe the latest preceding mutator, or the first mutator if
                    // declared earlier (which surfaces forward references and cycles cleanly).
                    let producer = mutators
                        .iter()
                        .copied()
                        .rev()
                        .find(|&m| m < rd)
                        .unwrap_or(mutators[0]);
                    add_edge(producer, rd);
                    // Preserve read-before-overwrite (WAR) so a subsequent mutator cannot
                    // clobber the resource version observed by `rd`.
                    if let Some(next_mutator) = mutators.iter().copied().find(|&m| m > producer)
                        && next_mutator != rd
                    {
                        add_edge(rd, next_mutator);
                    }
                }
            }
        }

        let mut adj = Vec::with_capacity(pass_count);
        let mut rev_adj = Vec::with_capacity(pass_count);
        let mut in_degree = vec![0usize; pass_count];

        for i in 0..pass_count {
            adj.push(adj_sets[i].iter().copied().collect());
            rev_adj.push(rev_sets[i].iter().copied().collect());
            in_degree[i] = rev_sets[i].len();
        }

        Ok(DependencyGraph {
            adj,
            rev_adj,
            in_degree,
        })
    }
}

fn kahn_topo_sort(
    pass_count: usize,
    adj: &[Vec<usize>],
    mut in_degree: Vec<usize>,
) -> EngineResult<Vec<usize>> {
    // Use BTreeSet for deterministic ordering when multiple passes are ready.
    let mut ready = BTreeSet::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.insert(idx);
        }
    }

    let mut order = Vec::with_capacity(pass_count);
    while let Some(node) = ready.pop_first() {
        order.push(node);
        for &next in &adj[node] {
            in_degree[next] = in_degree[next].saturating_sub(1);
            if in_degree[next] == 0 {
                ready.insert(next);
            }
        }
    }

    if order.len() != pass_count {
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

#[derive(Copy, Clone, Debug)]
struct AliasPoolSlot {
    capacity_bytes: u64,
    free_after_pass: usize,
}

fn compute_transient_aliasing(
    resources: &[ResourceDesc],
    lifetimes: &[ResourceLifetime],
) -> (Vec<AliasingAssignment>, AliasingStats) {
    let mut transient_items: Vec<(ResourceLifetime, u64)> = lifetimes
        .iter()
        .filter_map(|&life| {
            let desc = resources.get(life.resource.0 as usize)?;
            if desc.storage == ResourceStorage::Transient {
                Some((life, desc.size_bytes))
            } else {
                None
            }
        })
        .collect();

    transient_items.sort_by_key(|(life, size)| (life.first_use, Reverse(*size), life.resource.0));

    let mut unaliased_bytes = 0u64;
    let mut slots: Vec<AliasPoolSlot> = Vec::new();
    let mut assignments = Vec::with_capacity(transient_items.len());

    for (life, size_bytes) in transient_items {
        unaliased_bytes = unaliased_bytes.saturating_add(size_bytes);

        // Prefer the smallest free slot that already fits; otherwise grow the largest free slot.
        let mut best_fit: Option<(usize, u64)> = None;
        let mut largest_free: Option<(usize, u64)> = None;

        for (slot_idx, slot) in slots.iter().enumerate() {
            if slot.free_after_pass < life.first_use {
                if slot.capacity_bytes >= size_bytes {
                    match best_fit {
                        Some((_, cap)) if slot.capacity_bytes >= cap => {}
                        _ => best_fit = Some((slot_idx, slot.capacity_bytes)),
                    }
                }
                match largest_free {
                    Some((_, cap)) if slot.capacity_bytes >= cap => {}
                    _ => largest_free = Some((slot_idx, slot.capacity_bytes)),
                }
            }
        }

        let slot_index = if let Some((idx, _)) = best_fit {
            slots[idx].free_after_pass = life.last_use;
            idx
        } else if let Some((idx, _)) = largest_free {
            slots[idx].capacity_bytes = slots[idx].capacity_bytes.max(size_bytes);
            slots[idx].free_after_pass = life.last_use;
            idx
        } else {
            let idx = slots.len();
            slots.push(AliasPoolSlot {
                capacity_bytes: size_bytes,
                free_after_pass: life.last_use,
            });
            idx
        };

        assignments.push(AliasingAssignment {
            resource: life.resource,
            slot_index,
            size_bytes,
            first_use: life.first_use,
            last_use: life.last_use,
        });
    }

    let peak_aliased_bytes = slots
        .iter()
        .fold(0u64, |acc, slot| acc.saturating_add(slot.capacity_bytes));
    let savings_bytes = unaliased_bytes.saturating_sub(peak_aliased_bytes);
    let savings_ratio = if unaliased_bytes > 0 {
        (savings_bytes as f64) / (unaliased_bytes as f64)
    } else {
        0.0
    };

    assignments.sort_by_key(|a| a.resource.0);

    let stats = AliasingStats {
        unaliased_bytes,
        peak_aliased_bytes,
        savings_bytes,
        savings_ratio,
        physical_slot_count: slots.len(),
    };

    (assignments, stats)
}

fn emit_barriers(
    resources: &[ResourceDesc],
    passes: &[CompiledPass],
    aliasing: &[AliasingAssignment],
) -> Vec<CompiledBarrier> {
    let mut barriers = Vec::new();
    let mut last_state: BTreeMap<GraphResourceId, (PassKind, PassAccess)> = BTreeMap::new();
    let mut slot_last_owner: BTreeMap<usize, GraphResourceId> = BTreeMap::new();
    let alias_by_resource: BTreeMap<GraphResourceId, usize> = aliasing
        .iter()
        .map(|a| (a.resource, a.slot_index))
        .collect();

    for pass in passes {
        let mut emitted_for_pass: BTreeSet<GraphResourceId> = BTreeSet::new();
        let mut strongest_access: BTreeMap<GraphResourceId, PassAccess> = BTreeMap::new();
        for acc in pass.inputs.iter().chain(pass.outputs.iter()) {
            let res = acc.resource;
            let Some(desc) = resources.get(res.0 as usize) else {
                continue;
            };

            if let Some(&slot_idx) = alias_by_resource.get(&res) {
                if let Some(&prev_owner) = slot_last_owner.get(&slot_idx)
                    && prev_owner != res
                    && emitted_for_pass.insert(res)
                {
                    barriers.push(CompiledBarrier {
                        before_pass: pass.exec_index,
                        resource: res,
                        kind: RhiBarrierKind::FullPipeline,
                    });
                }
                slot_last_owner.insert(slot_idx, res);
            }

            if let Some(&(prev_kind, prev_access)) = last_state.get(&res)
                && (prev_access.is_write() || acc.access.is_write())
                && emitted_for_pass.insert(res)
            {
                let kind = if prev_kind == PassKind::Compute && pass.kind == PassKind::Graphics {
                    RhiBarrierKind::ComputeToGraphics
                } else {
                    match desc.kind {
                        ResourceKind::Texture { .. } => RhiBarrierKind::TextureWriteToSampled,
                        ResourceKind::Buffer { .. } => RhiBarrierKind::BufferWriteToRead,
                    }
                };
                barriers.push(CompiledBarrier {
                    before_pass: pass.exec_index,
                    resource: res,
                    kind,
                });
            }

            let merged = match strongest_access.get(&res).copied() {
                Some(existing) if existing.is_write() && !acc.access.is_write() => existing,
                _ => acc.access,
            };
            strongest_access.insert(res, merged);
        }

        for (res, access) in strongest_access {
            last_state.insert(res, (pass.kind, access));
        }
    }

    barriers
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

        let mut barriers_by_pass: BTreeMap<usize, Vec<RhiBarrierKind>> = BTreeMap::new();
        for barrier in &compiled.barriers {
            barriers_by_pass
                .entry(barrier.before_pass)
                .or_default()
                .push(barrier.kind);
        }

        let mut commands = Vec::new();
        for pass in &compiled.passes {
            if let Some(kinds) = barriers_by_pass.get(&pass.exec_index) {
                for &kind in kinds {
                    commands.push(RhiCommand::Barrier(kind));
                }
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
        barriers_emitted: compiled.barriers.len(),
        commands_submitted,
        transient_textures_created,
        transient_buffers_created,
        unaliased_bytes: compiled.aliasing_stats.unaliased_bytes,
        peak_aliased_bytes: compiled.aliasing_stats.peak_aliased_bytes,
        aliasing_savings_bytes: compiled.aliasing_stats.savings_bytes,
        aliasing_savings_ratio: compiled.aliasing_stats.savings_ratio,
    })
}
