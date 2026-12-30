//! Deduplicating pipeline cache with shader-driven invalidation.

use pp_base::EngineResult;
use pp_rhi::{
    PipelineHandle, RhiDevice, RhiPipelineDesc, RhiRawHandle, ShaderHandle, to_raw_handle,
};

/// Lookup counters accumulated by a [`PipelineCache`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PipelineCacheStats {
    /// Requests served by an existing pipeline.
    pub hits: u64,
    /// Requests that compiled a new pipeline.
    pub misses: u64,
}

/// Returns one shared pipeline per distinct descriptor.
///
/// By default it holds [`pp_rhi`] handles, which [`get_or_create`](Self::get_or_create) compiles
/// and [`destroy_all`](Self::destroy_all) frees. `GpuSceneRenderer` keeps its reference-counted
/// pipelines in the same cache. A renderer holds a few dozen pipelines, so entries are compared field by field in
/// insertion order. That rules out hash collisions returning the wrong pipeline.
#[derive(Clone)]
pub struct PipelineCache<K = RhiPipelineDesc, P = PipelineHandle> {
    entries: Vec<(K, P)>,
    stats: PipelineCacheStats,
}

impl<K, P> Default for PipelineCache<K, P> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            stats: PipelineCacheStats::default(),
        }
    }
}

impl<K: PartialEq, P: Clone> PipelineCache<K, P> {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the pipeline stored for `key` and counts a hit if there is one.
    pub(crate) fn lookup(&mut self, key: &K) -> Option<P> {
        let (_, pipeline) = self.entries.iter().find(|(cached, _)| cached == key)?;
        self.stats.hits += 1;
        Some(pipeline.clone())
    }

    /// Stores a pipeline compiled after a failed [`lookup`](Self::lookup) and counts the miss.
    pub(crate) fn insert(&mut self, key: K, pipeline: P) {
        self.stats.misses += 1;
        self.entries.push((key, pipeline));
    }

    /// Takes out every entry whose key matches.
    pub(crate) fn remove_where(&mut self, matches: impl Fn(&K) -> bool) -> Vec<(K, P)> {
        self.entries
            .extract_if(.., |(key, _)| matches(key))
            .collect()
    }

    /// Number of live cached pipelines.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no pipeline is cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Hit and miss counters since creation.
    pub fn stats(&self) -> PipelineCacheStats {
        self.stats
    }
}

impl PipelineCache {
    /// Returns the pipeline matching `desc`, compiling it on first use.
    ///
    /// Descriptors with a valid `compute_shader` build compute pipelines. A failed
    /// compilation leaves the cache unchanged.
    pub fn get_or_create(
        &mut self,
        desc: &RhiPipelineDesc,
        device: &mut dyn RhiDevice,
    ) -> EngineResult<PipelineHandle> {
        if let Some(handle) = self.lookup(desc) {
            return Ok(handle);
        }
        let handle = if desc.compute_shader == RhiRawHandle::INVALID {
            device.create_render_pipeline(desc)?
        } else {
            device.create_compute_pipeline(desc)?
        };
        self.insert(*desc, handle);
        Ok(handle)
    }

    /// Destroys every pipeline built from `shader`, returning how many were removed.
    ///
    /// Call this with the previous handle after a shader hot reload succeeds.
    pub fn invalidate_shader(
        &mut self,
        shader: ShaderHandle,
        device: &mut dyn RhiDevice,
    ) -> EngineResult<usize> {
        let raw = to_raw_handle(shader);
        self.destroy_where(device, |desc| {
            [
                desc.vertex_shader,
                desc.fragment_shader,
                desc.compute_shader,
            ]
            .contains(&raw)
        })
    }

    /// Destroys every cached pipeline, returning how many were removed.
    pub fn destroy_all(&mut self, device: &mut dyn RhiDevice) -> EngineResult<usize> {
        self.destroy_where(device, |_| true)
    }

    /// Removes matching entries, attempting every destroy before returning the first error.
    fn destroy_where(
        &mut self,
        device: &mut dyn RhiDevice,
        matches: impl Fn(&RhiPipelineDesc) -> bool,
    ) -> EngineResult<usize> {
        let removed = self.remove_where(matches);
        let mut result = Ok(removed.len());
        for (_, handle) in removed {
            if let Err(err) = device.destroy_pipeline(handle)
                && result.is_ok()
            {
                result = Err(err);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ShaderRegistry;
    use pp_rhi::{NullRhiBackend, RhiCullMode, RhiShaderStage, RhiTextureFormat};

    const VS: &str = "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4(0.0); }";
    const FS: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4(1.0); }";
    const FS_EDITED: &str =
        "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4(0.5); }";

    fn desc(vs: ShaderHandle, fs: ShaderHandle, cull: RhiCullMode) -> RhiPipelineDesc {
        RhiPipelineDesc::graphics(
            to_raw_handle(vs),
            to_raw_handle(fs),
            RhiTextureFormat::Rgba16Float,
            RhiTextureFormat::Depth32Float,
            cull,
        )
    }

    #[test]
    fn identical_descriptors_share_one_pipeline_and_reload_rebuilds_only_users() {
        let mut device = NullRhiBackend::new();
        let mut shaders = ShaderRegistry::new();
        for (id, source, stage) in [
            ("vs", VS, RhiShaderStage::VERTEX),
            ("fs_a", FS, RhiShaderStage::FRAGMENT),
            ("fs_b", FS, RhiShaderStage::FRAGMENT),
        ] {
            shaders.register(id, source, stage).expect("register");
        }
        shaders.compile_all(&mut device).expect("compile");
        let vs = shaders.get_handle("vs").expect("vs");
        let fs_a = shaders.get_handle("fs_a").expect("fs_a");
        let fs_b = shaders.get_handle("fs_b").expect("fs_b");

        let mut cache = PipelineCache::new();
        let first = cache
            .get_or_create(&desc(vs, fs_a, RhiCullMode::Back), &mut device)
            .expect("create");
        let again = cache
            .get_or_create(&desc(vs, fs_a, RhiCullMode::Back), &mut device)
            .expect("reuse");
        assert_eq!(first, again);
        for variant in [
            desc(vs, fs_a, RhiCullMode::None),
            desc(vs, fs_b, RhiCullMode::Back),
        ] {
            cache.get_or_create(&variant, &mut device).expect("variant");
        }
        assert_eq!(cache.stats(), PipelineCacheStats { hits: 1, misses: 3 });

        assert!(
            shaders
                .hot_reload("fs_a", FS_EDITED, &mut device)
                .expect("reload")
        );
        assert_eq!(cache.invalidate_shader(fs_a, &mut device).expect("drop"), 2);
        assert_eq!(cache.len(), 1);

        assert_eq!(cache.destroy_all(&mut device).expect("teardown"), 1);
        shaders.destroy_all(&mut device).expect("teardown shaders");
        assert!(cache.is_empty());
        assert_eq!(
            device.live_resource_counts(),
            pp_rhi::RhiResourceCounts::default()
        );
    }
}
