//! Cascaded Shadow Maps (CSM) using the practical log/linear PSSM split scheme
//! and texel-snapped orthographic light projections.

use pp_base::{EngineError, EngineResult, Mat4, Vec3, Vec4};

/// Configuration controlling cascaded shadow map frustum partitioning.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CsmConfig {
    /// Number of shadow cascades (`1..=8`).
    pub cascades: u32,
    /// Camera near clip distance in meters (`> 0`).
    pub near: f32,
    /// Maximum shadow distance in meters (`> near`).
    pub max_far: f32,
    /// Blend between uniform linear (`0.0`) and logarithmic (`1.0`) splits.
    pub split_lambda: f32,
    /// Square resolution of each shadow cascade layer in texels.
    pub shadow_map_size: u32,
}

impl Default for CsmConfig {
    fn default() -> Self {
        Self {
            cascades: 4,
            near: 0.1,
            max_far: 200.0,
            split_lambda: 0.75,
            shadow_map_size: 2048,
        }
    }
}

/// Light-space orthographic bounds computed for a single cascade slice.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct OrthoExtents {
    /// Minimum `(x, y, z)` corner in light space after texel snapping.
    pub min: Vec3,
    /// Maximum `(x, y, z)` corner in light space after texel snapping.
    pub max: Vec3,
    /// Bounding sphere center in world space.
    pub center: Vec3,
    /// World-space width covered by one shadow-map texel.
    pub world_units_per_texel: f32,
}

/// Computed depth range and stabilized light projection for one shadow cascade.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CsmSplit {
    /// View-space near depth of this cascade.
    pub near: f32,
    /// View-space far depth of this cascade.
    pub far: f32,
    /// Texel-snapped orthographic projection extents.
    pub ortho_extents: OrthoExtents,
    /// World-to-light view matrix.
    pub light_view: Mat4,
    /// Orthographic light projection matrix.
    pub light_proj: Mat4,
}

/// Computes cascade split depths and texel-snapped orthographic bounds.
///
/// Uses the practical split scheme (PSSM):
/// `d_i = lambda * n * (f / n)^(i / N) + (1 - lambda) * (n + (f - n) * (i / N))`.
///
/// Frustum slices are fitted to a bounding sphere whose light-space `(x, y)`
/// center is snapped to multiples of `world_units_per_texel` to minimize shadow
/// edge swimming under camera rotation and translation.
pub fn compute_csm_splits(
    config: &CsmConfig,
    fov_y_rad: f32,
    aspect: f32,
    camera_view_inv: Mat4,
    sun_dir: Vec3,
) -> EngineResult<Vec<CsmSplit>> {
    compute_csm_splits_with_fit(config, fov_y_rad, aspect, camera_view_inv, sun_dir, false)
}

/// The built-in scene shader samples the following cascade during the final
/// tenth of the current split and requires an interior PCF footprint. This
/// renderer-specific fit keeps the public generic partition API unchanged.
#[cfg(any(feature = "gpu-renderer", feature = "webgpu"))]
pub(crate) fn compute_scene_csm_splits(
    config: &CsmConfig,
    fov_y_rad: f32,
    aspect: f32,
    camera_view_inv: Mat4,
    sun_dir: Vec3,
) -> EngineResult<Vec<CsmSplit>> {
    if config.shadow_map_size <= 16 {
        return Err(EngineError::InvalidArgument(
            "scene CSM resolution must exceed the filter guard".into(),
        ));
    }
    compute_csm_splits_with_fit(config, fov_y_rad, aspect, camera_view_inv, sun_dir, true)
}

fn compute_csm_splits_with_fit(
    config: &CsmConfig,
    fov_y_rad: f32,
    aspect: f32,
    camera_view_inv: Mat4,
    sun_dir: Vec3,
    scene_filter: bool,
) -> EngineResult<Vec<CsmSplit>> {
    validate_csm_inputs(config, fov_y_rad, aspect, &camera_view_inv, sun_dir)?;

    let light_dir = sun_dir.normalize();
    let up_hint = if light_dir.dot(Vec3::Y).abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };

    let cascade_count = config.cascades as usize;
    let ratio = config.max_far / config.near;
    let range = config.max_far - config.near;
    let half_tan_y = (fov_y_rad * 0.5).tan();
    let half_tan_x = half_tan_y * aspect;

    let mut splits = Vec::with_capacity(cascade_count);
    let mut prev_far = config.near;

    for i in 1..=config.cascades {
        let frac = (i as f32) / (config.cascades as f32);
        let far = if i == config.cascades {
            config.max_far
        } else {
            let log_split = config.near * ratio.powf(frac);
            let lin_split = config.near + range * frac;
            config.split_lambda * log_split + (1.0 - config.split_lambda) * lin_split
        };
        let slice_near = prev_far;
        let slice_far = far.max(slice_near + 1e-4);
        prev_far = slice_far;

        let fit_near = if scene_filter && i > 1 {
            (slice_near * 0.90).max(config.near)
        } else {
            slice_near
        };
        let corners = slice_frustum_corners_world(
            fit_near,
            slice_far,
            half_tan_x,
            half_tan_y,
            camera_view_inv,
        );

        let mut center = Vec3::ZERO;
        for c in &corners {
            center += *c;
        }
        center /= 8.0;

        let mut radius = 0.0_f32;
        for c in &corners {
            radius = radius.max((*c - center).length());
        }
        if scene_filter {
            // Receiver offset <= 2.6 + 1.2 texels, floor snap < 1 texel,
            // and the shader rejects the outer 3 texels. Reserve eight
            // texels per side in the final projection, before rounding.
            radius /= 1.0 - 16.0 / config.shadow_map_size as f32;
        }
        // Round up slightly to keep cascade extents steady across floating-point jitter.
        let radius = (radius * 16.0).ceil() / 16.0;
        let diameter = (radius * 2.0).max(1e-3);
        let world_units_per_texel = diameter / (config.shadow_map_size as f32);

        // Construct stabilized light view anchored at the origin so we can snap in light space.
        let light_view_origin = look_to_rh(Vec3::ZERO, -light_dir, up_hint);
        let mut center_ls = light_view_origin.transform_point3(center);
        center_ls.x = (center_ls.x / world_units_per_texel).floor() * world_units_per_texel;
        center_ls.y = (center_ls.y / world_units_per_texel).floor() * world_units_per_texel;

        let min_z = center_ls.z - radius * 2.0;
        let max_z = center_ls.z + radius * 2.0;
        let min = Vec3::new(center_ls.x - radius, center_ls.y - radius, min_z);
        let max = Vec3::new(center_ls.x + radius, center_ls.y + radius, max_z);

        let light_proj = orthographic_rh_zo(min.x, max.x, min.y, max.y, -max.z, -min.z);
        splits.push(CsmSplit {
            near: slice_near,
            far: slice_far,
            ortho_extents: OrthoExtents {
                min,
                max,
                center,
                world_units_per_texel,
            },
            light_view: light_view_origin,
            light_proj,
        });
    }

    Ok(splits)
}

fn validate_csm_inputs(
    config: &CsmConfig,
    fov_y_rad: f32,
    aspect: f32,
    camera_view_inv: &Mat4,
    sun_dir: Vec3,
) -> EngineResult<()> {
    if config.cascades == 0 || config.cascades > 8 {
        return Err(EngineError::InvalidArgument(
            "CSM cascades must be in range 1..=8".into(),
        ));
    }
    if !config.near.is_finite() || config.near <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "CSM near plane must be finite and positive".into(),
        ));
    }
    if !config.max_far.is_finite() || config.max_far <= config.near {
        return Err(EngineError::InvalidArgument(
            "CSM max_far must be finite and greater than near".into(),
        ));
    }
    if !(config.max_far / config.near).is_finite() {
        return Err(EngineError::InvalidArgument(
            "CSM max_far / near ratio must be finite".into(),
        ));
    }
    if !config.split_lambda.is_finite() || !(0.0..=1.0).contains(&config.split_lambda) {
        return Err(EngineError::InvalidArgument(
            "CSM split_lambda must be finite and in 0.0..=1.0".into(),
        ));
    }
    if config.shadow_map_size == 0 {
        return Err(EngineError::InvalidArgument(
            "CSM shadow_map_size must be non-zero".into(),
        ));
    }
    if !fov_y_rad.is_finite() || fov_y_rad <= 0.0 || fov_y_rad >= core::f32::consts::PI {
        return Err(EngineError::InvalidArgument(
            "CSM fov_y_rad must be in (0, pi)".into(),
        ));
    }
    if !aspect.is_finite() || aspect <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "CSM aspect ratio must be finite and positive".into(),
        ));
    }
    if !camera_view_inv.is_finite() {
        return Err(EngineError::InvalidArgument(
            "CSM camera_view_inv matrix must be finite".into(),
        ));
    }
    let dir_len_sq = sun_dir.length_squared();
    if !dir_len_sq.is_finite() || dir_len_sq <= 1e-10 {
        return Err(EngineError::InvalidArgument(
            "CSM sun_dir must be finite and non-zero".into(),
        ));
    }
    Ok(())
}

fn slice_frustum_corners_world(
    near: f32,
    far: f32,
    half_tan_x: f32,
    half_tan_y: f32,
    camera_view_inv: Mat4,
) -> [Vec3; 8] {
    let nx = near * half_tan_x;
    let ny = near * half_tan_y;
    let fx = far * half_tan_x;
    let fy = far * half_tan_y;

    let view_corners = [
        Vec3::new(-nx, -ny, -near),
        Vec3::new(nx, -ny, -near),
        Vec3::new(nx, ny, -near),
        Vec3::new(-nx, ny, -near),
        Vec3::new(-fx, -fy, -far),
        Vec3::new(fx, -fy, -far),
        Vec3::new(fx, fy, -far),
        Vec3::new(-fx, fy, -far),
    ];

    let mut world = [Vec3::ZERO; 8];
    for (dst, corner) in world.iter_mut().zip(view_corners.iter()) {
        *dst = camera_view_inv.transform_point3(*corner);
    }
    world
}

/// Normalizes `v`, returning `fallback` when it is degenerate or non-finite.
pub(crate) fn unit_or(v: Vec3, fallback: Vec3) -> Vec3 {
    let len_sq = v.length_squared();
    if len_sq > 1e-8 && len_sq.is_finite() {
        v / len_sq.sqrt()
    } else {
        fallback
    }
}

/// Right-handed view matrix looking from `eye` along `dir`.
pub(crate) fn look_to_rh(eye: Vec3, dir: Vec3, up: Vec3) -> Mat4 {
    let f = unit_or(dir, Vec3::NEG_Z);
    let s = unit_or(f.cross(up), Vec3::X);
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

fn orthographic_rh_zo(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    z_near: f32,
    z_far: f32,
) -> Mat4 {
    let rcp_width = 1.0 / (right - left);
    let rcp_height = 1.0 / (top - bottom);
    let rcp_depth = 1.0 / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(2.0 * rcp_width, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 * rcp_height, 0.0, 0.0),
        Vec4::new(0.0, 0.0, rcp_depth, 0.0),
        Vec4::new(
            -(right + left) * rcp_width,
            -(top + bottom) * rcp_height,
            z_near * rcp_depth,
            1.0,
        ),
    )
}
