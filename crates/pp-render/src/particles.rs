//! Zero-CPU GPU compute particle simulation configuration and buffer descriptors.

use pp_base::{EngineError, EngineResult, Vec3};
use pp_rhi::{RhiBufferDesc, RhiBufferUsage};

/// Byte size of one GPU particle state record (`position/age`, `velocity/life`,
/// `color`, `size/flags` — four 16-byte aligned `vec4<f32>` lanes).
pub const PARTICLE_STATE_STRIDE_BYTES: u64 = 64;

/// Byte size of one indirect draw argument struct (`vertex_count`,
/// `instance_count`, `first_vertex`, `first_instance`).
pub const PARTICLE_INDIRECT_ARGS_BYTES: u64 = 16;

/// Byte size of the GPU particle simulation uniform parameter block.
pub const PARTICLE_UNIFORM_BYTES: u64 = 64;

/// Configuration for a persistent GPU-driven particle emitter system.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GpuParticleConfig {
    /// Maximum simultaneous live particles allocated on the GPU.
    pub capacity: u32,
    /// Constant acceleration vector applied during compute integration (m/s^2).
    pub gravity: Vec3,
    /// Curl-noise turbulence strength multiplier.
    pub turbulence: f32,
    /// Emission rate in particles per second.
    pub spawn_rate: f32,
    /// Default maximum particle lifetime in seconds.
    pub max_lifetime_sec: f32,
    /// Number of compute shader invocations per workgroup.
    pub workgroup_size: u32,
}

impl GpuParticleConfig {
    /// Validates simulation configuration bounds before allocating GPU buffers.
    pub fn validate(&self) -> EngineResult<()> {
        if self.capacity == 0 {
            return Err(EngineError::InvalidArgument(
                "particle capacity must be non-zero".into(),
            ));
        }
        if !self.gravity.is_finite() {
            return Err(EngineError::InvalidArgument(
                "particle gravity must be finite".into(),
            ));
        }
        if !self.turbulence.is_finite() || self.turbulence < 0.0 {
            return Err(EngineError::InvalidArgument(
                "particle turbulence must be finite and non-negative".into(),
            ));
        }
        if !self.spawn_rate.is_finite() || self.spawn_rate < 0.0 {
            return Err(EngineError::InvalidArgument(
                "particle spawn_rate must be finite and non-negative".into(),
            ));
        }
        if !self.max_lifetime_sec.is_finite() || self.max_lifetime_sec <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "particle max_lifetime_sec must be finite and positive".into(),
            ));
        }
        if self.workgroup_size == 0 {
            return Err(EngineError::InvalidArgument(
                "particle workgroup_size must be non-zero".into(),
            ));
        }
        Ok(())
    }
}

impl Default for GpuParticleConfig {
    fn default() -> Self {
        Self {
            capacity: 65_536,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            turbulence: 0.35,
            spawn_rate: 4_096.0,
            max_lifetime_sec: 4.0,
            workgroup_size: 64,
        }
    }
}

/// Computes the 1D compute workgroup dispatch count covering `active_count`.
///
/// Returns `0` when either `active_count` or `workgroup_size` is `0`.
#[inline]
pub const fn compute_particle_dispatch(active_count: u32, workgroup_size: u32) -> u32 {
    if active_count == 0 || workgroup_size == 0 {
        return 0;
    }
    active_count.div_ceil(workgroup_size)
}

/// Set of RHI buffer descriptors required for ping-pong GPU compute particle simulation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ParticleBufferDesc {
    /// Structured array of particle state records (`PARTICLE_STATE_STRIDE_BYTES` each).
    pub state_buffer: RhiBufferDesc,
    /// Ping-pong alive index list A (`u32` per slot).
    pub alive_list_a: RhiBufferDesc,
    /// Ping-pong alive index list B (`u32` per slot).
    pub alive_list_b: RhiBufferDesc,
    /// Free-list ring buffer of dead particle indices (`u32` per slot).
    pub dead_list: RhiBufferDesc,
    /// Indirect draw argument buffer updated by compute shaders.
    pub indirect_draw_args: RhiBufferDesc,
    /// Uniform simulation parameter buffer updated once per frame.
    pub uniform_params: RhiBufferDesc,
}

impl ParticleBufferDesc {
    /// Generates all RHI buffer descriptors for `config` using checked byte math.
    pub fn from_config(config: &GpuParticleConfig) -> EngineResult<Self> {
        config.validate()?;
        let cap = u64::from(config.capacity);
        let state_bytes = cap
            .checked_mul(PARTICLE_STATE_STRIDE_BYTES)
            .ok_or_else(|| {
                EngineError::OutOfCapacity("particle state buffer size overflow".into())
            })?;
        let index_list_bytes = cap.checked_mul(4).ok_or_else(|| {
            EngineError::OutOfCapacity("particle index list buffer size overflow".into())
        })?;
        let list_usage =
            RhiBufferUsage::STORAGE | RhiBufferUsage::COPY_DST | RhiBufferUsage::COPY_SRC;

        Ok(Self {
            state_buffer: RhiBufferDesc::new(state_bytes, list_usage),
            alive_list_a: RhiBufferDesc::new(index_list_bytes, list_usage),
            alive_list_b: RhiBufferDesc::new(index_list_bytes, list_usage),
            dead_list: RhiBufferDesc::new(index_list_bytes, list_usage),
            indirect_draw_args: RhiBufferDesc::new(
                PARTICLE_INDIRECT_ARGS_BYTES,
                RhiBufferUsage::INDIRECT | RhiBufferUsage::STORAGE | RhiBufferUsage::COPY_DST,
            ),
            uniform_params: RhiBufferDesc::new(
                PARTICLE_UNIFORM_BYTES,
                RhiBufferUsage::UNIFORM | RhiBufferUsage::COPY_DST,
            ),
        })
    }

    /// Returns the total byte footprint of all particle simulation buffers.
    pub fn total_bytes(&self) -> u64 {
        self.state_buffer
            .size_bytes
            .saturating_add(self.alive_list_a.size_bytes)
            .saturating_add(self.alive_list_b.size_bytes)
            .saturating_add(self.dead_list.size_bytes)
            .saturating_add(self.indirect_draw_args.size_bytes)
            .saturating_add(self.uniform_params.size_bytes)
    }
}
