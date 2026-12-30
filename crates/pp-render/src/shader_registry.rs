//! Transactional shader module registry supporting compile-before-destroy hot reload.

use std::collections::BTreeMap;

use pp_assets::AssetId;
use pp_base::{EngineError, EngineResult, fnv1a_64};
use pp_rhi::{RhiDevice, RhiShaderDesc, RhiShaderFormat, RhiShaderStage, ShaderHandle};

/// Read-only snapshot describing a registered shader module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderEntryInfo {
    /// Logical shader identifier supplied during registration.
    pub id: String,
    /// Deterministic asset identifier derived from `id` via `pp_assets::AssetId`.
    pub asset_id: AssetId,
    /// Target pipeline stage flags.
    pub stage: RhiShaderStage,
    /// Active compiled RHI shader handle, if currently compiled.
    pub handle: Option<ShaderHandle>,
    /// 64-bit FNV-1a fingerprint of the active WGSL source.
    pub source_hash: u64,
    /// Monotonic revision counter incremented on each successful hot reload.
    pub revision: u32,
}

#[derive(Clone, Debug)]
struct ShaderEntry {
    id: String,
    asset_id: AssetId,
    stage: RhiShaderStage,
    entry_point: String,
    wgsl_source: String,
    source_hash: u64,
    handle: Option<ShaderHandle>,
    revision: u32,
}

/// Manages WGSL shader sources and live [`ShaderHandle`] instances with
/// transactional compile-before-destroy hot reload and leak-free teardown.
#[derive(Default)]
pub struct ShaderRegistry {
    entries: BTreeMap<AssetId, ShaderEntry>,
}

impl ShaderRegistry {
    /// Creates an empty shader registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a shader using the default stage entry point (`vs_main`, `fs_main`, `cs_main`).
    pub fn register(
        &mut self,
        id: &str,
        wgsl_source: &str,
        stage: RhiShaderStage,
    ) -> EngineResult<AssetId> {
        let entry_point = default_entry_point(stage)?;
        self.register_with_entry(id, wgsl_source, stage, entry_point)
    }

    /// Registers a shader with an explicit entry-point name.
    pub fn register_with_entry(
        &mut self,
        id: &str,
        wgsl_source: &str,
        stage: RhiShaderStage,
        entry_point: &str,
    ) -> EngineResult<AssetId> {
        if id.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader id must be non-empty".into(),
            ));
        }
        if wgsl_source.is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader wgsl_source must be non-empty".into(),
            ));
        }
        if !stage.is_valid() || stage.is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader stage flags must be non-empty and valid".into(),
            ));
        }
        if entry_point.is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader entry_point must be non-empty".into(),
            ));
        }

        let asset_id = AssetId::from_path(id);
        if self.entries.contains_key(&asset_id) {
            return Err(EngineError::InvalidArgument(format!(
                "shader '{id}' is already registered"
            )));
        }

        self.entries.insert(
            asset_id,
            ShaderEntry {
                id: id.to_owned(),
                asset_id,
                stage,
                entry_point: entry_point.to_owned(),
                wgsl_source: wgsl_source.to_owned(),
                source_hash: fnv1a_64(wgsl_source.as_bytes()),
                handle: None,
                revision: 1,
            },
        );

        Ok(asset_id)
    }

    /// Compiles a registered shader on `device`, returning the live handle.
    ///
    /// Calling this on an already compiled shader returns the existing handle.
    pub fn compile(&mut self, id: &str, device: &mut dyn RhiDevice) -> EngineResult<ShaderHandle> {
        let asset_id = AssetId::from_path(id);
        let entry = self
            .entries
            .get_mut(&asset_id)
            .ok_or_else(|| EngineError::NotFound(format!("shader '{id}' is not registered")))?;
        if let Some(existing) = entry.handle {
            return Ok(existing);
        }
        let handle = compile_wgsl(device, entry.stage, &entry.wgsl_source, &entry.entry_point)?;
        entry.handle = Some(handle);
        Ok(handle)
    }

    /// Compiles all uncompiled shaders in deterministic order.
    ///
    /// A broken shader does not stop the others from compiling; the first error is returned
    /// once every entry was attempted.
    pub fn compile_all(&mut self, device: &mut dyn RhiDevice) -> EngineResult<usize> {
        let mut compiled = 0usize;
        let mut first_error: Option<EngineError> = None;
        for entry in self.entries.values_mut().filter(|e| e.handle.is_none()) {
            match compile_wgsl(device, entry.stage, &entry.wgsl_source, &entry.entry_point) {
                Ok(handle) => {
                    entry.handle = Some(handle);
                    compiled += 1;
                }
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
        first_error.map_or(Ok(compiled), Err)
    }

    /// Transactionally hot-reloads a registered shader on `device`.
    ///
    /// The new shader module is compiled BEFORE the old handle is destroyed.
    /// If compilation fails, the previous working handle, source, hash, and
    /// revision remain untouched. Returns `Ok(true)` if the shader was updated,
    /// or `Ok(false)` if the source hash matched the already-compiled shader.
    pub fn hot_reload(
        &mut self,
        id: &str,
        new_wgsl_source: &str,
        device: &mut dyn RhiDevice,
    ) -> EngineResult<bool> {
        let asset_id = AssetId::from_path(id);
        let entry = self
            .entries
            .get_mut(&asset_id)
            .ok_or_else(|| EngineError::NotFound(format!("shader '{id}' is not registered")))?;

        let new_hash = fnv1a_64(new_wgsl_source.as_bytes());
        if new_hash == entry.source_hash && entry.handle.is_some() {
            return Ok(false);
        }

        // Compile new module first so any error preserves the currently working shader.
        let new_handle = compile_wgsl(device, entry.stage, new_wgsl_source, &entry.entry_point)?;

        if let Some(old_handle) = entry.handle.take()
            && let Err(destroy_err) = device.destroy_shader_module(old_handle)
        {
            // Keep tracking the newly compiled handle cleanly and avoid silent leak.
            entry.handle = Some(new_handle);
            entry.wgsl_source = new_wgsl_source.to_owned();
            entry.source_hash = new_hash;
            entry.revision = entry.revision.saturating_add(1);
            return Err(destroy_err);
        }

        entry.handle = Some(new_handle);
        entry.wgsl_source = new_wgsl_source.to_owned();
        entry.source_hash = new_hash;
        entry.revision = entry.revision.saturating_add(1);
        Ok(true)
    }

    /// Returns the live [`ShaderHandle`] for `id`, if registered and compiled.
    pub fn get_handle(&self, id: &str) -> Option<ShaderHandle> {
        let asset_id = AssetId::from_path(id);
        self.entries.get(&asset_id).and_then(|entry| entry.handle)
    }

    /// Returns a read-only metadata snapshot for `id`.
    pub fn get_info(&self, id: &str) -> Option<ShaderEntryInfo> {
        let asset_id = AssetId::from_path(id);
        self.entries.get(&asset_id).map(|entry| ShaderEntryInfo {
            id: entry.id.clone(),
            asset_id: entry.asset_id,
            stage: entry.stage,
            handle: entry.handle,
            source_hash: entry.source_hash,
            revision: entry.revision,
        })
    }

    /// Returns the number of registered shader entries.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no shaders are registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of currently compiled live shader handles.
    pub fn live_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.handle.is_some())
            .count()
    }

    /// Destroys all live shader handles on `device`, guaranteeing zero leaks.
    ///
    /// Continues destroying remaining handles even if an individual destroy call
    /// fails, returning the first encountered error after full teardown.
    pub fn destroy_all(&mut self, device: &mut dyn RhiDevice) -> EngineResult<usize> {
        let mut destroyed = 0usize;
        let mut first_error: Option<EngineError> = None;

        for entry in self.entries.values_mut() {
            if let Some(handle) = entry.handle.take() {
                match device.destroy_shader_module(handle) {
                    Ok(()) => destroyed += 1,
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
        }

        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(destroyed)
    }
}

fn default_entry_point(stage: RhiShaderStage) -> EngineResult<&'static str> {
    if stage.contains(RhiShaderStage::COMPUTE) {
        Ok("cs_main")
    } else if stage.contains(RhiShaderStage::VERTEX) {
        Ok("vs_main")
    } else if stage.contains(RhiShaderStage::FRAGMENT) {
        Ok("fs_main")
    } else {
        Err(EngineError::InvalidArgument(
            "shader stage flags must include VERTEX, FRAGMENT, or COMPUTE".into(),
        ))
    }
}

fn compile_wgsl(
    device: &mut dyn RhiDevice,
    stage: RhiShaderStage,
    wgsl_source: &str,
    entry_point: &str,
) -> EngineResult<ShaderHandle> {
    let entry_len = u32::try_from(entry_point.len()).map_err(|_| {
        EngineError::InvalidArgument("shader entry_point length exceeds u32::MAX".into())
    })?;
    let desc = RhiShaderDesc::new(
        stage,
        RhiShaderFormat::Wgsl,
        wgsl_source.len() as u64,
        entry_len,
    );
    device.create_shader_module(&desc, wgsl_source.as_bytes(), entry_point)
}
