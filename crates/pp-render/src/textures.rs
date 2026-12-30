//! Deterministic seamless tileable PBR texture atlas generator.
//!
//! Produces a 6-layer `texture_2d_array`-ready atlas (albedo, tangent-space
//! normal, and ORM maps) with full mip chains delegated to
//! [`pp_assets::generate_rgba8_mipmaps`].

use pp_base::{EngineError, EngineResult, Vec3};

/// Total number of material layers in the built-in PBR texture atlas.
pub const MATERIAL_ATLAS_LAYERS: usize = 6;

/// Layer indices for the built-in PBR texture atlas.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MaterialAtlasId {
    /// Carved ashlar masonry blocks with weathered mortar seams and micro-cracks.
    #[default]
    WeatheredStone = 0,
    /// Rich dark soil blended with soft moss tufts and small pebbles.
    MossEarth = 1,
    /// Stratified horizontal metamorphic cliff ledges with fissures.
    SlateCliff = 2,
    /// Geometric inlaid sanctuary flagstones with antique bronze trim strips.
    FlagstoneBronze = 3,
    /// Brushed and hammered medieval plate armor steel with micro-pitting.
    HammeredSteel = 4,
    /// Interlaced warp/weft woven fabric with micro-occlusion troughs.
    WovenCloth = 5,
}

impl MaterialAtlasId {
    /// All atlas layers in canonical upload order (`0..6`).
    pub const ALL: [Self; MATERIAL_ATLAS_LAYERS] = [
        Self::WeatheredStone,
        Self::MossEarth,
        Self::SlateCliff,
        Self::FlagstoneBronze,
        Self::HammeredSteel,
        Self::WovenCloth,
    ];

    /// Converts a raw index into a layer id, falling back to `WeatheredStone`.
    pub const fn from_u32(index: u32) -> Self {
        match index {
            1 => Self::MossEarth,
            2 => Self::SlateCliff,
            3 => Self::FlagstoneBronze,
            4 => Self::HammeredSteel,
            5 => Self::WovenCloth,
            _ => Self::WeatheredStone,
        }
    }
}

/// CPU-side mipmapped PBR texture array ready for GPU upload.
///
/// Outer `Vec` indexes material layer (`0..layers`).
/// Middle `Vec` indexes mip level (`0..=log2(size)`).
/// Inner `Vec<u8>` holds tightly packed RGBA8 texels (`w * h * 4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbrTextureAtlasData {
    /// Base width and height of mip 0 for every layer (square power of two).
    pub size: u32,
    /// Number of material layers (`MATERIAL_ATLAS_LAYERS`).
    pub layers: usize,
    /// sRGB-encoded albedo RGBA8 mip chains per layer.
    pub albedo_mips: Vec<Vec<Vec<u8>>>,
    /// Tangent-space normal RGBA8 mip chains per layer (`(n * 0.5 + 0.5) * 255`).
    pub normal_mips: Vec<Vec<Vec<u8>>>,
    /// Packed ORM RGBA8 mip chains per layer (`R=AO, G=Roughness, B=Metallic, A=Height`).
    pub orm_mips: Vec<Vec<Vec<u8>>>,
}

impl PbrTextureAtlasData {
    /// Returns the number of mip levels per layer.
    pub fn mip_count(&self) -> usize {
        self.albedo_mips.first().map_or(0, Vec::len)
    }
}

/// Generates all 6 seamless tileable PBR material layers with full mip chains.
///
/// `size` must be a power of two in `4..=2048`.
pub fn generate_pbr_texture_atlas(size: u32) -> EngineResult<PbrTextureAtlasData> {
    if !size.is_power_of_two() || !(4..=2048).contains(&size) {
        return Err(EngineError::InvalidArgument(format!(
            "atlas size must be a power of two in 4..=2048, got {size}"
        )));
    }

    let mut albedo_mips = Vec::with_capacity(MATERIAL_ATLAS_LAYERS);
    let mut normal_mips = Vec::with_capacity(MATERIAL_ATLAS_LAYERS);
    let mut orm_mips = Vec::with_capacity(MATERIAL_ATLAS_LAYERS);

    for layer in MaterialAtlasId::ALL {
        let (albedo_base, normal_base, orm_base) = generate_layer_base(layer, size);
        let a_chain = pp_assets::generate_rgba8_mipmaps(size, size, &albedo_base)?;
        let n_chain = pp_assets::generate_rgba8_mipmaps(size, size, &normal_base)?;
        let o_chain = pp_assets::generate_rgba8_mipmaps(size, size, &orm_base)?;
        albedo_mips.push(a_chain);
        normal_mips.push(n_chain);
        orm_mips.push(o_chain);
    }

    Ok(PbrTextureAtlasData {
        size,
        layers: MATERIAL_ATLAS_LAYERS,
        albedo_mips,
        normal_mips,
        orm_mips,
    })
}

struct MaterialSample {
    albedo: [f32; 3],
    height: f32,
    ao: f32,
    roughness: f32,
    metallic: f32,
}

fn generate_layer_base(layer: MaterialAtlasId, size: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let side = size as usize;
    let count = side * side;
    let mut heights = vec![0.0_f32; count];
    let mut albedo = vec![0_u8; count * 4];
    let mut orm = vec![0_u8; count * 4];
    let inv = 1.0 / side as f32;

    let normal_strength = match layer {
        MaterialAtlasId::WeatheredStone => 3.4,
        MaterialAtlasId::MossEarth => 2.8,
        MaterialAtlasId::SlateCliff => 4.0,
        MaterialAtlasId::FlagstoneBronze => 3.0,
        MaterialAtlasId::HammeredSteel => 1.8,
        MaterialAtlasId::WovenCloth => 2.6,
    };

    for y in 0..side {
        let v = (y as f32 + 0.5) * inv;
        for x in 0..side {
            let u = (x as f32 + 0.5) * inv;
            let sample = match layer {
                MaterialAtlasId::WeatheredStone => sample_weathered_stone(u, v),
                MaterialAtlasId::MossEarth => sample_moss_earth(u, v),
                MaterialAtlasId::SlateCliff => sample_slate_cliff(u, v),
                MaterialAtlasId::FlagstoneBronze => sample_flagstone_bronze(u, v),
                MaterialAtlasId::HammeredSteel => sample_hammered_steel(u, v),
                MaterialAtlasId::WovenCloth => sample_woven_cloth(u, v),
            };
            let idx = y * side + x;
            heights[idx] = sample.height.clamp(0.0, 1.0);
            let p = idx * 4;
            for (channel, linear) in sample.albedo.into_iter().enumerate() {
                albedo[p + channel] = to_u8(linear_to_srgb(linear));
            }
            albedo[p + 3] = 255;

            orm[p] = to_u8(sample.ao);
            orm[p + 1] = to_u8(sample.roughness);
            orm[p + 2] = to_u8(sample.metallic);
            orm[p + 3] = to_u8(heights[idx]);
        }
    }

    let normals = height_to_normal_rgba8(&heights, side, normal_strength);
    (albedo, normals, orm)
}

fn sample_weathered_stone(u: f32, v: f32) -> MaterialSample {
    let rows = 4.0_f32;
    let cols = 4.0_f32;
    let fy = v * rows;
    let row = fy.floor() as i32;
    let stagger = if row.rem_euclid(2) == 0 { 0.0 } else { 0.5 };
    let fx = u * cols + stagger;
    let col = fx.floor() as i32;
    let local_x = fx.fract();
    let local_y = fy.fract();

    let cell_seed = tile_hash2(col, row, cols as i32, rows as i32, 11);
    let wobble = (periodic_fbm(u, v, 8, 23) - 0.5) * 0.032;
    let mortar_x = edge_groove(local_x + wobble, 0.045, 0.085);
    let mortar_y = edge_groove(local_y - wobble, 0.055, 0.095);
    let block_mask = mortar_x.min(mortar_y);

    let macro_n = periodic_fbm(u, v, 6, 37);
    let micro_n = periodic_fbm(u, v, 24, 59);
    let crack_field = (periodic_fbm(u, v, 12, 71) - 0.5).abs();
    // Hairline cracks open only in weathered patches instead of tracing every noise contour.
    let weathering = smoothstep(0.50, 0.64, periodic_fbm(u, v, 5, 83));
    let crack_depth = (1.0 - smoothstep(0.003, 0.018, crack_field)) * weathering;
    let crack = 1.0 - crack_depth;

    let tone = 0.78 + cell_seed * 0.28 + (macro_n - 0.5) * 0.16 + (micro_n - 0.5) * 0.10;
    let mut r = 0.44 * tone;
    let mut g = 0.42 * tone;
    let mut b = 0.38 * tone;

    // Slight mossy dust inside horizontal mortar seams.
    let moss = smoothstep(0.45, 0.85, macro_n) * (1.0 - block_mask) * 0.42;
    r = lerp(r, 0.20, moss);
    g = lerp(g, 0.27, moss);
    b = lerp(b, 0.16, moss);

    // Mortar darkening and crack darkening.
    let seam_shade = lerp(0.60, 1.0, block_mask) * lerp(0.62, 1.0, crack);
    r *= seam_shade;
    g *= seam_shade;
    b *= seam_shade;

    let height = block_mask * (0.62 + macro_n * 0.22 + micro_n * 0.16) - crack_depth * 0.26;
    let ao = lerp(0.38, 1.0, block_mask) * lerp(0.52, 1.0, crack) * (0.86 + micro_n * 0.14);
    let roughness = clamp01(0.70 + (1.0 - block_mask) * 0.20 + (micro_n - 0.5) * 0.16);

    MaterialSample {
        albedo: [r, g, b],
        height,
        ao,
        roughness,
        metallic: 0.02,
    }
}

fn sample_moss_earth(u: f32, v: f32) -> MaterialSample {
    let macro_n = periodic_fbm(u, v, 4, 101);
    let mid_n = periodic_fbm(u, v, 12, 131);
    let fine_n = periodic_fbm(u, v, 32, 157);
    let pebbles = periodic_worley_ridge(u, v, 12, 179);

    let moss_mask = smoothstep(0.38, 0.68, macro_n * 0.72 + mid_n * 0.28);
    let soil_r = 0.21 + mid_n * 0.09 + fine_n * 0.05;
    let soil_g = 0.16 + mid_n * 0.07 + fine_n * 0.04;
    let soil_b = 0.11 + mid_n * 0.05 + fine_n * 0.03;

    let moss_r = 0.16 + fine_n * 0.09;
    let moss_g = 0.31 + mid_n * 0.10 + fine_n * 0.08;
    let moss_b = 0.12 + fine_n * 0.05;

    let pebble_mask = smoothstep(0.78, 0.94, pebbles) * (1.0 - moss_mask * 0.7);
    let r = lerp(lerp(soil_r, moss_r, moss_mask), 0.39, pebble_mask);
    let g = lerp(lerp(soil_g, moss_g, moss_mask), 0.37, pebble_mask);
    let b = lerp(lerp(soil_b, moss_b, moss_mask), 0.33, pebble_mask);

    let height = 0.28 + moss_mask * 0.34 + mid_n * 0.18 + fine_n * 0.12 + pebble_mask * 0.18;
    let ao = clamp01(0.55 + height * 0.45 - (1.0 - mid_n) * 0.12);
    let roughness = clamp01(0.84 + moss_mask * 0.09 - pebble_mask * 0.24 + (fine_n - 0.5) * 0.08);

    MaterialSample {
        albedo: [r, g, b],
        height,
        ao,
        roughness,
        metallic: 0.0,
    }
}

fn sample_slate_cliff(u: f32, v: f32) -> MaterialSample {
    let warp =
        (periodic_fbm(u, v, 3, 211) - 0.5) * 0.30 + (periodic_fbm(u, v, 9, 223) - 0.5) * 0.09;
    let strata_coord = (v + warp).rem_euclid(1.0);
    let strata_a = (strata_coord * core::f32::consts::TAU * 6.0).sin() * 0.5 + 0.5;
    let strata_b = (strata_coord * core::f32::consts::TAU * 13.0 + 1.4).sin() * 0.5 + 0.5;
    let strata = strata_a * 0.65 + strata_b * 0.35;

    let breakup = periodic_fbm(u, v, 7, 251);
    let ledge = smoothstep(0.18, 0.62, strata * 0.70 + breakup * 0.34);
    let fissure_v = smoothstep(0.03, 0.14, strata_a);
    let fine_n = periodic_fbm(u, v, 20, 239);
    let vein = smoothstep(0.76, 0.90, periodic_fbm(u, v, 8, 263));

    let base_l = 0.21 + ledge * 0.18 + (fine_n - 0.5) * 0.08;
    let mut r = base_l * 0.94;
    let mut g = base_l * 0.97;
    let mut b = base_l * 1.05;

    // Subtle warm ochre/iron mineral streak along ledge fractures.
    r = lerp(r, 0.36, vein * 0.24);
    g = lerp(g, 0.32, vein * 0.20);
    b = lerp(b, 0.28, vein * 0.16);

    let shade = lerp(0.62, 1.0, fissure_v.max(breakup));
    r *= shade;
    g *= shade;
    b *= shade;

    let height = ledge * 0.68 + fine_n * 0.22 - (1.0 - fissure_v) * 0.24;
    let ao = clamp01(lerp(0.36, 1.0, fissure_v) * (0.78 + ledge * 0.22));
    let roughness = clamp01(0.68 + (1.0 - ledge) * 0.18 + (fine_n - 0.5) * 0.14);

    MaterialSample {
        albedo: [r, g, b],
        height,
        ao,
        roughness,
        metallic: 0.04,
    }
}

fn sample_flagstone_bronze(u: f32, v: f32) -> MaterialSample {
    let tiles = 4.0_f32;
    let fx = u * tiles;
    let fy = v * tiles;
    let tx = fx.floor() as i32;
    let ty = fy.floor() as i32;
    let lx = fx.fract();
    let ly = fy.fract();

    let cell_seed = tile_hash2(tx, ty, tiles as i32, tiles as i32, 307);
    let stone_n = periodic_fbm(u, v, 16, 331);
    let fine_n = periodic_fbm(u, v, 32, 353);

    // Outer recessed seam between flagstones.
    let outer_edge = lx.min(1.0 - lx).min(ly.min(1.0 - ly));
    let seam = smoothstep(0.025, 0.055, outer_edge);

    // Inner inlaid bronze square border + diamond sanctuary motif.
    let dx = (lx - 0.5).abs();
    let dy = (ly - 0.5).abs();
    let square_ring = 1.0 - smoothstep(0.018, 0.036, (dx.max(dy) - 0.36).abs());
    let diamond_ring = 1.0 - smoothstep(0.016, 0.034, ((dx + dy) - 0.28).abs());
    let bronze_mask = square_ring.max(diamond_ring) * seam;

    let stone_tone = 0.78 + cell_seed * 0.22 + (stone_n - 0.5) * 0.14;
    let stone_r = 0.38 * stone_tone;
    let stone_g = 0.36 * stone_tone;
    let stone_b = 0.33 * stone_tone;

    let bronze_r = 0.68 + (fine_n - 0.5) * 0.10;
    let bronze_g = 0.49 + (fine_n - 0.5) * 0.08;
    let bronze_b = 0.24 + (fine_n - 0.5) * 0.05;

    let mut r = lerp(stone_r, bronze_r, bronze_mask);
    let mut g = lerp(stone_g, bronze_g, bronze_mask);
    let mut b = lerp(stone_b, bronze_b, bronze_mask);

    let seam_shade = lerp(0.32, 1.0, seam);
    r *= seam_shade;
    g *= seam_shade;
    b *= seam_shade;

    let height = seam * (0.64 + stone_n * 0.12 + bronze_mask * 0.20 + fine_n * 0.04);
    let ao = clamp01(lerp(0.34, 1.0, seam) * (0.88 + stone_n * 0.12));
    let roughness = clamp01(lerp(
        0.56 + (fine_n - 0.5) * 0.14,
        0.28 + (fine_n - 0.5) * 0.10,
        bronze_mask,
    ));
    let metallic = lerp(0.03, 0.88, bronze_mask);

    MaterialSample {
        albedo: [r, g, b],
        height,
        ao,
        roughness,
        metallic,
    }
}

fn sample_hammered_steel(u: f32, v: f32) -> MaterialSample {
    let dimples = periodic_worley_ridge(u, v, 10, 409);
    let dimple_bowl = 1.0 - dimples * 0.45;
    // Directional brushed grain wrapping seamlessly horizontally and vertically.
    let brush_x = periodic_fbm(u, v * 4.0, 8, 433);
    let brush_micro = periodic_value_noise(u, v, 32, 8, 457);
    let wear = periodic_fbm(u, v, 6, 479);

    let base_l =
        0.62 + (dimple_bowl - 0.65) * 0.24 + (brush_x - 0.5) * 0.10 + (brush_micro - 0.5) * 0.06;
    let r = clamp01(base_l * 0.96);
    let g = clamp01(base_l * 0.99);
    let b = clamp01(base_l * 1.05);

    let height = 0.45 + dimple_bowl * 0.42 + brush_micro * 0.13;
    let ao = clamp01(0.76 + dimple_bowl * 0.24);
    let roughness =
        clamp01(0.24 + (1.0 - dimple_bowl) * 0.16 + wear * 0.14 + (brush_micro - 0.5) * 0.06);

    MaterialSample {
        albedo: [r, g, b],
        height,
        ao,
        roughness,
        metallic: 0.92,
    }
}

fn sample_woven_cloth(u: f32, v: f32) -> MaterialSample {
    let threads = 16.0_f32;
    let fx = u * threads;
    let fy = v * threads;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let lx = fx.fract();
    let ly = fy.fract();

    let parity = (ix + iy).rem_euclid(2);
    let warp_profile = (lx * core::f32::consts::PI).sin().max(0.0);
    let weft_profile = (ly * core::f32::consts::PI).sin().max(0.0);
    let wave_over = if parity == 0 {
        0.55 + 0.45 * (ly * core::f32::consts::PI).sin()
    } else {
        0.55 + 0.45 * (lx * core::f32::consts::PI).sin()
    };

    let strand = if parity == 0 {
        warp_profile * wave_over
    } else {
        weft_profile * wave_over
    };
    let under_strand = if parity == 0 {
        weft_profile * 0.55
    } else {
        warp_profile * 0.55
    };
    let weave_h = strand.max(under_strand);

    let macro_n = periodic_fbm(u, v, 4, 521);
    let lint_n = periodic_fbm(u, v, 24, 547);
    let dye = 0.78 + macro_n * 0.22 + (lint_n - 0.5) * 0.08;
    let shade = 0.62 + weave_h * 0.38;

    let r = clamp01(0.60 * dye * shade);
    let g = clamp01(0.56 * dye * shade);
    let b = clamp01(0.52 * dye * shade);

    let ao = clamp01(0.45 + weave_h * 0.55);
    let roughness = clamp01(0.84 + (1.0 - weave_h) * 0.12 + (lint_n - 0.5) * 0.05);

    MaterialSample {
        albedo: [r, g, b],
        height: weave_h,
        ao,
        roughness,
        metallic: 0.0,
    }
}

fn height_to_normal_rgba8(heights: &[f32], side: usize, strength: f32) -> Vec<u8> {
    let mut out = vec![0_u8; side * side * 4];
    let sample = |x: i32, y: i32| -> f32 {
        let wx = x.rem_euclid(side as i32) as usize;
        let wy = y.rem_euclid(side as i32) as usize;
        heights[wy * side + wx]
    };
    for y in 0..side as i32 {
        for x in 0..side as i32 {
            // Periodic 3x3 Sobel filter for smooth seamless tangent-space normals.
            let tl = sample(x - 1, y - 1);
            let tc = sample(x, y - 1);
            let tr = sample(x + 1, y - 1);
            let ml = sample(x - 1, y);
            let mr = sample(x + 1, y);
            let bl = sample(x - 1, y + 1);
            let bc = sample(x, y + 1);
            let br = sample(x + 1, y + 1);

            let dx = (tr + 2.0 * mr + br) - (tl + 2.0 * ml + bl);
            let dy = (bl + 2.0 * bc + br) - (tl + 2.0 * tc + tr);
            let raw = Vec3::new(-dx * strength, -dy * strength, 1.0);
            let n = raw.normalize_or(Vec3::Z);
            let idx = (y as usize * side + x as usize) * 4;
            out[idx] = to_u8(n.x * 0.5 + 0.5);
            out[idx + 1] = to_u8(n.y * 0.5 + 0.5);
            out[idx + 2] = to_u8(n.z * 0.5 + 0.5);
            out[idx + 3] = 255;
        }
    }
    out
}

fn periodic_fbm(u: f32, v: f32, base_period: i32, seed: u32) -> f32 {
    let mut sum = 0.0_f32;
    let mut amp = 0.5_f32;
    let mut norm = 0.0_f32;
    let mut period = base_period.max(1);
    for oct in 0..4_u32 {
        sum += amp * periodic_value_noise(u, v, period, period, seed.wrapping_add(oct * 97));
        norm += amp;
        amp *= 0.5;
        period *= 2;
    }
    sum / norm.max(1e-6)
}

fn periodic_value_noise(u: f32, v: f32, period_x: i32, period_y: i32, seed: u32) -> f32 {
    let px = period_x.max(1);
    let py = period_y.max(1);
    let fx = u.rem_euclid(1.0) * px as f32;
    let fy = v.rem_euclid(1.0) * py as f32;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx.fract();
    let ty = fy.fract();
    let sx = tx * tx * (3.0 - 2.0 * tx);
    let sy = ty * ty * (3.0 - 2.0 * ty);

    let n00 = tile_hash2(x0, y0, px, py, seed);
    let n10 = tile_hash2(x0 + 1, y0, px, py, seed);
    let n01 = tile_hash2(x0, y0 + 1, px, py, seed);
    let n11 = tile_hash2(x0 + 1, y0 + 1, px, py, seed);

    let nx0 = lerp(n00, n10, sx);
    let nx1 = lerp(n01, n11, sx);
    lerp(nx0, nx1, sy)
}

fn periodic_worley_ridge(u: f32, v: f32, period: i32, seed: u32) -> f32 {
    let p = period.max(1);
    let fx = u.rem_euclid(1.0) * p as f32;
    let fy = v.rem_euclid(1.0) * p as f32;
    let cx = fx.floor() as i32;
    let cy = fy.floor() as i32;
    let mut min_dist = 10.0_f32;

    for dy in -1..=1 {
        for dx in -1..=1 {
            let nx = cx + dx;
            let ny = cy + dy;
            let ox = tile_hash2(nx, ny, p, p, seed);
            let oy = tile_hash2(nx, ny, p, p, seed.wrapping_add(53));
            let px = nx as f32 + ox;
            let py = ny as f32 + oy;
            let ddx = px - fx;
            let ddy = py - fy;
            let d = (ddx * ddx + ddy * ddy).sqrt();
            if d < min_dist {
                min_dist = d;
            }
        }
    }
    clamp01(min_dist)
}

#[inline]
fn tile_hash2(x: i32, y: i32, px: i32, py: i32, seed: u32) -> f32 {
    let wx = x.rem_euclid(px.max(1)) as u32;
    let wy = y.rem_euclid(py.max(1)) as u32;
    let mut h = wx.wrapping_mul(374_761_393)
        ^ wy.wrapping_mul(668_265_263)
        ^ seed.wrapping_mul(1_442_695_041);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00FF_FFFF) as f32 / 16_777_216.0
}

#[inline]
fn edge_groove(t: f32, inner: f32, outer: f32) -> f32 {
    let f = t.rem_euclid(1.0);
    let dist = f.min(1.0 - f);
    smoothstep(inner, outer, dist)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = (edge1 - edge0).max(1e-6);
    let t = clamp01((x - edge0) / span);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// Encodes a linear reflectance with the sRGB transfer curve the GPU decodes on sampling.
#[inline]
fn linear_to_srgb(x: f32) -> f32 {
    let c = clamp01(x);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn to_u8(x: f32) -> u8 {
    (clamp01(x) * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use pp_base::fnv1a_64;

    use super::*;

    #[test]
    fn generates_six_layers_with_full_mip_chains_and_valid_normals() {
        let size = 64_u32;
        let expected_mips = 7_usize; // 64, 32, 16, 8, 4, 2, 1
        let atlas = generate_pbr_texture_atlas(size).expect("atlas should generate");

        assert_eq!(atlas.size, size);
        assert_eq!(atlas.layers, MATERIAL_ATLAS_LAYERS);
        assert_eq!(atlas.albedo_mips.len(), 6);
        assert_eq!(atlas.normal_mips.len(), 6);
        assert_eq!(atlas.orm_mips.len(), 6);

        for layer in 0..MATERIAL_ATLAS_LAYERS {
            assert_eq!(atlas.albedo_mips[layer].len(), expected_mips);
            assert_eq!(atlas.normal_mips[layer].len(), expected_mips);
            assert_eq!(atlas.orm_mips[layer].len(), expected_mips);

            let mut mip_dim = size as usize;
            for mip in 0..expected_mips {
                let expected_len = mip_dim * mip_dim * 4;
                assert_eq!(atlas.albedo_mips[layer][mip].len(), expected_len);
                assert_eq!(atlas.normal_mips[layer][mip].len(), expected_len);
                assert_eq!(atlas.orm_mips[layer][mip].len(), expected_len);
                mip_dim = (mip_dim / 2).max(1);
            }

            // Tangent-space normal Z component must point outward (+Z > 128).
            let n0 = &atlas.normal_mips[layer][0];
            for px in n0.as_chunks::<4>().0 {
                assert!(
                    px[2] > 128,
                    "layer {layer} has inverted/flat normal z={}",
                    px[2]
                );
                let nx = px[0] as f32 / 127.5 - 1.0;
                let ny = px[1] as f32 / 127.5 - 1.0;
                let nz = px[2] as f32 / 127.5 - 1.0;
                let len = (nx * nx + ny * ny + nz * nz).sqrt();
                assert!(
                    (len - 1.0).abs() < 0.08,
                    "layer {layer} normal not unit length: {len}"
                );
            }

            // Opposite tile edges should wrap cleanly with bounded delta.
            let a0 = &atlas.albedo_mips[layer][0];
            let s = size as usize;
            let mut max_edge_diff = 0_u32;
            for y in 0..s {
                let l = &a0[(y * s) * 4..(y * s) * 4 + 3];
                let r = &a0[(y * s + s - 1) * 4..(y * s + s - 1) * 4 + 3];
                for c in 0..3 {
                    max_edge_diff = max_edge_diff.max(l[c].abs_diff(r[c]) as u32);
                }
            }
            for x in 0..s {
                let t = &a0[x * 4..x * 4 + 3];
                let b = &a0[((s - 1) * s + x) * 4..((s - 1) * s + x) * 4 + 3];
                for c in 0..3 {
                    max_edge_diff = max_edge_diff.max(t[c].abs_diff(b[c]) as u32);
                }
            }
            assert!(
                max_edge_diff <= 140,
                "layer {layer} edge wrap discontinuity too high: {max_edge_diff}"
            );
        }
    }

    #[test]
    fn atlas_generation_is_deterministic() {
        let a = generate_pbr_texture_atlas(64).expect("first atlas");
        let b = generate_pbr_texture_atlas(64).expect("second atlas");

        let hash_atlas = |atlas: &PbrTextureAtlasData| -> u64 {
            let mut bytes = Vec::new();
            for layer in 0..atlas.layers {
                bytes.extend_from_slice(&atlas.albedo_mips[layer][0]);
                bytes.extend_from_slice(&atlas.normal_mips[layer][0]);
                bytes.extend_from_slice(&atlas.orm_mips[layer][0]);
            }
            fnv1a_64(&bytes)
        };
        assert_eq!(hash_atlas(&a), hash_atlas(&b));
    }

    #[test]
    fn rejects_invalid_atlas_sizes() {
        assert!(generate_pbr_texture_atlas(0).is_err());
        assert!(generate_pbr_texture_atlas(3).is_err());
        assert!(generate_pbr_texture_atlas(100).is_err());
    }
}
