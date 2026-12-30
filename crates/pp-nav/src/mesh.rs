//! 3D navigation mesh construction with slope filtering, layer-preserving 3D
//! vertex welding, and shared-edge portal linking across ramps and stairs.

use std::collections::HashMap;

use pp_base::{EngineError, EngineResult, Vec3};

use crate::abi::NavPolyDesc;

/// Configuration controlling how triangle soup is converted into a [`NavMesh3D`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavBuildConfig {
    /// Maximum walkable surface slope in degrees measured from straight up (`+Y`).
    /// Must be finite and in `[0.0, 90.0)`.
    pub max_slope_deg: f32,
    /// Maximum 3D Euclidean distance for welding coincident vertices.
    /// Must be finite and strictly positive.
    pub weld_tolerance: f32,
    /// Default navigation area identifier assigned to built polygons.
    pub area_id: u32,
}

impl Default for NavBuildConfig {
    fn default() -> Self {
        Self {
            max_slope_deg: 45.0,
            weld_tolerance: 1e-3,
            area_id: 0,
        }
    }
}

/// Directed portal across a shared edge from the owning polygon to a neighbor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavPortal {
    /// Index of the adjacent walkable polygon.
    pub neighbor: u32,
    /// Left edge endpoint when viewed from the owning polygon toward `neighbor`.
    pub left: Vec3,
    /// Right edge endpoint when viewed from the owning polygon toward `neighbor`.
    pub right: Vec3,
    /// Local edge index (`0`, `1`, or `2`) on the owning polygon.
    pub edge_index: u8,
    /// 3D length of the shared portal edge.
    pub width: f32,
}

/// Single walkable triangular polygon in a [`NavMesh3D`].
#[derive(Debug, Clone, PartialEq)]
pub struct NavPoly3D {
    /// Stable polygon index within the mesh.
    pub index: u32,
    /// Welded vertex indices into [`NavMesh3D::vertices`].
    pub vertices: [u32; 3],
    /// Centroid of the triangle in 3D world space.
    pub center: Vec3,
    /// Upward-facing unit surface normal (`normal.y > 0.0`).
    pub normal: Vec3,
    /// Triangle surface area in square meters.
    pub area: f32,
    /// Minimum vertex Y coordinate.
    pub min_y: f32,
    /// Maximum vertex Y coordinate.
    pub max_y: f32,
    /// Navigation area identifier.
    pub area_id: u32,
    /// Traversal flag bitmask.
    pub flags: u32,
    /// Outgoing portals to adjacent walkable polygons.
    pub portals: Vec<NavPortal>,
}

impl NavPoly3D {
    /// Converts this polygon into its C-ABI summary descriptor.
    #[inline]
    pub fn to_abi_desc(&self) -> NavPolyDesc {
        NavPolyDesc {
            index: self.index,
            vertex_count: 3,
            area_id: self.area_id,
            flags: self.flags,
            center: self.center.to_array(),
            normal: self.normal.to_array(),
        }
    }
}

/// Walkable 3D polygon navigation mesh supporting stacked vertical layers,
/// ramps, stairs, and fast portal adjacency queries.
#[derive(Debug, Clone)]
pub struct NavMesh3D {
    vertices: Vec<Vec3>,
    polys: Vec<NavPoly3D>,
    blocked: Vec<bool>,
    config: NavBuildConfig,
    bounds: Option<(Vec3, Vec3)>,
}

impl NavMesh3D {
    /// Replaces the obstacle set with vertical cylinders (base center, radius, height).
    /// Conservatively disables whole polygons by height range and horizontal footprint.
    /// Baked indices remain stable. Replan existing paths after changing obstacles.
    pub fn set_obstacles(&mut self, obstacles: &[(Vec3, f32, f32)]) -> EngineResult<()> {
        if obstacles.is_empty() {
            self.blocked.clear();
            return Ok(());
        }
        for &(base, radius, height) in obstacles {
            if !base.is_finite()
                || !radius.is_finite()
                || radius <= 0.0
                || !(base.y + height).is_finite()
                || height <= 0.0
            {
                return Err(EngineError::InvalidArgument(
                    "invalid obstacle cylinder".into(),
                ));
            }
        }
        let mut blocked = Vec::new();
        blocked
            .try_reserve_exact(self.polys.len())
            .map_err(|_| EngineError::OutOfCapacity("obstacle mask allocation failed".into()))?;
        for poly in &self.polys {
            let [a, b, c] = poly.vertices.map(|i| self.vertices[i as usize].as_dvec3());
            blocked.push(obstacles.iter().any(|&(base, radius, height)| {
                if base.y > poly.max_y || base.y + height < poly.min_y {
                    return false;
                }
                let p = base.as_dvec3();
                let mut inside = true;
                for (from, to) in [(a, b), (b, c), (c, a)] {
                    let edge = to - from;
                    let delta = p - from;
                    inside &= edge.z * delta.x >= edge.x * delta.z;
                    let t = ((edge.x * delta.x + edge.z * delta.z)
                        / (edge.x * edge.x + edge.z * edge.z))
                        .clamp(0.0, 1.0);
                    let gap = delta - edge * t;
                    if gap.x * gap.x + gap.z * gap.z <= f64::from(radius).powi(2) {
                        return true;
                    }
                }
                inside
            }));
        }
        self.blocked = blocked;
        Ok(())
    }

    /// Returns whether a baked polygon is currently traversable.
    pub fn is_walkable(&self, index: u32) -> bool {
        self.poly(index).is_some() && !self.blocked.get(index as usize).copied().unwrap_or(false)
    }

    /// Returns the welded 3D vertex buffer.
    #[inline]
    pub fn vertices(&self) -> &[Vec3] {
        &self.vertices
    }

    /// Returns all walkable polygons stored in the mesh.
    #[inline]
    pub fn polys(&self) -> &[NavPoly3D] {
        &self.polys
    }

    /// Returns the polygon at `index`, if present.
    #[inline]
    pub fn poly(&self, index: u32) -> Option<&NavPoly3D> {
        self.polys.get(index as usize)
    }

    /// Returns the configuration used to build this mesh.
    #[inline]
    pub fn config(&self) -> &NavBuildConfig {
        &self.config
    }

    /// Returns the number of walkable polygons in this mesh.
    #[inline]
    pub fn poly_count(&self) -> usize {
        self.polys.len()
    }

    /// Returns `true` if this mesh contains no walkable polygons.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.polys.is_empty()
    }

    /// Returns the axis-aligned world bounds `(min, max)` covering all vertices.
    #[inline]
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.bounds
    }

    /// Returns the 3 world-space corner vertices for `poly_index`.
    #[inline]
    pub fn poly_vertices(&self, poly_index: u32) -> Option<[Vec3; 3]> {
        let poly = self.poly(poly_index)?;
        let a = *self.vertices.get(poly.vertices[0] as usize)?;
        let b = *self.vertices.get(poly.vertices[1] as usize)?;
        let c = *self.vertices.get(poly.vertices[2] as usize)?;
        Some([a, b, c])
    }

    /// Returns the closest point on the 3D triangle for `poly_index`.
    #[inline]
    pub fn closest_point_on_poly(&self, poly_index: u32, point: Vec3) -> Option<Vec3> {
        if !point.is_finite() {
            return None;
        }
        let [a, b, c] = self.poly_vertices(poly_index)?;
        Some(closest_point_on_triangle(point, a, b, c))
    }

    /// Samples the interpolated surface height `y` on `poly_index` at `(x, z)`.
    ///
    /// Barycentric weights are clamped to `[0, 1]` so boundary queries remain
    /// bounded within the polygon's vertical range.
    pub fn sample_poly_height(&self, poly_index: u32, x: f32, z: f32) -> Option<f32> {
        if !x.is_finite() || !z.is_finite() {
            return None;
        }
        let [a, b, c] = self.poly_vertices(poly_index)?;
        let v0x = b.x - a.x;
        let v0z = b.z - a.z;
        let v1x = c.x - a.x;
        let v1z = c.z - a.z;
        let v2x = x - a.x;
        let v2z = z - a.z;

        let denom = v0x * v1z - v1x * v0z;
        if denom.abs() <= 1e-8 || !denom.is_finite() {
            return None;
        }
        let inv_denom = 1.0 / denom;
        let mut v = (v2x * v1z - v1x * v2z) * inv_denom;
        let mut w = (v0x * v2z - v2x * v0z) * inv_denom;
        let mut u = 1.0 - v - w;

        // Clamp onto the triangle so slight floating-point drift at edges stays bounded.
        if u < 0.0 || v < 0.0 || w < 0.0 {
            u = u.max(0.0);
            v = v.max(0.0);
            w = w.max(0.0);
            let sum = u + v + w;
            if sum <= 1e-8 || !sum.is_finite() {
                return None;
            }
            u /= sum;
            v /= sum;
            w /= sum;
        }

        Some(u * a.y + v * b.y + w * c.y)
    }

    /// Returns `true` if `(point.x, point.z)` falls inside or within `epsilon`
    /// of the XZ projection of `poly_index`.
    pub fn contains_point_xz(&self, poly_index: u32, point: Vec3, epsilon: f32) -> bool {
        if !point.is_finite() || !epsilon.is_finite() || epsilon < 0.0 {
            return false;
        }
        let Some([a, b, c]) = self.poly_vertices(poly_index) else {
            return false;
        };
        let v0x = b.x - a.x;
        let v0z = b.z - a.z;
        let v1x = c.x - a.x;
        let v1z = c.z - a.z;
        let v2x = point.x - a.x;
        let v2z = point.z - a.z;

        let denom = v0x * v1z - v1x * v0z;
        if denom.abs() <= 1e-8 {
            return false;
        }
        let inv_denom = 1.0 / denom;
        let v = (v2x * v1z - v1x * v2z) * inv_denom;
        let w = (v0x * v2z - v2x * v0z) * inv_denom;
        let u = 1.0 - v - w;
        u >= -epsilon && v >= -epsilon && w >= -epsilon
    }
}

/// Builds a [`NavMesh3D`] from indexed 3D triangle soup.
///
/// The builder:
/// 1. Validates inputs and configuration.
/// 2. Rejects degenerate triangles and downward or overly steep faces using
///    `config.max_slope_deg`.
/// 3. Welds vertices using full 3D Euclidean distance (`config.weld_tolerance`)
///    so stacked bridge and floor layers remain distinct.
/// 4. Links shared-edge portals across flat regions, ramps, and stairs with
///    consistent left/right endpoints for funnel smoothing.
pub fn build_navmesh_from_triangles(
    positions: &[Vec3],
    indices: &[u32],
    config: NavBuildConfig,
) -> EngineResult<NavMesh3D> {
    if !config.max_slope_deg.is_finite()
        || config.max_slope_deg < 0.0
        || config.max_slope_deg >= 90.0
    {
        return Err(EngineError::InvalidArgument(
            "max_slope_deg must be finite and in [0.0, 90.0)".to_owned(),
        ));
    }
    if !config.weld_tolerance.is_finite() || config.weld_tolerance <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "weld_tolerance must be finite and strictly positive".to_owned(),
        ));
    }
    if !indices.len().is_multiple_of(3) {
        return Err(EngineError::InvalidArgument(
            "triangle index buffer length must be a multiple of 3".to_owned(),
        ));
    }

    let cos_max_slope = config.max_slope_deg.to_radians().cos();
    let slope_threshold = (cos_max_slope - 1e-6).max(1e-6);

    let mut welder = VertexWelder3D::new(config.weld_tolerance);
    let mut polys: Vec<NavPoly3D> = Vec::new();
    let mut edge_map: HashMap<(u32, u32), Vec<EdgeRef>> = HashMap::new();

    let capacity = || EngineError::OutOfCapacity("navigation geometry allocation failed".into());
    polys
        .try_reserve_exact(indices.len() / 3)
        .map_err(|_| capacity())?;
    edge_map
        .try_reserve(indices.len())
        .map_err(|_| capacity())?;
    for &tri in indices.as_chunks::<3>().0 {
        let p0 = *positions.get(tri[0] as usize).ok_or_else(|| {
            EngineError::InvalidArgument("triangle index out of bounds".to_owned())
        })?;
        let p1 = *positions.get(tri[1] as usize).ok_or_else(|| {
            EngineError::InvalidArgument("triangle index out of bounds".to_owned())
        })?;
        let p2 = *positions.get(tri[2] as usize).ok_or_else(|| {
            EngineError::InvalidArgument("triangle index out of bounds".to_owned())
        })?;

        if !p0.is_finite() || !p1.is_finite() || !p2.is_finite() {
            return Err(EngineError::InvalidArgument(
                "triangle vertex positions must be finite".to_owned(),
            ));
        }

        let cross = (p1 - p0).cross(p2 - p0);
        let cross_len = cross.length();
        if !cross_len.is_finite() {
            return Err(EngineError::InvalidArgument(
                "triangle area overflow".into(),
            ));
        }
        if cross_len <= 1e-6 {
            continue;
        }
        let normal = cross / cross_len;
        if normal.y < slope_threshold {
            continue;
        }

        let v0 = welder.weld(p0)?;
        let v1 = welder.weld(p1)?;
        let v2 = welder.weld(p2)?;
        if v0 == v1 || v1 == v2 || v2 == v0 {
            continue;
        }

        let wp0 = welder.vertices[v0 as usize];
        let wp1 = welder.vertices[v1 as usize];
        let wp2 = welder.vertices[v2 as usize];
        let w_cross = (wp1 - wp0).cross(wp2 - wp0);
        let w_cross_len = w_cross.length();
        if !w_cross_len.is_finite() {
            return Err(EngineError::InvalidArgument("welded area overflow".into()));
        }
        if w_cross_len <= 1e-6 {
            continue;
        }
        let w_normal = w_cross / w_cross_len;
        if w_normal.y < slope_threshold {
            continue;
        }

        let poly_index = u32::try_from(polys.len()).map_err(|_| {
            EngineError::OutOfCapacity("navmesh exceeded u32 polygon index range".to_owned())
        })?;
        let center = (wp0 + wp1 + wp2) * (1.0 / 3.0);
        let min_y = wp0.y.min(wp1.y).min(wp2.y);
        let max_y = wp0.y.max(wp1.y).max(wp2.y);

        if !center.is_finite() {
            return Err(EngineError::InvalidArgument(
                "triangle center overflow".into(),
            ));
        }
        let mut portals = Vec::new();
        portals.try_reserve_exact(3).map_err(|_| capacity())?;
        polys.push(NavPoly3D {
            index: poly_index,
            vertices: [v0, v1, v2],
            center,
            normal: w_normal,
            area: w_cross_len * 0.5,
            min_y,
            max_y,
            area_id: config.area_id,
            flags: 0,
            portals,
        });

        let edges = [(v0, v1, 0u8), (v1, v2, 1u8), (v2, v0, 2u8)];
        for (a, b, edge_index) in edges {
            let key = canonical_edge_key(a, b);
            let refs = edge_map.entry(key).or_default();
            if refs.len() >= 2 || refs.first().is_some_and(|e| e.a == a) {
                return Err(EngineError::InvalidArgument(
                    "non-manifold or duplicate navigation edge".into(),
                ));
            }
            refs.try_reserve(1).map_err(|_| capacity())?;
            refs.push(EdgeRef {
                poly_index,
                edge_index,
                a,
                b,
            });
        }
    }

    let vertices = welder.vertices;
    link_shared_edge_portals(&vertices, &mut polys, &edge_map)?;

    let bounds = compute_bounds(&vertices);

    Ok(NavMesh3D {
        vertices,
        blocked: Vec::new(),
        polys,
        config,
        bounds,
    })
}

#[derive(Debug, Clone, Copy)]
struct EdgeRef {
    poly_index: u32,
    edge_index: u8,
    a: u32,
    b: u32,
}

#[inline]
fn canonical_edge_key(a: u32, b: u32) -> (u32, u32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// 2D signed area in XZ plane viewed from `+Y`:
/// `((b - a) x (c - a)).y`.
///
/// Positive when `c` lies strictly to the left of directed segment `a -> b`.
#[inline]
pub(crate) fn tri_area_2d(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    (b.z - a.z) * (c.x - a.x) - (b.x - a.x) * (c.z - a.z)
}

fn link_shared_edge_portals(
    vertices: &[Vec3],
    polys: &mut [NavPoly3D],
    edge_map: &HashMap<(u32, u32), Vec<EdgeRef>>,
) -> EngineResult<()> {
    // Collect sorted keys so portal vectors are built deterministically.
    let mut keys = Vec::new();
    keys.try_reserve_exact(edge_map.len())
        .map_err(|_| EngineError::OutOfCapacity("portal key allocation failed".into()))?;
    keys.extend(edge_map.keys().copied());
    keys.sort_unstable();

    for key in keys {
        let Some(refs) = edge_map.get(&key) else {
            continue;
        };
        if refs.len() == 2 {
            let e0 = refs[0];
            let e1 = refs[1];
            if e0.poly_index != e1.poly_index {
                push_portal(vertices, polys, e0, e1.poly_index);
                push_portal(vertices, polys, e1, e0.poly_index);
            }
        }
    }
    Ok(())
}

fn push_portal(vertices: &[Vec3], polys: &mut [NavPoly3D], edge: EdgeRef, neighbor: u32) {
    let poly = &mut polys[edge.poly_index as usize];
    if poly.portals.iter().any(|p| p.neighbor == neighbor) {
        return;
    }
    let pa = vertices[edge.a as usize];
    let pb = vertices[edge.b as usize];

    // Orient portal endpoints left/right relative to looking outward from the
    // owning polygon's centroid so SSFA receives a non-inverted funnel.
    let (left, right) = if tri_area_2d(poly.center, pa, pb) >= 0.0 {
        (pb, pa)
    } else {
        (pa, pb)
    };
    let width = left.distance(right);
    poly.portals.push(NavPortal {
        neighbor,
        left,
        right,
        edge_index: edge.edge_index,
        width,
    });
}

fn compute_bounds(vertices: &[Vec3]) -> Option<(Vec3, Vec3)> {
    let first = *vertices.first()?;
    let mut min = first;
    let mut max = first;
    for &v in &vertices[1..] {
        min = min.min(v);
        max = max.max(v);
    }
    Some((min, max))
}

struct VertexWelder3D {
    tolerance: f32,
    tolerance_sq: f32,
    inv_cell_size: f64,
    grid: HashMap<(i64, i64, i64), Vec<u32>>,
    vertices: Vec<Vec3>,
}

impl VertexWelder3D {
    fn new(tolerance: f32) -> Self {
        Self {
            tolerance,
            tolerance_sq: tolerance * tolerance,
            inv_cell_size: 1.0 / f64::from(tolerance),
            grid: HashMap::new(),
            vertices: Vec::new(),
        }
    }

    fn cell_coord(&self, point: Vec3) -> EngineResult<(i64, i64, i64)> {
        let cx = (f64::from(point.x) * self.inv_cell_size).floor();
        let cy = (f64::from(point.y) * self.inv_cell_size).floor();
        let cz = (f64::from(point.z) * self.inv_cell_size).floor();
        let limit = (i64::MAX / 2) as f64;
        if cx.abs() >= limit || cy.abs() >= limit || cz.abs() >= limit {
            return Err(EngineError::InvalidArgument(format!(
                "vertex coordinate exceeds welding grid bounds for tolerance {}",
                self.tolerance
            )));
        }
        Ok((cx as i64, cy as i64, cz as i64))
    }

    fn weld(&mut self, point: Vec3) -> EngineResult<u32> {
        let (cx, cy, cz) = self.cell_coord(point)?;
        let mut best: Option<(u32, f32)> = None;

        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(bucket) = self.grid.get(&(cx + dx, cy + dy, cz + dz)) {
                        for &idx in bucket {
                            let dist_sq = self.vertices[idx as usize].distance_squared(point);
                            if dist_sq <= self.tolerance_sq {
                                let replace = match best {
                                    None => true,
                                    Some((best_idx, best_dist)) => {
                                        dist_sq < best_dist
                                            || (dist_sq == best_dist && idx < best_idx)
                                    }
                                };
                                if replace {
                                    best = Some((idx, dist_sq));
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some((idx, _)) = best {
            return Ok(idx);
        }

        let new_idx = u32::try_from(self.vertices.len()).map_err(|_| {
            EngineError::OutOfCapacity("navmesh exceeded u32 vertex index range".to_owned())
        })?;
        let capacity = |_| EngineError::OutOfCapacity("vertex weld allocation failed".into());
        self.vertices.try_reserve(1).map_err(capacity)?;
        self.grid.try_reserve(1).map_err(capacity)?;
        let bucket = self.grid.entry((cx, cy, cz)).or_default();
        bucket.try_reserve(1).map_err(capacity)?;
        self.vertices.push(point);
        bucket.push(new_idx);
        Ok(new_idx)
    }
}

/// Computes the exact closest point on 3D triangle `(a, b, c)` to `p`
/// (Ericson, *Real-Time Collision Detection*, Section 5.1.5).
pub(crate) fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a + ab * v;
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a + ac * w;
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + (c - b) * w;
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a + ab * v + ac * w
}
