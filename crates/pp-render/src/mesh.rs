//! Pure safe procedural PBR mesh builders and debug wireframe geometry.
//!
//! All triangle meshes use counter-clockwise (CCW) outward winding and pack
//! vertex attributes as plain `[f32; 18]` scalars (`72` bytes) for
//! `#![forbid(unsafe_code)]` GPU upload.

use core::f32::consts::{PI, TAU};

use pp_base::{EngineError, EngineResult, Mat4, Vec3};

/// Stride in `f32` elements of a packed [`PbrVertex`].
pub const PBR_VERTEX_FLOATS: usize = 18;

/// Stride in bytes of a packed [`PbrVertex`] (72 bytes).
pub const PBR_VERTEX_BYTES: usize = PBR_VERTEX_FLOATS * core::mem::size_of::<f32>();

/// Standard PBR mesh vertex with linear RGBA albedo, roughness/metallic, HDR emissive, and AO.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PbrVertex {
    /// Local-space position.
    pub pos: [f32; 3],
    /// Unit outward-facing surface normal.
    pub normal: [f32; 3],
    /// Linear base color `[r, g, b, a]`.
    pub color: [f32; 4],
    /// Packed `[u, v, roughness, metallic]`.
    pub uv_rough_metal: [f32; 4],
    /// Linear HDR emissive radiance `[r, g, b]`.
    pub emissive: [f32; 3],
    /// Baked vertex ambient occlusion in `[0.0, 1.0]`.
    pub ao: f32,
}

impl PbrVertex {
    /// Constructs a vertex with explicit PBR attributes.
    #[inline]
    pub const fn new(
        pos: [f32; 3],
        normal: [f32; 3],
        color: [f32; 4],
        uv_rough_metal: [f32; 4],
        emissive: [f32; 3],
        ao: f32,
    ) -> Self {
        Self {
            pos,
            normal,
            color,
            uv_rough_metal,
            emissive,
            ao,
        }
    }

    /// Packs this vertex into 18 contiguous `f32` scalars for safe GPU upload.
    #[inline]
    pub const fn to_raw(&self) -> [f32; PBR_VERTEX_FLOATS] {
        [
            self.pos[0],
            self.pos[1],
            self.pos[2],
            self.normal[0],
            self.normal[1],
            self.normal[2],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
            self.uv_rough_metal[0],
            self.uv_rough_metal[1],
            self.uv_rough_metal[2],
            self.uv_rough_metal[3],
            self.emissive[0],
            self.emissive[1],
            self.emissive[2],
            self.ao,
        ]
    }
}

/// Indexed triangle mesh in local space (CCW front faces).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeshData {
    /// Interleaved PBR vertices.
    pub vertices: Vec<PbrVertex>,
    /// Triangle list indices (`len % 3 == 0`).
    pub indices: Vec<u32>,
}

impl MeshData {
    /// Creates an empty mesh.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a single triangle `(a, b, c)` with CCW winding.
    pub fn push_tri(&mut self, a: PbrVertex, b: PbrVertex, c: PbrVertex) {
        let base = u32::try_from(self.vertices.len()).unwrap_or(u32::MAX);
        self.vertices.push(a);
        self.vertices.push(b);
        self.vertices.push(c);
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    /// Appends a quad `(a, b, c, d)` split into two CCW triangles `(a, b, c)` and `(a, c, d)`.
    pub fn push_quad(&mut self, a: PbrVertex, b: PbrVertex, c: PbrVertex, d: PbrVertex) {
        let base = u32::try_from(self.vertices.len()).unwrap_or(u32::MAX);
        self.vertices.push(a);
        self.vertices.push(b);
        self.vertices.push(c);
        self.vertices.push(d);
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Appends `other` transformed by `xform`, optionally multiplying albedo by `color_tint`
    /// and replacing emissive radiance with `emissive_override`.
    pub fn append_transformed(
        &mut self,
        other: &MeshData,
        xform: Mat4,
        color_tint: Option<[f32; 4]>,
        emissive_override: Option<[f32; 3]>,
    ) {
        let base_idx = u32::try_from(self.vertices.len()).unwrap_or(u32::MAX);
        let det = xform.determinant();
        let normal_mat = if det.abs() > 1e-8 && det.is_finite() {
            xform.inverse().transpose()
        } else {
            xform
        };
        let flip_winding = det < 0.0;

        self.vertices.reserve(other.vertices.len());
        for v in &other.vertices {
            let p = xform.transform_point3(Vec3::from_array(v.pos));
            let n_raw = normal_mat.transform_vector3(Vec3::from_array(v.normal));
            let n = safe_normalize(n_raw, Vec3::Y);
            let color = match color_tint {
                Some(t) => [
                    v.color[0] * t[0],
                    v.color[1] * t[1],
                    v.color[2] * t[2],
                    v.color[3] * t[3],
                ],
                None => v.color,
            };
            let emissive = emissive_override.unwrap_or(v.emissive);
            self.vertices.push(PbrVertex {
                pos: p.to_array(),
                normal: n.to_array(),
                color,
                uv_rough_metal: v.uv_rough_metal,
                emissive,
                ao: v.ao,
            });
        }

        self.indices.reserve(other.indices.len());
        for tri in other.indices.as_chunks::<3>().0 {
            if flip_winding {
                self.indices.extend_from_slice(&[
                    base_idx + tri[0],
                    base_idx + tri[2],
                    base_idx + tri[1],
                ]);
            } else {
                self.indices.extend_from_slice(&[
                    base_idx + tri[0],
                    base_idx + tri[1],
                    base_idx + tri[2],
                ]);
            }
        }
    }

    /// Computes the axis-aligned bounding box `(min, max)` or `None` if empty.
    pub fn compute_bounds(&self) -> Option<(Vec3, Vec3)> {
        let first = self.vertices.first()?;
        let mut min_p = Vec3::from_array(first.pos);
        let mut max_p = min_p;
        for v in &self.vertices[1..] {
            let p = Vec3::from_array(v.pos);
            min_p = min_p.min(p);
            max_p = max_p.max(p);
        }
        Some((min_p, max_p))
    }

    /// Returns `true` when indices are in bounds, form complete triangles, and vertices are finite.
    pub fn is_valid(&self) -> bool {
        if !self.indices.len().is_multiple_of(3) {
            return false;
        }
        let vlen = self.vertices.len();
        if self.indices.iter().any(|&i| (i as usize) >= vlen) {
            return false;
        }
        self.vertices.iter().all(|v| {
            v.pos.iter().all(|x| x.is_finite())
                && v.normal.iter().all(|x| x.is_finite())
                && v.color.iter().all(|x| x.is_finite())
                && v.uv_rough_metal.iter().all(|x| x.is_finite())
                && v.emissive.iter().all(|x| x.is_finite())
                && v.ao.is_finite()
        })
    }

    /// Serializes all vertices into a flat `Vec<f32>` suitable for safe GPU upload.
    pub fn packed_vertices(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.vertices.len() * PBR_VERTEX_FLOATS);
        for v in &self.vertices {
            out.extend_from_slice(&v.to_raw());
        }
        out
    }
}

/// Builds a 4-biome terrain mesh with area-weighted smooth normals and subtle slope/valley AO.
///
/// Biome weight channels `[meadow, earth, slate_rock, ash_snow]` blend a moody
/// dark-fantasy highland palette.
pub fn build_terrain_mesh(
    width: u32,
    depth: u32,
    cell_size: f32,
    heights: &[f32],
    biome_weights: &[[f32; 4]],
) -> EngineResult<MeshData> {
    if width < 2 || depth < 2 {
        return Err(EngineError::InvalidArgument(
            "terrain width and depth must be at least 2".into(),
        ));
    }
    if !cell_size.is_finite() || cell_size <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "terrain cell_size must be finite and positive".into(),
        ));
    }
    let count = (width as usize)
        .checked_mul(depth as usize)
        .ok_or_else(|| EngineError::InvalidArgument("terrain dimensions overflow".into()))?;
    if heights.len() != count || biome_weights.len() != count {
        return Err(EngineError::InvalidArgument(format!(
            "terrain heights ({}) and biome_weights ({}) must match width*depth ({count})",
            heights.len(),
            biome_weights.len()
        )));
    }

    let w = width as usize;
    let d = depth as usize;
    let half_w = (w - 1) as f32 * 0.5 * cell_size;
    let half_d = (d - 1) as f32 * 0.5 * cell_size;

    let mut positions = Vec::with_capacity(count);
    for z in 0..d {
        for x in 0..w {
            let h = heights[z * w + x];
            let safe_h = if h.is_finite() { h } else { 0.0 };
            positions.push(Vec3::new(
                x as f32 * cell_size - half_w,
                safe_h,
                z as f32 * cell_size - half_d,
            ));
        }
    }

    let mut indices = Vec::with_capacity((w - 1) * (d - 1) * 6);
    let mut normals = vec![Vec3::ZERO; count];

    for z in 0..(d - 1) {
        for x in 0..(w - 1) {
            let i00 = z * w + x;
            let i10 = i00 + 1;
            let i01 = i00 + w;
            let i11 = i01 + 1;

            // CCW facing +Y (right-handed: +X cross -Z = +Y, so i00 -> i01 -> i11 is +Y).
            let tris = [(i00, i01, i11), (i00, i11, i10)];
            for (ia, ib, ic) in tris {
                let pa = positions[ia];
                let pb = positions[ib];
                let pc = positions[ic];
                let face_n = (pb - pa).cross(pc - pa);
                normals[ia] += face_n;
                normals[ib] += face_n;
                normals[ic] += face_n;
                indices.push(ia as u32);
                indices.push(ib as u32);
                indices.push(ic as u32);
            }
        }
    }

    // Moody Highland 4-biome linear colors.
    let col_meadow = [0.16, 0.175, 0.075]; // muted golden-moss meadow
    let col_earth = [0.105, 0.078, 0.052]; // dark earth / worn road
    let col_rock = [0.135, 0.145, 0.165]; // cold weathered slate
    let col_snow = [0.46, 0.45, 0.43]; // pale ash-snow peaks

    let mut vertices = Vec::with_capacity(count);
    for z in 0..d {
        for x in 0..w {
            let idx = z * w + x;
            let n = safe_normalize(normals[idx], Vec3::Y);
            let slope = (1.0 - n.y.clamp(0.0, 1.0)).clamp(0.0, 1.0);
            let bw = biome_weights[idx];
            let sum = (bw[0].max(0.0) + bw[1].max(0.0) + bw[2].max(0.0) + bw[3].max(0.0)).max(1e-5);
            let w0 = bw[0].max(0.0) / sum;
            let w1 = bw[1].max(0.0) / sum;
            let w2 = bw[2].max(0.0) / sum;
            let w3 = bw[3].max(0.0) / sum;

            let rock_boost = smoothstep(0.18, 0.55, slope);
            let base_r =
                col_meadow[0] * w0 + col_earth[0] * w1 + col_rock[0] * w2 + col_snow[0] * w3;
            let base_g =
                col_meadow[1] * w0 + col_earth[1] * w1 + col_rock[1] * w2 + col_snow[1] * w3;
            let base_b =
                col_meadow[2] * w0 + col_earth[2] * w1 + col_rock[2] * w2 + col_snow[2] * w3;

            let r = lerp(base_r, col_rock[0], rock_boost * 0.72);
            let g = lerp(base_g, col_rock[1], rock_boost * 0.72);
            let b = lerp(base_b, col_rock[2], rock_boost * 0.72);

            // Subtle deterministic micro-variation to break flat stretches.
            let grain = hash2(x as f32 * 0.73, z as f32 * 0.91) * 0.03 - 0.015;
            let roughness = lerp(0.90, 0.76, rock_boost * 0.6 + w3 * 0.35).clamp(0.55, 0.98);

            // Valley AO from neighbor average height.
            let h_c = positions[idx].y;
            let xl = x.saturating_sub(1);
            let xr = (x + 1).min(w - 1);
            let zd = z.saturating_sub(1);
            let zu = (z + 1).min(d - 1);
            let avg_n = 0.25
                * (positions[z * w + xl].y
                    + positions[z * w + xr].y
                    + positions[zd * w + x].y
                    + positions[zu * w + x].y);
            let concavity = ((avg_n - h_c) * 0.65).clamp(-0.2, 0.45);
            let ao = (1.0 - concavity - slope * 0.14).clamp(0.45, 1.0);

            vertices.push(PbrVertex::new(
                positions[idx].to_array(),
                n.to_array(),
                [
                    (r + grain).clamp(0.01, 1.0),
                    (g + grain * 0.9).clamp(0.01, 1.0),
                    (b + grain * 0.7).clamp(0.01, 1.0),
                    1.0,
                ],
                [
                    x as f32 / (w - 1) as f32,
                    z as f32 / (d - 1) as f32,
                    roughness,
                    0.02,
                ],
                [0.0, 0.0, 0.0],
                ao,
            ));
        }
    }

    Ok(MeshData { vertices, indices })
}

/// Builds a box centered at the origin with outward CCW normals.
pub fn build_box_mesh(
    half_extents: Vec3,
    color: [f32; 4],
    roughness: f32,
    metallic: f32,
    emissive: [f32; 3],
) -> MeshData {
    let hx = half_extents.x.abs().max(1e-4);
    let hy = half_extents.y.abs().max(1e-4);
    let hz = half_extents.z.abs().max(1e-4);
    let rm = [roughness.clamp(0.04, 1.0), metallic.clamp(0.0, 1.0)];

    let mut m = MeshData::new();
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        // +Z front
        (
            [0.0, 0.0, 1.0],
            [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]],
        ),
        // -Z back
        (
            [0.0, 0.0, -1.0],
            [
                [hx, -hy, -hz],
                [-hx, -hy, -hz],
                [-hx, hy, -hz],
                [hx, hy, -hz],
            ],
        ),
        // +X right
        (
            [1.0, 0.0, 0.0],
            [[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]],
        ),
        // -X left
        (
            [-1.0, 0.0, 0.0],
            [
                [-hx, -hy, -hz],
                [-hx, -hy, hz],
                [-hx, hy, hz],
                [-hx, hy, -hz],
            ],
        ),
        // +Y top
        (
            [0.0, 1.0, 0.0],
            [[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]],
        ),
        // -Y bottom
        (
            [0.0, -1.0, 0.0],
            [
                [-hx, -hy, -hz],
                [hx, -hy, -hz],
                [hx, -hy, hz],
                [-hx, -hy, hz],
            ],
        ),
    ];
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    for (normal, corners) in faces {
        let ao = if normal[1] < -0.5 { 0.72 } else { 1.0 };
        m.push_quad(
            PbrVertex::new(
                corners[0],
                normal,
                color,
                [uvs[0][0], uvs[0][1], rm[0], rm[1]],
                emissive,
                ao,
            ),
            PbrVertex::new(
                corners[1],
                normal,
                color,
                [uvs[1][0], uvs[1][1], rm[0], rm[1]],
                emissive,
                ao,
            ),
            PbrVertex::new(
                corners[2],
                normal,
                color,
                [uvs[2][0], uvs[2][1], rm[0], rm[1]],
                emissive,
                ao,
            ),
            PbrVertex::new(
                corners[3],
                normal,
                color,
                [uvs[3][0], uvs[3][1], rm[0], rm[1]],
                emissive,
                ao,
            ),
        );
    }
    m
}

/// Builds a closed cylinder or truncated cone centered vertically at `y = 0` (`[-h/2, +h/2]`).
pub fn build_cylinder_mesh(
    radius_bottom: f32,
    radius_top: f32,
    height: f32,
    segments: u32,
    color: [f32; 4],
    rough_metal: [f32; 2],
    emissive: [f32; 3],
) -> MeshData {
    let rb = radius_bottom.max(0.0);
    let rt = radius_top.max(0.0);
    let h = height.abs().max(1e-4);
    let segs = segments.max(3) as usize;
    let half_h = h * 0.5;
    let r = rough_metal[0].clamp(0.04, 1.0);
    let met = rough_metal[1].clamp(0.0, 1.0);
    let slope_y = (rb - rt) / h;

    let mut m = MeshData::new();
    for i in 0..segs {
        let u0 = i as f32 / segs as f32;
        let u1 = (i + 1) as f32 / segs as f32;
        let a0 = u0 * TAU;
        let a1 = u1 * TAU;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();

        let n0 = safe_normalize(Vec3::new(c0, slope_y, s0), Vec3::X).to_array();
        let n1 = safe_normalize(Vec3::new(c1, slope_y, s1), Vec3::X).to_array();

        let b0 = [c0 * rb, -half_h, s0 * rb];
        let b1 = [c1 * rb, -half_h, s1 * rb];
        let t1 = [c1 * rt, half_h, s1 * rt];
        let t0 = [c0 * rt, half_h, s0 * rt];

        // CCW outward when viewed from outside (+X -> -Z).
        m.push_quad(
            PbrVertex::new(b0, n0, color, [u0, 0.0, r, met], emissive, 0.85),
            PbrVertex::new(t0, n0, color, [u0, 1.0, r, met], emissive, 1.0),
            PbrVertex::new(t1, n1, color, [u1, 1.0, r, met], emissive, 1.0),
            PbrVertex::new(b1, n1, color, [u1, 0.0, r, met], emissive, 0.85),
        );

        if rt > 1e-4 {
            m.push_tri(
                PbrVertex::new(
                    [0.0, half_h, 0.0],
                    [0.0, 1.0, 0.0],
                    color,
                    [0.5, 0.5, r, met],
                    emissive,
                    1.0,
                ),
                PbrVertex::new(
                    t1,
                    [0.0, 1.0, 0.0],
                    color,
                    [0.5 + c1 * 0.5, 0.5 + s1 * 0.5, r, met],
                    emissive,
                    1.0,
                ),
                PbrVertex::new(
                    t0,
                    [0.0, 1.0, 0.0],
                    color,
                    [0.5 + c0 * 0.5, 0.5 + s0 * 0.5, r, met],
                    emissive,
                    1.0,
                ),
            );
        }
        if rb > 1e-4 {
            m.push_tri(
                PbrVertex::new(
                    [0.0, -half_h, 0.0],
                    [0.0, -1.0, 0.0],
                    color,
                    [0.5, 0.5, r, met],
                    emissive,
                    0.72,
                ),
                PbrVertex::new(
                    b0,
                    [0.0, -1.0, 0.0],
                    color,
                    [0.5 + c0 * 0.5, 0.5 + s0 * 0.5, r, met],
                    emissive,
                    0.72,
                ),
                PbrVertex::new(
                    b1,
                    [0.0, -1.0, 0.0],
                    color,
                    [0.5 + c1 * 0.5, 0.5 + s1 * 0.5, r, met],
                    emissive,
                    0.72,
                ),
            );
        }
    }
    m
}

/// Builds a UV sphere centered at the origin with smooth outward normals.
pub fn build_sphere_mesh(
    radius: f32,
    rings: u32,
    segments: u32,
    color: [f32; 4],
    roughness: f32,
    metallic: f32,
    emissive: [f32; 3],
) -> MeshData {
    let rad = radius.abs().max(1e-4);
    let r_cnt = rings.max(3) as usize;
    let s_cnt = segments.max(6) as usize;
    let rough = roughness.clamp(0.04, 1.0);
    let met = metallic.clamp(0.0, 1.0);

    let mut m = MeshData::new();
    for ir in 0..r_cnt {
        let v0 = ir as f32 / r_cnt as f32;
        let v1 = (ir + 1) as f32 / r_cnt as f32;
        let phi0 = v0 * PI;
        let phi1 = v1 * PI;
        let (sp0, cp0) = phi0.sin_cos();
        let (sp1, cp1) = phi1.sin_cos();

        for is in 0..s_cnt {
            let u0 = is as f32 / s_cnt as f32;
            let u1 = (is + 1) as f32 / s_cnt as f32;
            let th0 = u0 * TAU;
            let th1 = u1 * TAU;
            let (st0, ct0) = th0.sin_cos();
            let (st1, ct1) = th1.sin_cos();

            let n00 = [sp0 * ct0, cp0, sp0 * st0];
            let n10 = [sp1 * ct0, cp1, sp1 * st0];
            let n11 = [sp1 * ct1, cp1, sp1 * st1];
            let n01 = [sp0 * ct1, cp0, sp0 * st1];

            let scale = |n: [f32; 3]| [n[0] * rad, n[1] * rad, n[2] * rad];
            m.push_quad(
                PbrVertex::new(scale(n00), n00, color, [u0, v0, rough, met], emissive, 1.0),
                PbrVertex::new(scale(n01), n01, color, [u1, v0, rough, met], emissive, 1.0),
                PbrVertex::new(scale(n11), n11, color, [u1, v1, rough, met], emissive, 1.0),
                PbrVertex::new(scale(n10), n10, color, [u0, v1, rough, met], emissive, 1.0),
            );
        }
    }
    m
}

/// Builds a diamond cross-section sword/greatsword with crossguard, leather grip, and pommel.
///
/// Grip origin is at `(0, 0, 0)` with the blade extending along `+Y`.
pub fn build_tapered_blade_mesh(
    length: f32,
    base_width: f32,
    thickness: f32,
    color: [f32; 4],
    emissive: [f32; 3],
) -> MeshData {
    let len = length.abs().max(0.25);
    let bw = base_width.abs().max(0.03);
    let th = thickness.abs().max(0.012);
    let mut m = MeshData::new();

    // Multi-segment tapered diamond blade along +Y.
    let guard_y = 0.08;
    let tip_y = guard_y + len;
    let stations = [
        (guard_y, bw * 0.50, th * 0.50),
        (guard_y + len * 0.45, bw * 0.42, th * 0.44),
        (guard_y + len * 0.80, bw * 0.28, th * 0.30),
        (tip_y, 0.0, 0.0),
    ];

    for pair in stations.windows(2) {
        let (y0, w0, t0) = pair[0];
        let (y1, w1, t1) = pair[1];
        let p0_r = Vec3::new(w0, y0, 0.0);
        let p0_f = Vec3::new(0.0, y0, t0);
        let p0_l = Vec3::new(-w0, y0, 0.0);
        let p0_b = Vec3::new(0.0, y0, -t0);
        let p1_r = Vec3::new(w1, y1, 0.0);
        let p1_f = Vec3::new(0.0, y1, t1);
        let p1_l = Vec3::new(-w1, y1, 0.0);
        let p1_b = Vec3::new(0.0, y1, -t1);

        let bevel_quads = [
            (p0_r, p1_r, p1_f, p0_f),
            (p0_f, p1_f, p1_l, p0_l),
            (p0_l, p1_l, p1_b, p0_b),
            (p0_b, p1_b, p1_r, p0_r),
        ];
        for (a, b, c, d) in bevel_quads {
            let n = safe_normalize((b - a).cross(d - a), Vec3::Z).to_array();
            let rm = [0.22, 0.90];
            m.push_quad(
                PbrVertex::new(
                    a.to_array(),
                    n,
                    color,
                    [0.0, y0 / tip_y, rm[0], rm[1]],
                    emissive,
                    1.0,
                ),
                PbrVertex::new(
                    b.to_array(),
                    n,
                    color,
                    [0.0, y1 / tip_y, rm[0], rm[1]],
                    emissive,
                    1.0,
                ),
                PbrVertex::new(
                    c.to_array(),
                    n,
                    color,
                    [1.0, y1 / tip_y, rm[0], rm[1]],
                    emissive,
                    1.0,
                ),
                PbrVertex::new(
                    d.to_array(),
                    n,
                    color,
                    [1.0, y0 / tip_y, rm[0], rm[1]],
                    emissive,
                    1.0,
                ),
            );
        }
    }

    // Bronze-iron swept crossguard.
    let guard_color = [0.26, 0.21, 0.14, 1.0];
    let guard = build_box_mesh(
        Vec3::new(bw * 1.45, 0.028, th * 1.35),
        guard_color,
        0.36,
        0.85,
        [0.0; 3],
    );
    m.append_transformed(
        &guard,
        Mat4::from_translation(Vec3::new(0.0, guard_y, 0.0)),
        None,
        None,
    );
    let quillon = build_box_mesh(
        Vec3::new(0.032, 0.055, th * 1.2),
        guard_color,
        0.34,
        0.88,
        [0.0; 3],
    );
    m.append_transformed(
        &quillon,
        Mat4::from_translation(Vec3::new(bw * 1.45, guard_y + 0.02, 0.0)),
        None,
        None,
    );
    m.append_transformed(
        &quillon,
        Mat4::from_translation(Vec3::new(-bw * 1.45, guard_y + 0.02, 0.0)),
        None,
        None,
    );

    // Leather-wrapped grip.
    let grip = build_cylinder_mesh(
        0.022,
        0.024,
        0.24,
        8,
        [0.14, 0.095, 0.065, 1.0],
        [0.82, 0.06],
        [0.0; 3],
    );
    m.append_transformed(
        &grip,
        Mat4::from_translation(Vec3::new(0.0, -0.04, 0.0)),
        None,
        None,
    );

    // Faceted pommel.
    let pommel = build_sphere_mesh(0.040, 6, 8, guard_color, 0.32, 0.88, [0.0; 3]);
    m.append_transformed(
        &pommel,
        Mat4::from_translation(Vec3::new(0.0, -0.175, 0.0)),
        None,
        None,
    );

    m
}

/// Builds a curved heraldic heater shield centered at `(0, 0, 0)` with outward face toward `-Z`.
pub fn build_heater_shield_mesh(
    width: f32,
    height: f32,
    depth: f32,
    color: [f32; 4],
    trim_color: [f32; 4],
) -> MeshData {
    let hw = width.abs().max(0.15) * 0.5;
    let hh = height.abs().max(0.20) * 0.5;
    let d = depth.abs().max(0.025);
    let mut m = MeshData::new();

    // Main curved heater plate using tapered rows.
    let rows = [
        (hh, hw * 0.96, d * 0.15),
        (hh * 0.35, hw, d * 0.35),
        (-hh * 0.20, hw * 0.82, d * 0.28),
        (-hh * 0.65, hw * 0.46, d * 0.18),
        (-hh, 0.03, d * 0.05),
    ];
    let cols = 6_usize;
    for r in 0..(rows.len() - 1) {
        let (y0, w0, curve0) = rows[r];
        let (y1, w1, curve1) = rows[r + 1];
        for c in 0..cols {
            let u0 = c as f32 / cols as f32 * 2.0 - 1.0;
            let u1 = (c + 1) as f32 / cols as f32 * 2.0 - 1.0;
            let z00 = -curve0 * (1.0 - u0 * u0);
            let z01 = -curve0 * (1.0 - u1 * u1);
            let z10 = -curve1 * (1.0 - u0 * u0);
            let z11 = -curve1 * (1.0 - u1 * u1);

            let p00 = Vec3::new(u0 * w0, y0, z00 - d * 0.35);
            let p01 = Vec3::new(u1 * w0, y0, z01 - d * 0.35);
            let p10 = Vec3::new(u0 * w1, y1, z10 - d * 0.35);
            let p11 = Vec3::new(u1 * w1, y1, z11 - d * 0.35);

            let n_front = safe_normalize((p10 - p00).cross(p01 - p00), Vec3::NEG_Z).to_array();
            let is_edge = c == 0 || c == cols - 1 || r == 0 || r == rows.len() - 2;
            let is_cross_v = (c == 2 || c == 3) && r <= 2;
            let is_cross_h = r == 1 && (1..=4).contains(&c);
            let is_heraldry = is_cross_v || is_cross_h;
            let (face_col, rough, met) = if is_edge {
                (trim_color, 0.28, 0.92)
            } else if is_heraldry {
                let dark_gold = [
                    trim_color[0] * 0.92,
                    trim_color[1] * 0.88,
                    trim_color[2] * 0.78,
                    1.0,
                ];
                (dark_gold, 0.30, 0.90)
            } else {
                // Solid deep-toned painted heraldic face (no washed-out sheen).
                let rich_face = [color[0] * 0.72, color[1] * 0.68, color[2] * 0.68, 1.0];
                (rich_face, 0.56, 0.48)
            };

            m.push_quad(
                PbrVertex::new(
                    p00.to_array(),
                    n_front,
                    face_col,
                    [u0 * 0.5 + 0.5, 1.0 - r as f32 * 0.25, rough, met],
                    [0.0; 3],
                    1.0,
                ),
                PbrVertex::new(
                    p01.to_array(),
                    n_front,
                    face_col,
                    [u1 * 0.5 + 0.5, 1.0 - r as f32 * 0.25, rough, met],
                    [0.0; 3],
                    1.0,
                ),
                PbrVertex::new(
                    p11.to_array(),
                    n_front,
                    face_col,
                    [u1 * 0.5 + 0.5, 0.75 - r as f32 * 0.25, rough, met],
                    [0.0; 3],
                    1.0,
                ),
                PbrVertex::new(
                    p10.to_array(),
                    n_front,
                    face_col,
                    [u0 * 0.5 + 0.5, 0.75 - r as f32 * 0.25, rough, met],
                    [0.0; 3],
                    1.0,
                ),
            );

            // Solid dark-iron back plate and beveled side thickness.
            let back_off = Vec3::new(0.0, 0.0, d * 0.68);
            let b00 = p00 + back_off;
            let b01 = p01 + back_off;
            let b10 = p10 + back_off;
            let b11 = p11 + back_off;
            let n_back = [-n_front[0], -n_front[1], -n_front[2]];
            m.push_quad(
                PbrVertex::new(
                    b00.to_array(),
                    n_back,
                    [0.09, 0.075, 0.065, 1.0],
                    [0.0, 0.0, 0.78, 0.22],
                    [0.0; 3],
                    0.82,
                ),
                PbrVertex::new(
                    b10.to_array(),
                    n_back,
                    [0.09, 0.075, 0.065, 1.0],
                    [0.0, 1.0, 0.78, 0.22],
                    [0.0; 3],
                    0.82,
                ),
                PbrVertex::new(
                    b11.to_array(),
                    n_back,
                    [0.09, 0.075, 0.065, 1.0],
                    [1.0, 1.0, 0.78, 0.22],
                    [0.0; 3],
                    0.82,
                ),
                PbrVertex::new(
                    b01.to_array(),
                    n_back,
                    [0.09, 0.075, 0.065, 1.0],
                    [1.0, 0.0, 0.78, 0.22],
                    [0.0; 3],
                    0.82,
                ),
            );
            // Stitch beveled steel rim caps on outer edges.
            if c == 0 {
                m.push_quad(
                    PbrVertex::new(
                        p00.to_array(),
                        [-1.0, 0.0, 0.0],
                        trim_color,
                        [0.0, 0.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        b00.to_array(),
                        [-1.0, 0.0, 0.0],
                        trim_color,
                        [1.0, 0.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        b10.to_array(),
                        [-1.0, 0.0, 0.0],
                        trim_color,
                        [1.0, 1.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        p10.to_array(),
                        [-1.0, 0.0, 0.0],
                        trim_color,
                        [0.0, 1.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                );
            }
            if c == cols - 1 {
                m.push_quad(
                    PbrVertex::new(
                        p01.to_array(),
                        [1.0, 0.0, 0.0],
                        trim_color,
                        [0.0, 0.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        p11.to_array(),
                        [1.0, 0.0, 0.0],
                        trim_color,
                        [0.0, 1.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        b11.to_array(),
                        [1.0, 0.0, 0.0],
                        trim_color,
                        [1.0, 1.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        b01.to_array(),
                        [1.0, 0.0, 0.0],
                        trim_color,
                        [1.0, 0.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                );
            }
            if r == 0 {
                m.push_quad(
                    PbrVertex::new(
                        p00.to_array(),
                        [0.0, 1.0, 0.0],
                        trim_color,
                        [0.0, 0.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        p01.to_array(),
                        [0.0, 1.0, 0.0],
                        trim_color,
                        [1.0, 0.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        b01.to_array(),
                        [0.0, 1.0, 0.0],
                        trim_color,
                        [1.0, 1.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                    PbrVertex::new(
                        b00.to_array(),
                        [0.0, 1.0, 0.0],
                        trim_color,
                        [0.0, 1.0, 0.30, 0.90],
                        [0.0; 3],
                        0.9,
                    ),
                );
            }
        }
    }

    // Raised sculpted steel/brass central boss emblem & top rivet flange.
    let boss_ring = build_cylinder_mesh(
        hw * 0.30,
        hw * 0.24,
        d * 0.38,
        12,
        [0.18, 0.19, 0.22, 1.0],
        [0.32, 0.90],
        [0.0; 3],
    );
    m.append_transformed(
        &boss_ring,
        Mat4::from_rotation_translation(
            pp_base::Quat::from_rotation_x(PI * 0.5),
            Vec3::new(0.0, hh * 0.18, -d * 0.62),
        ),
        None,
        None,
    );
    let boss = build_sphere_mesh(hw * 0.22, 7, 12, trim_color, 0.24, 0.94, [0.0; 3]);
    m.append_transformed(
        &boss,
        Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 1.0, 0.52),
            pp_base::Quat::IDENTITY,
            Vec3::new(0.0, hh * 0.18, -d * 0.80),
        ),
        None,
        None,
    );
    m
}

/// Builds a weathered gothic stone pillar standing on `y = 0` with plinth, fluted shaft, and capital.
pub fn build_gothic_pillar_mesh(radius: f32, height: f32, broken_top: bool) -> MeshData {
    let r = radius.abs().max(0.15);
    let h = height.abs().max(1.0);
    let stone_dark = [0.27, 0.26, 0.245, 1.0];
    let stone_mid = [0.37, 0.355, 0.33, 1.0];
    let stone_moss = [0.27, 0.28, 0.21, 1.0];

    let mut m = MeshData::new();

    // Stepped square plinth.
    let plinth_h = (h * 0.10).min(0.65);
    let base_slab = build_box_mesh(
        Vec3::new(r * 1.48, plinth_h * 0.5, r * 1.48),
        stone_moss,
        0.90,
        0.03,
        [0.0; 3],
    );
    m.append_transformed(
        &base_slab,
        Mat4::from_translation(Vec3::new(0.0, plinth_h * 0.5, 0.0)),
        None,
        None,
    );

    let plinth_2 = build_cylinder_mesh(
        r * 1.32,
        r * 1.10,
        plinth_h * 0.65,
        12,
        stone_dark,
        [0.86, 0.04],
        [0.0; 3],
    );
    m.append_transformed(
        &plinth_2,
        Mat4::from_translation(Vec3::new(0.0, plinth_h + plinth_h * 0.325, 0.0)),
        None,
        None,
    );

    // Fluted column shaft (12 flutes modulated radially).
    let shaft_y0 = plinth_h * 1.55;
    let shaft_h = if broken_top {
        h * 0.68
    } else {
        h - shaft_y0 - plinth_h * 1.15
    };
    let segs = 24_usize;
    let rings = 6_usize;
    for ir in 0..rings {
        let v0 = ir as f32 / rings as f32;
        let v1 = (ir + 1) as f32 / rings as f32;
        for is in 0..segs {
            let u0 = is as f32 / segs as f32;
            let u1 = (is + 1) as f32 / segs as f32;
            let a0 = u0 * TAU;
            let a1 = u1 * TAU;

            let flute = |a: f32| 1.0 - 0.10 * (a * 12.0).cos().max(0.0);
            let taper = |v: f32| lerp(1.0, 0.90, v);
            let jag = |a: f32, v: f32| {
                if broken_top && ir == rings - 1 && v > 0.99 {
                    (a * 3.0).sin() * r * 0.45 + (a * 7.0).cos() * r * 0.22
                } else {
                    0.0
                }
            };

            let r00 = r * flute(a0) * taper(v0);
            let r01 = r * flute(a1) * taper(v0);
            let r10 = r * flute(a0) * taper(v1);
            let r11 = r * flute(a1) * taper(v1);

            let p00 = Vec3::new(
                a0.cos() * r00,
                shaft_y0 + v0 * shaft_h + jag(a0, v0),
                a0.sin() * r00,
            );
            let p01 = Vec3::new(
                a1.cos() * r01,
                shaft_y0 + v0 * shaft_h + jag(a1, v0),
                a1.sin() * r01,
            );
            let p10 = Vec3::new(
                a0.cos() * r10,
                shaft_y0 + v1 * shaft_h + jag(a0, v1),
                a0.sin() * r10,
            );
            let p11 = Vec3::new(
                a1.cos() * r11,
                shaft_y0 + v1 * shaft_h + jag(a1, v1),
                a1.sin() * r11,
            );

            let flute_norm = |a: f32| {
                let rad_dir = Vec3::new(a.cos(), 0.0, a.sin());
                let tan_dir = Vec3::new(-a.sin(), 0.0, a.cos());
                // Gentle normal modulation eliminates harsh black-white vertical striping.
                let slope = 0.22 * (a * 12.0).sin();
                safe_normalize(rad_dir + tan_dir * slope, rad_dir).to_array()
            };
            let n0 = flute_norm(a0);
            let n1 = flute_norm(a1);
            let ao0 = lerp(0.84, 1.0, 0.5 - 0.5 * (a0 * 12.0).cos());
            let ao1 = lerp(0.84, 1.0, 0.5 - 0.5 * (a1 * 12.0).cos());
            let col0 = lerp_col4(stone_moss, stone_mid, smoothstep(0.0, 0.34, v0));
            let col1 = lerp_col4(stone_moss, stone_mid, smoothstep(0.0, 0.34, v1));
            m.push_quad(
                PbrVertex::new(
                    p00.to_array(),
                    n0,
                    col0,
                    [u0, v0, 0.86, 0.03],
                    [0.0; 3],
                    ao0,
                ),
                PbrVertex::new(
                    p10.to_array(),
                    n0,
                    col1,
                    [u0, v1, 0.86, 0.03],
                    [0.0; 3],
                    ao0,
                ),
                PbrVertex::new(
                    p11.to_array(),
                    n1,
                    col1,
                    [u1, v1, 0.86, 0.03],
                    [0.0; 3],
                    ao1,
                ),
                PbrVertex::new(
                    p01.to_array(),
                    n1,
                    col0,
                    [u1, v0, 0.86, 0.03],
                    [0.0; 3],
                    ao1,
                ),
            );
        }
    }

    if broken_top {
        // Fracture cap.
        let cap = build_cylinder_mesh(
            r * 0.86,
            r * 0.60,
            r * 0.40,
            9,
            stone_dark,
            [0.92, 0.02],
            [0.0; 3],
        );
        m.append_transformed(
            &cap,
            Mat4::from_translation(Vec3::new(0.0, shaft_y0 + shaft_h - r * 0.12, 0.0)),
            None,
            None,
        );
    } else {
        // Stepped capital.
        let cap_y = shaft_y0 + shaft_h;
        let bell = build_cylinder_mesh(
            r * 0.95,
            r * 1.38,
            plinth_h * 0.72,
            12,
            stone_dark,
            [0.84, 0.04],
            [0.0; 3],
        );
        m.append_transformed(
            &bell,
            Mat4::from_translation(Vec3::new(0.0, cap_y + plinth_h * 0.36, 0.0)),
            None,
            None,
        );
        let abacus = build_box_mesh(
            Vec3::new(r * 1.44, plinth_h * 0.25, r * 1.44),
            stone_mid,
            0.86,
            0.04,
            [0.0; 3],
        );
        m.append_transformed(
            &abacus,
            Mat4::from_translation(Vec3::new(0.0, cap_y + plinth_h * 0.95, 0.0)),
            None,
            None,
        );
    }
    m
}

/// Builds a monumental pointed gothic stone ruin arch standing on `y = 0`.
pub fn build_ruin_arch_mesh(span: f32, height: f32, thickness: f32) -> MeshData {
    let sp = span.abs().max(2.0);
    let h = height.abs().max(3.0);
    let th = thickness.abs().max(0.35);
    let half_s = sp * 0.5;
    let spring_y = h * 0.60;
    let stone_col = [0.34, 0.325, 0.30, 1.0];
    let keystone_col = [0.43, 0.40, 0.34, 1.0];

    let mut m = MeshData::new();
    let pillar = build_gothic_pillar_mesh(th * 0.62, spring_y, false);
    m.append_transformed(
        &pillar,
        Mat4::from_translation(Vec3::new(-half_s, 0.0, 0.0)),
        None,
        None,
    );
    m.append_transformed(
        &pillar,
        Mat4::from_translation(Vec3::new(half_s, 0.0, 0.0)),
        None,
        None,
    );

    // Pointed gothic voussoirs climbing symmetrically from both imposts to the apex.
    let arch_h = h - spring_y;
    let segs_side = 7_usize;
    for side in [-1.0_f32, 1.0_f32] {
        for i in 0..segs_side {
            let t0 = i as f32 / segs_side as f32;
            let t1 = (i + 1) as f32 / segs_side as f32;
            let tm = (t0 + t1) * 0.5;

            let eval = |t: f32| {
                let x = side * half_s * (1.0 - t).powf(0.88);
                let y = spring_y + arch_h * (t * (2.0 - t)).sqrt();
                Vec3::new(x, y, 0.0)
            };
            let p0 = eval(t0);
            let p1 = eval(t1);
            let mid = (p0 + p1) * 0.5;
            let seg_dir = safe_normalize(p1 - p0, Vec3::Y);
            let seg_len = (p1 - p0).length() * 0.58;
            let angle = seg_dir.y.atan2(seg_dir.x);
            let is_top = i == segs_side - 1;
            let col = if is_top || (i % 2 == 1) {
                keystone_col
            } else {
                stone_col
            };
            let block = build_box_mesh(
                Vec3::new(seg_len, th * (0.56 + 0.08 * (1.0 - tm)), th * 0.68),
                col,
                0.86,
                0.04,
                [0.0; 3],
            );
            let xform = Mat4::from_rotation_translation(pp_base::Quat::from_rotation_z(angle), mid);
            m.append_transformed(&block, xform, None, None);
        }
    }

    // Carved keystone crown.
    let keystone = build_box_mesh(
        Vec3::new(th * 0.55, th * 0.92, th * 0.85),
        keystone_col,
        0.78,
        0.06,
        [0.0; 3],
    );
    m.append_transformed(
        &keystone,
        Mat4::from_translation(Vec3::new(0.0, h + th * 0.16, 0.0)),
        None,
        None,
    );
    m
}

/// Builds a monumental twisted golden world-tree silhouette with buttress roots,
/// forked sweeping limbs, and layered multi-angle golden frond sprays.
pub fn build_spectral_tree_mesh(
    height: f32,
    trunk_color: [f32; 4],
    glow_color: [f32; 3],
) -> MeshData {
    let h = height.abs().max(4.0);
    let mut m = MeshData::new();

    // Helper for a tapered leaf-frond spray blade/cluster with rich amber outer edge & warm inner glow.
    let push_frond_spray = |mesh: &mut MeshData,
                            origin: Vec3,
                            dir: Vec3,
                            length: f32,
                            width: f32,
                            inner_em: [f32; 3],
                            outer_em: [f32; 3],
                            col_inner: [f32; 4],
                            col_outer: [f32; 4]| {
        let f = safe_normalize(dir, Vec3::Y);
        let up_ref = if f.y.abs() > 0.92 { Vec3::X } else { Vec3::Y };
        let r = safe_normalize(f.cross(up_ref), Vec3::X);
        let u = safe_normalize(r.cross(f), Vec3::Y);

        for roll in [0.0_f32, 0.65_f32] {
            let (sr, cr) = roll.sin_cos();
            let side = r * cr + u * sr;
            let arch = u * cr - r * sr;
            let p_base = origin;
            let p_mid_l =
                origin + f * (length * 0.44) - side * (width * 0.5) + arch * (width * 0.14);
            let p_mid_r =
                origin + f * (length * 0.44) + side * (width * 0.5) + arch * (width * 0.14);
            let p_mid_c = origin + f * (length * 0.46) + arch * (width * 0.22);
            let p_tip = origin + f * length - Vec3::Y * (length * 0.10);

            let n_l = safe_normalize(arch - side * 0.35, Vec3::Y).to_array();
            let n_r = safe_normalize(arch + side * 0.35, Vec3::Y).to_array();
            let n_tip = safe_normalize(arch * 0.7 - Vec3::Y * 0.3, Vec3::Y).to_array();

            mesh.push_tri(
                PbrVertex::new(
                    p_base.to_array(),
                    n_l,
                    col_inner,
                    [0.5, 0.0, 0.62, 0.05],
                    inner_em,
                    0.92,
                ),
                PbrVertex::new(
                    p_mid_c.to_array(),
                    n_l,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    1.0,
                ),
                PbrVertex::new(
                    p_mid_l.to_array(),
                    n_l,
                    col_outer,
                    [0.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.78,
                ),
            );
            mesh.push_tri(
                PbrVertex::new(
                    p_base.to_array(),
                    n_r,
                    col_inner,
                    [0.5, 0.0, 0.62, 0.05],
                    inner_em,
                    0.92,
                ),
                PbrVertex::new(
                    p_mid_r.to_array(),
                    n_r,
                    col_outer,
                    [1.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.78,
                ),
                PbrVertex::new(
                    p_mid_c.to_array(),
                    n_r,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    1.0,
                ),
            );
            mesh.push_tri(
                PbrVertex::new(
                    p_mid_l.to_array(),
                    n_tip,
                    col_outer,
                    [0.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.74,
                ),
                PbrVertex::new(
                    p_mid_c.to_array(),
                    n_tip,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    0.96,
                ),
                PbrVertex::new(
                    p_tip.to_array(),
                    n_tip,
                    col_outer,
                    [0.5, 1.0, 0.76, 0.02],
                    outer_em,
                    0.68,
                ),
            );
            mesh.push_tri(
                PbrVertex::new(
                    p_mid_c.to_array(),
                    n_tip,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    0.96,
                ),
                PbrVertex::new(
                    p_mid_r.to_array(),
                    n_tip,
                    col_outer,
                    [1.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.74,
                ),
                PbrVertex::new(
                    p_tip.to_array(),
                    n_tip,
                    col_outer,
                    [0.5, 1.0, 0.76, 0.02],
                    outer_em,
                    0.68,
                ),
            );

            let nb_l = [-n_l[0], -n_l[1], -n_l[2]];
            let nb_r = [-n_r[0], -n_r[1], -n_r[2]];
            let nb_t = [-n_tip[0], -n_tip[1], -n_tip[2]];
            mesh.push_tri(
                PbrVertex::new(
                    p_base.to_array(),
                    nb_l,
                    col_inner,
                    [0.5, 0.0, 0.62, 0.05],
                    inner_em,
                    0.85,
                ),
                PbrVertex::new(
                    p_mid_l.to_array(),
                    nb_l,
                    col_outer,
                    [0.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.72,
                ),
                PbrVertex::new(
                    p_mid_c.to_array(),
                    nb_l,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    0.90,
                ),
            );
            mesh.push_tri(
                PbrVertex::new(
                    p_base.to_array(),
                    nb_r,
                    col_inner,
                    [0.5, 0.0, 0.62, 0.05],
                    inner_em,
                    0.85,
                ),
                PbrVertex::new(
                    p_mid_c.to_array(),
                    nb_r,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    0.90,
                ),
                PbrVertex::new(
                    p_mid_r.to_array(),
                    nb_r,
                    col_outer,
                    [1.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.72,
                ),
            );
            mesh.push_tri(
                PbrVertex::new(
                    p_mid_l.to_array(),
                    nb_t,
                    col_outer,
                    [0.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.68,
                ),
                PbrVertex::new(
                    p_tip.to_array(),
                    nb_t,
                    col_outer,
                    [0.5, 1.0, 0.76, 0.02],
                    outer_em,
                    0.64,
                ),
                PbrVertex::new(
                    p_mid_c.to_array(),
                    nb_t,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    0.88,
                ),
            );
            mesh.push_tri(
                PbrVertex::new(
                    p_mid_c.to_array(),
                    nb_t,
                    col_inner,
                    [0.5, 0.5, 0.62, 0.05],
                    inner_em,
                    0.88,
                ),
                PbrVertex::new(
                    p_tip.to_array(),
                    nb_t,
                    col_outer,
                    [0.5, 1.0, 0.76, 0.02],
                    outer_em,
                    0.64,
                ),
                PbrVertex::new(
                    p_mid_r.to_array(),
                    nb_t,
                    col_outer,
                    [1.0, 0.5, 0.72, 0.02],
                    outer_em,
                    0.68,
                ),
            );
        }
    };

    let trunk_r = h * 0.054;
    let bark_dark = [
        trunk_color[0] * 0.62,
        trunk_color[1] * 0.54,
        trunk_color[2] * 0.44,
        1.0,
    ];
    let frond_inner = [
        (trunk_color[0] * 0.55 + glow_color[0] * 0.52).min(0.96),
        (trunk_color[1] * 0.48 + glow_color[1] * 0.42).min(0.84),
        (trunk_color[2] * 0.32 + glow_color[2] * 0.16).min(0.42),
        1.0,
    ];
    let frond_outer = [
        (trunk_color[0] * 0.72 + glow_color[0] * 0.24).min(0.82),
        (trunk_color[1] * 0.50 + glow_color[1] * 0.18).min(0.58),
        (trunk_color[2] * 0.24 + glow_color[2] * 0.08).min(0.24),
        1.0,
    ];
    let inner_em = [
        glow_color[0] * 0.56,
        glow_color[1] * 0.42,
        glow_color[2] * 0.14,
    ];
    let outer_em = [
        glow_color[0] * 0.22,
        glow_color[1] * 0.14,
        glow_color[2] * 0.04,
    ];

    // Wide sweeping buttress roots anchored firmly into the hilltop.
    for i in 0..8_usize {
        let a = i as f32 / 8.0 * TAU + 0.18;
        let dir = Vec3::new(a.cos(), 0.0, a.sin());
        let root_len = h * if i % 2 == 0 { 0.34 } else { 0.25 };
        let root = build_cylinder_mesh(
            trunk_r * 0.18,
            trunk_r * 0.64,
            root_len,
            7,
            bark_dark,
            [0.82, 0.08],
            [
                glow_color[0] * 0.06,
                glow_color[1] * 0.04,
                glow_color[2] * 0.01,
            ],
        );
        let rot = pp_base::Quat::from_rotation_y(-a) * pp_base::Quat::from_rotation_z(1.02);
        let pos = dir * (trunk_r * 1.95) + Vec3::new(0.0, h * 0.045, 0.0);
        m.append_transformed(&root, Mat4::from_rotation_translation(rot, pos), None, None);
    }

    // Twisted soaring multi-strand golden trunk (primary core + 2 helical bark ribs).
    let tiers = 9_usize;
    let trunk_h = h * 0.64;
    let mut cursor = Vec3::ZERO;
    for i in 0..tiers {
        let t0 = i as f32 / tiers as f32;
        let t1 = (i + 1) as f32 / tiers as f32;
        let tier_h = trunk_h / tiers as f32 * 1.22;
        let rb = lerp(trunk_r * 1.38, trunk_r * 0.32, t0.powf(0.85));
        let rt = lerp(trunk_r * 1.38, trunk_r * 0.32, t1.powf(0.85));
        let glow_mul = lerp(0.08, 0.42, t0 * t0);
        let seg_emissive = [
            glow_color[0] * glow_mul,
            glow_color[1] * glow_mul,
            glow_color[2] * glow_mul * 0.65,
        ];
        let seg_col = lerp_col4(bark_dark, trunk_color, t0);
        let seg = build_cylinder_mesh(rb, rt, tier_h, 11, seg_col, [0.68, 0.12], seg_emissive);
        let sway_x = (t0 * 4.1).sin() * h * 0.022;
        let sway_z = (t0 * 3.0).cos() * h * 0.016;
        let center = cursor + Vec3::new(sway_x, tier_h * 0.42, sway_z);
        let rot = pp_base::Quat::from_rotation_z((t0 * 4.1).cos() * 0.10)
            * pp_base::Quat::from_rotation_x((t0 * 3.0).sin() * 0.08);
        m.append_transformed(
            &seg,
            Mat4::from_rotation_translation(rot, center),
            None,
            None,
        );

        for strand in 0..2_usize {
            let sa = t0 * TAU * 0.85 + strand as f32 * PI;
            let rib_off = Vec3::new(sa.cos() * rb * 0.72, 0.0, sa.sin() * rb * 0.72);
            let rib = build_cylinder_mesh(
                rb * 0.34,
                rt * 0.28,
                tier_h * 1.08,
                6,
                trunk_color,
                [0.62, 0.14],
                [
                    glow_color[0] * glow_mul * 1.15,
                    glow_color[1] * glow_mul * 0.92,
                    glow_color[2] * glow_mul * 0.45,
                ],
            );
            m.append_transformed(
                &rib,
                Mat4::from_rotation_translation(rot, center + rib_off),
                None,
                None,
            );
        }

        cursor += Vec3::new(sway_x * 0.35, trunk_h / tiers as f32, sway_z * 0.35);
    }

    // Sweeping primary boughs -> forked secondary limbs -> layered golden frond sprays!
    let crown_base = Vec3::new(cursor.x * 0.35, trunk_h * 0.76, cursor.z * 0.35);
    let primary_count = 9_usize;
    for i in 0..primary_count {
        let a = i as f32 / primary_count as f32 * TAU + 0.14;
        let elev = if i % 3 == 0 {
            0.96
        } else if i % 2 == 0 {
            0.66
        } else {
            0.40
        };
        let bough_len = h * if i % 2 == 0 { 0.34 } else { 0.27 };
        let bough_em = [
            glow_color[0] * 0.38,
            glow_color[1] * 0.28,
            glow_color[2] * 0.10,
        ];
        let bough = build_cylinder_mesh(
            trunk_r * 0.28,
            trunk_r * 0.10,
            bough_len,
            7,
            trunk_color,
            [0.58, 0.12],
            bough_em,
        );
        let bough_rot =
            pp_base::Quat::from_rotation_y(-a) * pp_base::Quat::from_rotation_z(-(PI * 0.5 - elev));
        let bough_dir = bough_rot * Vec3::Y;
        let bough_start = crown_base + Vec3::new(0.0, (i % 3) as f32 * h * 0.048, 0.0);
        m.append_transformed(
            &bough,
            Mat4::from_rotation_translation(
                bough_rot,
                bough_start + bough_dir * (bough_len * 0.48),
            ),
            None,
            None,
        );

        let mid_joint = bough_start + bough_dir * (bough_len * 0.62);
        let tip = bough_start + bough_dir * bough_len;

        for fork_side in [-1.0_f32, 1.0_f32] {
            let fa = a + fork_side * 0.52;
            let fe = (elev + fork_side * 0.16).clamp(0.18, 1.12);
            let sub_len = bough_len * 0.56;
            let sub_rot = pp_base::Quat::from_rotation_y(-fa)
                * pp_base::Quat::from_rotation_z(-(PI * 0.5 - fe));
            let sub_dir = sub_rot * Vec3::Y;
            let sub_limb = build_cylinder_mesh(
                trunk_r * 0.12,
                trunk_r * 0.035,
                sub_len,
                5,
                trunk_color,
                [0.58, 0.10],
                bough_em,
            );
            m.append_transformed(
                &sub_limb,
                Mat4::from_rotation_translation(sub_rot, mid_joint + sub_dir * (sub_len * 0.48)),
                None,
                None,
            );

            let sub_tip = mid_joint + sub_dir * sub_len;
            for spray in 0..4_usize {
                let sa = fa + (spray as f32 - 1.5) * 0.58;
                let s_dir = Vec3::new(
                    sa.cos() * 0.90,
                    0.24 - (spray % 2) as f32 * 0.34,
                    sa.sin() * 0.90,
                );
                push_frond_spray(
                    &mut m,
                    sub_tip - s_dir * (h * 0.015),
                    s_dir,
                    h * (0.14 + (spray % 2) as f32 * 0.045),
                    h * 0.105,
                    inner_em,
                    outer_em,
                    frond_inner,
                    frond_outer,
                );
            }
        }

        for spray in 0..5_usize {
            let sa = a + (spray as f32 - 2.0) * 0.46;
            let pitch_y = if spray == 2 {
                0.46
            } else {
                0.16 - (spray % 2) as f32 * 0.28
            };
            let s_dir = Vec3::new(sa.cos() * 0.92, pitch_y, sa.sin() * 0.92);
            push_frond_spray(
                &mut m,
                tip - s_dir * (h * 0.02),
                s_dir,
                h * (0.175 + u8::from(spray == 2) as f32 * 0.045),
                h * 0.125,
                inner_em,
                outer_em,
                frond_inner,
                frond_outer,
            );
        }
    }

    // Soaring upper crown spire sprays framing an iconic golden world-tree peak.
    let apex = crown_base + Vec3::new(0.0, h * 0.18, 0.0);
    for i in 0..8_usize {
        let a = i as f32 / 8.0 * TAU + 0.3;
        let s_dir = Vec3::new(a.cos() * 0.72, 0.72, a.sin() * 0.72);
        push_frond_spray(
            &mut m,
            apex,
            s_dir,
            h * 0.22,
            h * 0.135,
            [
                glow_color[0] * 0.72,
                glow_color[1] * 0.54,
                glow_color[2] * 0.18,
            ],
            outer_em,
            frond_inner,
            frond_outer,
        );
    }
    m
}

/// Builds a 3-segment curved, tapered grass blade (`uv.y = 0.0` root to `1.0` tip) for shader wind bend.
pub fn build_grass_blade_mesh() -> MeshData {
    let mut m = MeshData::new();
    let base_col = [0.16, 0.175, 0.085, 1.0];
    let tip_col = [0.36, 0.34, 0.14, 1.0];
    let levels = [
        (0.00_f32, 0.065_f32, 0.00_f32, 0.00_f32, 0.55_f32),
        (0.32_f32, 0.048_f32, 0.025_f32, 0.34_f32, 0.78_f32),
        (0.68_f32, 0.026_f32, 0.085_f32, 0.70_f32, 0.92_f32),
        (1.00_f32, 0.004_f32, 0.175_f32, 1.00_f32, 1.00_f32),
    ];

    for pair in levels.windows(2) {
        let (y0, w0, z0, v0, ao0) = pair[0];
        let (y1, w1, z1, v1, ao1) = pair[1];
        let c0 = lerp_col4(base_col, tip_col, v0);
        let c1 = lerp_col4(base_col, tip_col, v1);
        let n = [0.0, 0.28, 0.96];
        m.push_quad(
            PbrVertex::new([-w0, y0, z0], n, c0, [0.0, v0, 0.68, 0.0], [0.0; 3], ao0),
            PbrVertex::new([w0, y0, z0], n, c0, [1.0, v0, 0.68, 0.0], [0.0; 3], ao0),
            PbrVertex::new([w1, y1, z1], n, c1, [1.0, v1, 0.68, 0.0], [0.0; 3], ao1),
            PbrVertex::new([-w1, y1, z1], n, c1, [0.0, v1, 0.68, 0.0], [0.0; 3], ao1),
        );
    }
    m
}

/// Unlit 3D debug line vertex (`pos`, `color`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebugLineVertex {
    /// World-space position.
    pub pos: [f32; 3],
    /// Linear RGBA color.
    pub color: [f32; 4],
}

impl DebugLineVertex {
    /// Packs this vertex into 7 contiguous `f32` scalars.
    #[inline]
    pub const fn to_raw(&self) -> [f32; 7] {
        [
            self.pos[0],
            self.pos[1],
            self.pos[2],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ]
    }
}

/// Batch builder for 3D wireframe debug lines.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DebugLineBatch {
    /// Paired line-list vertices (`len % 2 == 0`).
    pub vertices: Vec<DebugLineVertex>,
}

impl DebugLineBatch {
    /// Creates an empty debug line batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears all queued line segments.
    pub fn clear(&mut self) {
        self.vertices.clear();
    }

    /// Pushes one line segment from `a` to `b`.
    pub fn push_line(&mut self, a: Vec3, b: Vec3, color: [f32; 4]) {
        self.vertices.push(DebugLineVertex {
            pos: a.to_array(),
            color,
        });
        self.vertices.push(DebugLineVertex {
            pos: b.to_array(),
            color,
        });
    }

    /// Pushes the 12 wireframe edges of an axis-aligned bounding box.
    pub fn push_aabb(&mut self, min: Vec3, max: Vec3, color: [f32; 4]) {
        let c000 = Vec3::new(min.x, min.y, min.z);
        let c100 = Vec3::new(max.x, min.y, min.z);
        let c010 = Vec3::new(min.x, max.y, min.z);
        let c110 = Vec3::new(max.x, max.y, min.z);
        let c001 = Vec3::new(min.x, min.y, max.z);
        let c101 = Vec3::new(max.x, min.y, max.z);
        let c011 = Vec3::new(min.x, max.y, max.z);
        let c111 = Vec3::new(max.x, max.y, max.z);

        let edges = [
            (c000, c100),
            (c100, c110),
            (c110, c010),
            (c010, c000),
            (c001, c101),
            (c101, c111),
            (c111, c011),
            (c011, c001),
            (c000, c001),
            (c100, c101),
            (c110, c111),
            (c010, c011),
        ];
        for (a, b) in edges {
            self.push_line(a, b, color);
        }
    }

    /// Pushes three orthogonal great-circle rings representing a sphere.
    pub fn push_sphere_wire(&mut self, center: Vec3, radius: f32, segments: u32, color: [f32; 4]) {
        let segs = segments.max(8) as usize;
        let r = radius.abs();
        for i in 0..segs {
            let a0 = i as f32 / segs as f32 * TAU;
            let a1 = (i + 1) as f32 / segs as f32 * TAU;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            self.push_line(
                center + Vec3::new(c0 * r, s0 * r, 0.0),
                center + Vec3::new(c1 * r, s1 * r, 0.0),
                color,
            );
            self.push_line(
                center + Vec3::new(c0 * r, 0.0, s0 * r),
                center + Vec3::new(c1 * r, 0.0, s1 * r),
                color,
            );
            self.push_line(
                center + Vec3::new(0.0, c0 * r, s0 * r),
                center + Vec3::new(0.0, c1 * r, s1 * r),
                color,
            );
        }
    }

    /// Pushes a wireframe vertical capsule along `+Y` between `base` and `top`.
    pub fn push_capsule_wire(&mut self, base: Vec3, top: Vec3, radius: f32, color: [f32; 4]) {
        let segs = 12_usize;
        let r = radius.abs();
        for i in 0..segs {
            let a0 = i as f32 / segs as f32 * TAU;
            let a1 = (i + 1) as f32 / segs as f32 * TAU;
            let d0 = Vec3::new(a0.cos() * r, 0.0, a0.sin() * r);
            let d1 = Vec3::new(a1.cos() * r, 0.0, a1.sin() * r);
            self.push_line(base + d0, base + d1, color);
            self.push_line(top + d0, top + d1, color);
        }
        for i in 0..4_usize {
            let a = i as f32 * (PI * 0.5);
            let offset = Vec3::new(a.cos() * r, 0.0, a.sin() * r);
            self.push_line(base + offset, top + offset, color);
        }
    }

    /// Flattens all queued line vertices into contiguous `f32` scalars.
    pub fn packed_vertices(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.vertices.len() * 7);
        for v in &self.vertices {
            out.extend_from_slice(&v.to_raw());
        }
        out
    }
}

#[inline]
fn safe_normalize(v: Vec3, fallback: Vec3) -> Vec3 {
    let len_sq = v.length_squared();
    if len_sq > 1e-10 && len_sq.is_finite() {
        v / len_sq.sqrt()
    } else {
        fallback
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_col4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        lerp(a[0], b[0], t),
        lerp(a[1], b[1], t),
        lerp(a[2], b[2], t),
        lerp(a[3], b[3], t),
    ]
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn hash2(x: f32, y: f32) -> f32 {
    let s = (x * 127.1 + y * 311.7).sin() * 43_758.547;
    s - s.floor()
}
