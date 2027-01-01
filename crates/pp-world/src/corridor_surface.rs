//! Read-only offline incident-face slope diagnostic on a raw authored
//! heightfield. This is not a runtime navigation or road-clearance certificate.

use crate::corridor_grade::{MAX_GRADE_SAMPLES, MAX_GRADE_SEGMENTS};
use pp_base::{EngineError, EngineResult};

/// Maximum unique canonical faces in a bounded authored edge sequence.
pub const MAX_AUDIT_FACES: usize = 2 * MAX_GRADE_SEGMENTS;

#[derive(Debug, Clone, Copy)]
pub struct CorridorSurfaceAuditRequest<'a> {
    pub corner: [f64; 2],
    pub spacing: f64,
    /// Ordered row-major sample IDs. Consecutive IDs must be a canonical
    /// axis or same-sign diagonal edge. Nonconsecutive repeats are valid.
    pub sample_ids: &'a [usize],
    pub max_face_grade: f64,
    pub max_samples: usize,
    pub max_segments: usize,
    pub max_faces: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorridorFaceSlope {
    /// 2 * row-major cell ordinal + canonical triangle ordinal (0 or 1).
    pub face_id: usize,
    pub grade: f64,
    pub violates: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorridorEdgeSlope {
    pub from_sample: usize,
    pub to_sample: usize,
    pub grade: f64,
    /// Sorted incident face IDs; second slot absent for a boundary edge.
    pub face_ids: [Option<usize>; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct CorridorSurfaceAudit {
    /// True only if every uniquely incident raw canonical face passes the
    /// caller's strict ratio threshold. Not a navigability or cause claim.
    pub passed: bool,
    pub max_edge_grade: f64,
    pub max_face_grade: f64,
    pub violating_faces: usize,
    pub faces: Vec<CorridorFaceSlope>,
    pub edges: Vec<CorridorEdgeSlope>,
}

/// Audit the maximum rise/run gradient of each unique canonical triangle
/// incident to the supplied ordered sample edges. Exact decoded f32 heights
/// promote to f64; horizontal differences use the actual representable
/// absolute grid coordinates. Ratio equality passes; over-grade is a valid
/// diagnostic result, not malformed input. Upper work: at most eight
/// candidate triangles per edge and two retained incident IDs per edge,
/// sorted/deduplicated once. No entire-grid face scan or automatic repair.
pub fn audit_heightfield_corridor_surface(
    width: u32,
    depth: u32,
    heights: &[f32],
    r: CorridorSurfaceAuditRequest<'_>,
) -> EngineResult<CorridorSurfaceAudit> {
    let invalid = || {
        EngineError::InvalidArgument(
            "invalid authored corridor surface audit input/arithmetic".into(),
        )
    };
    let capacity = || EngineError::OutOfCapacity("authored corridor surface audit capacity".into());
    if width < 2
        || depth < 2
        || !r.spacing.is_finite()
        || r.spacing <= 0.
        || !r.corner.iter().all(|v| v.is_finite())
        || !r.max_face_grade.is_finite()
        || r.max_face_grade < 0.
        || r.sample_ids.len() < 2
    {
        return Err(invalid());
    }
    let w = width as usize;
    let h = depth as usize;
    let count = w.checked_mul(h).ok_or_else(capacity)?;
    let segments = r.sample_ids.len() - 1;
    if r.max_samples == 0
        || r.max_samples > MAX_GRADE_SAMPLES
        || count > r.max_samples
        || r.max_segments == 0
        || r.max_segments > MAX_GRADE_SEGMENTS
        || segments > r.max_segments
        || r.max_faces == 0
        || r.max_faces > MAX_AUDIT_FACES
    {
        return Err(capacity());
    }
    if heights.len() != count
        || !heights.iter().all(|v| v.is_finite())
        || r.sample_ids.iter().any(|&id| id >= count)
    {
        return Err(invalid());
    }
    let axis = |corner: f64, n: u32| -> EngineResult<f64> {
        let mut last = corner;
        for i in 1..n {
            let next = corner + f64::from(i) * r.spacing;
            let delta = next - last;
            if !next.is_finite()
                || next <= last
                || !(delta * delta).is_finite()
                || delta * delta <= 1e-9
            {
                return Err(invalid());
            }
            last = next;
        }
        Ok(last)
    };
    let dx = axis(r.corner[0], width)? - r.corner[0];
    let dz = axis(r.corner[1], depth)? - r.corner[1];
    if !(dx * dx + dz * dz).is_finite() {
        return Err(invalid());
    }
    let xx = |x: usize| r.corner[0] + x as f64 * r.spacing;
    let zz = |z: usize| r.corner[1] + z as f64 * r.spacing;
    let mut edges = Vec::new();
    edges.try_reserve_exact(segments).map_err(|_| capacity())?;
    let mut id_union = Vec::new();
    id_union
        .try_reserve_exact(segments * 2)
        .map_err(|_| capacity())?;
    let mut max_edge_grade = 0.0_f64;
    for pair in r.sample_ids.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (ax, az) = (a % w, a / w);
        let (bx, bz) = (b % w, b / w);
        let dx = bx as i64 - ax as i64;
        let dz = bz as i64 - az as i64;
        if !((dx.abs() + dz.abs() == 1) || (dx == dz && dx.abs() == 1)) {
            return Err(invalid());
        }
        let distance = (xx(bx) - xx(ax)).hypot(zz(bz) - zz(az));
        let grade = (f64::from(heights[b]) - f64::from(heights[a])).abs() / distance;
        if !distance.is_finite() || distance <= 0. || !grade.is_finite() {
            return Err(invalid());
        }
        max_edge_grade = max_edge_grade.max(grade);
        let (min_x, min_z) = (ax.min(bx), az.min(bz));
        let mut incident = [None; 2];
        let mut found = 0;
        // A cell containing both endpoints must have its origin at min
        // endpoint or one index earlier in either axis. Only four possible
        // cells; test membership in the actual two canonical triangles.
        for z in min_z.saturating_sub(1)..=min_z.min(h - 2) {
            for x in min_x.saturating_sub(1)..=min_x.min(w - 2) {
                let first = z * w + x;
                let right = first + 1;
                let bottom = first + w;
                let opposite = bottom + 1;
                for (triangle, face) in [[first, bottom, opposite], [first, opposite, right]]
                    .into_iter()
                    .enumerate()
                {
                    if face.contains(&a) && face.contains(&b) {
                        if found == 2 {
                            return Err(invalid());
                        }
                        let id = 2 * (z * (w - 1) + x) + triangle;
                        incident[found] = Some(id);
                        found += 1;
                        id_union.push(id);
                    }
                }
            }
        }
        let boundary =
            (ax == bx && (ax == 0 || ax == w - 1)) || (az == bz && (az == 0 || az == h - 1));
        if found != if boundary { 1 } else { 2 } {
            return Err(invalid());
        }
        edges.push(CorridorEdgeSlope {
            from_sample: a,
            to_sample: b,
            grade,
            face_ids: incident,
        });
    }
    id_union.sort_unstable();
    id_union.dedup();
    if id_union.len() > r.max_faces {
        return Err(capacity());
    }
    let mut faces = Vec::new();
    faces
        .try_reserve_exact(id_union.len())
        .map_err(|_| capacity())?;
    let mut max_face_grade = 0.0_f64;
    let mut violating_faces = 0;
    for id in id_union {
        let cell = id / 2;
        let x = cell % (w - 1);
        let z = cell / (w - 1);
        let a = z * w + x;
        let b = a + 1;
        let c = a + w;
        let d = c + 1;
        let ha = f64::from(heights[a]);
        let hb = f64::from(heights[b]);
        let hc = f64::from(heights[c]);
        let hd = f64::from(heights[d]);
        let dx = xx(x + 1) - xx(x);
        let dz = zz(z + 1) - zz(z);
        let (gx, gz) = if id % 2 == 0 {
            ((hd - hc) / dx, (hc - ha) / dz)
        } else {
            ((hb - ha) / dx, (hd - hb) / dz)
        };
        let grade = gx.hypot(gz);
        if !gx.is_finite() || !gz.is_finite() || !grade.is_finite() {
            return Err(invalid());
        }
        let violates = grade > r.max_face_grade;
        violating_faces += usize::from(violates);
        max_face_grade = max_face_grade.max(grade);
        faces.push(CorridorFaceSlope {
            face_id: id,
            grade,
            violates,
        });
    }
    Ok(CorridorSurfaceAudit {
        passed: violating_faces == 0,
        max_edge_grade,
        max_face_grade,
        violating_faces,
        faces,
        edges,
    })
}

/// Explicit repair of caller-listed free incident vertices, with fixed
/// centerline and a strict collateral guard. No global feasibility claim.
#[derive(Debug, Clone, Copy)]
pub struct CorridorFaceRepairRequest<'a> {
    pub audit: CorridorSurfaceAuditRequest<'a>,
    pub mutable_sample_ids: &'a [usize],
    pub max_cut: f64,
    pub max_fill: f64,
    pub max_work: usize,
}

#[derive(Debug, Clone)]
pub struct CorridorFaceRepair {
    pub heights: Vec<f32>,
    pub changed_samples: Vec<usize>,
    pub max_cut: f64,
    pub max_fill: f64,
    pub before: CorridorSurfaceAudit,
    pub after: CorridorSurfaceAudit,
    pub collateral_faces: usize,
}

fn face_repair_invalid(message: impl Into<String>) -> EngineError {
    EngineError::InvalidArgument(message.into())
}

fn repair_face_vertices(w: usize, id: usize) -> [usize; 3] {
    let cell = id / 2;
    let a = cell / (w - 1) * w + cell % (w - 1);
    if id.is_multiple_of(2) {
        [a, a + w, a + w + 1]
    } else {
        [a, a + w + 1, a + 1]
    }
}

fn repair_gradient(w: usize, id: usize, corner: [f64; 2], spacing: f64, y: [f64; 3]) -> [f64; 2] {
    let cell = id / 2;
    let x = cell % (w - 1);
    let z = cell / (w - 1);
    let dx = (corner[0] + (x + 1) as f64 * spacing) - (corner[0] + x as f64 * spacing);
    let dz = (corner[1] + (z + 1) as f64 * spacing) - (corner[1] + z as f64 * spacing);
    if id.is_multiple_of(2) {
        [(y[2] - y[1]) / dx, (y[1] - y[0]) / dz]
    } else {
        [(y[2] - y[0]) / dx, (y[1] - y[2]) / dz]
    }
}

/// Intersection of the gradient disk and a line g = b + a*h. All
/// arithmetic is finite f64; ambiguous numerical boundaries fail closed
/// during the later strict audit of actual rounded f32 samples.
fn gradient_interval(b: [f64; 2], a: [f64; 2], limit: f64) -> EngineResult<[f64; 2]> {
    let s = a[0].hypot(a[1]);
    let u = [a[0] / s, a[1] / s];
    let p = u[0] * b[0] + u[1] * b[1];
    let q = (u[0] * b[1] - u[1] * b[0]).abs();
    if !s.is_finite() || s <= 0. || !p.is_finite() || !q.is_finite() || q > limit {
        return Err(face_repair_invalid("incident interval unavailable"));
    }
    let radius = if limit == 0. {
        0.
    } else {
        let t = q / limit;
        limit * ((1. - t) * (1. + t)).sqrt()
    };
    let lo = (-p - radius) / s;
    let hi = (-p + radius) / s;
    if !lo.is_finite() || !hi.is_finite() || lo > hi {
        return Err(face_repair_invalid("incident interval arithmetic"));
    }
    Ok([lo, hi])
}

fn next_up_f32(x: f32) -> f32 {
    if x == 0. {
        f32::from_bits(1)
    } else if x > 0. {
        f32::from_bits(x.to_bits() + 1)
    } else {
        f32::from_bits(x.to_bits() - 1)
    }
}

fn nearest_interval_f32(original: f32, lo: f64, hi: f64) -> EngineResult<f32> {
    if lo > hi || !lo.is_finite() || !hi.is_finite() {
        return Err(face_repair_invalid("empty evaluated repair interval"));
    }
    let orig = f64::from(original);
    if orig >= lo && orig <= hi {
        return Ok(original);
    }
    let mut value = orig.clamp(lo, hi) as f32;
    if f64::from(value) < lo {
        value = next_up_f32(value);
    }
    if f64::from(value) > hi {
        value = -next_up_f32(-value);
    }
    if !value.is_finite() || f64::from(value) < lo || f64::from(value) > hi {
        return Err(face_repair_invalid(
            "no accepted representable repair candidate",
        ));
    }
    Ok(value)
}

/// Generate one local nearest representable candidate per independent
/// incident free vertex, then reject if any incident or touched nonincident
/// face fails the exact caller policy. Unlisted/nonincident samples remain
/// bit-exact, including signed zero. This is not a coupled terrain solver.
/// Work limit counts conservative candidate-face visits, including both
/// full incident audits and collateral visits; grid validation/copy is
/// independently bounded by max_samples.
pub fn repair_heightfield_corridor_faces(
    width: u32,
    depth: u32,
    heights: &[f32],
    r: CorridorFaceRepairRequest<'_>,
) -> EngineResult<CorridorFaceRepair> {
    use crate::corridor_grade::MAX_GRADE_WORK;
    use std::collections::{BTreeMap, BTreeSet};
    let capacity = || EngineError::OutOfCapacity("corridor face repair capacity".into());
    if !r.max_cut.is_finite() || r.max_cut < 0. || !r.max_fill.is_finite() || r.max_fill < 0. {
        return Err(face_repair_invalid("invalid cut/fill bounds"));
    }
    if r.max_work == 0
        || r.max_work > MAX_GRADE_WORK
        || r.mutable_sample_ids.len() > r.audit.max_samples
    {
        return Err(capacity());
    }
    let segments = r.audit.sample_ids.len().saturating_sub(1);
    let work = segments
        .checked_mul(20)
        .and_then(|v| {
            r.mutable_sample_ids
                .len()
                .checked_mul(16)
                .and_then(|n| v.checked_add(n))
        })
        .ok_or_else(capacity)?;
    if work > r.max_work {
        return Err(capacity());
    }
    let before = audit_heightfield_corridor_surface(width, depth, heights, r.audit)?;
    let w = width as usize;
    let h = depth as usize;
    let fixed: BTreeSet<_> = r.audit.sample_ids.iter().copied().collect();
    let mut mutable = BTreeSet::new();
    for &id in r.mutable_sample_ids {
        if id >= heights.len() || fixed.contains(&id) || !mutable.insert(id) {
            return Err(face_repair_invalid(
                "invalid, duplicate or fixed centerline mutable sample",
            ));
        }
    }
    let mut intervals = BTreeMap::<usize, [f64; 2]>::new();
    let incident: BTreeSet<_> = before.faces.iter().map(|f| f.face_id).collect();
    for face in &before.faces {
        let v = repair_face_vertices(w, face.face_id);
        let mut free = v.iter().enumerate().filter(|(_, id)| mutable.contains(id));
        let first = free.next();
        if free.next().is_some() {
            return Err(face_repair_invalid("more than one mutable incident vertex"));
        }
        let Some((slot, &id)) = first else {
            if face.violates {
                return Err(face_repair_invalid(format!(
                    "fixed violating incident face {}",
                    face.face_id
                )));
            }
            continue;
        };
        let orig = f64::from(heights[id]);
        let mut y = v.map(|j| f64::from(heights[j]));
        y[slot] = 0.;
        let mut unit = [0.; 3];
        unit[slot] = 1.;
        let b = repair_gradient(w, face.face_id, r.audit.corner, r.audit.spacing, y);
        let a = repair_gradient(w, face.face_id, r.audit.corner, r.audit.spacing, unit);
        let [lo, hi] = gradient_interval(b, a, r.audit.max_face_grade)?;
        let entry = intervals.entry(id).or_insert([
            (orig - r.max_cut).max(-f64::from(f32::MAX)),
            (orig + r.max_fill).min(f64::from(f32::MAX)),
        ]);
        entry[0] = entry[0].max(lo);
        entry[1] = entry[1].min(hi);
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(heights.len())
        .map_err(|_| capacity())?;
    output.extend_from_slice(heights);
    let mut changed_samples = Vec::new();
    let (mut max_cut, mut max_fill) = (0.0_f64, 0.0_f64);
    for (id, [lo, hi]) in intervals {
        let value = nearest_interval_f32(heights[id], lo, hi)?;
        let delta = f64::from(value) - f64::from(heights[id]);
        if -delta > r.max_cut || delta > r.max_fill {
            return Err(face_repair_invalid(
                "rounded repair exceeds cut/fill bounds",
            ));
        }
        if value.to_bits() != heights[id].to_bits() {
            output[id] = value;
            changed_samples.push(id);
            max_cut = max_cut.max(-delta);
            max_fill = max_fill.max(delta);
        }
    }
    let after = audit_heightfield_corridor_surface(width, depth, &output, r.audit)?;
    if !after.passed {
        return Err(face_repair_invalid(
            "strict rounded incident re-audit failed",
        ));
    }
    let mut collateral = BTreeSet::new();
    for &id in &changed_samples {
        let (x, z) = (id % w, id / w);
        for z in z.saturating_sub(1)..=z.min(h - 2) {
            for x in x.saturating_sub(1)..=x.min(w - 2) {
                for k in 0..2 {
                    let face = 2 * (z * (w - 1) + x) + k;
                    if !incident.contains(&face) && repair_face_vertices(w, face).contains(&id) {
                        collateral.insert(face);
                        if collateral.len() + incident.len() > r.audit.max_faces {
                            return Err(capacity());
                        }
                    }
                }
            }
        }
    }
    for &id in &collateral {
        let v = repair_face_vertices(w, id);
        let grade = |data: &[f32]| {
            let g = repair_gradient(
                w,
                id,
                r.audit.corner,
                r.audit.spacing,
                v.map(|j| f64::from(data[j])),
            );
            g[0].hypot(g[1])
        };
        let old = grade(heights);
        let new = grade(&output);
        if !old.is_finite() || !new.is_finite() || new > old.max(r.audit.max_face_grade) {
            return Err(face_repair_invalid(format!(
                "collateral face {id} rejected: {old} -> {new}"
            )));
        }
    }
    Ok(CorridorFaceRepair {
        heights: output,
        changed_samples,
        max_cut,
        max_fill,
        before,
        after,
        collateral_faces: collateral.len(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use pp_base::DVec3;
    fn request(ids: &[usize]) -> CorridorSurfaceAuditRequest<'_> {
        CorridorSurfaceAuditRequest {
            corner: [-1_000_000_000., 1_000_000_000.],
            spacing: 0.3,
            sample_ids: ids,
            max_face_grade: 1.,
            max_samples: 9,
            max_segments: 8,
            max_faces: 16,
        }
    }
    #[test]
    fn corridor_surface_all_directed_edges_independent_cross_product() -> EngineResult<()> {
        let heights = [0., 2., 1., 3., -1., 6., 1., 4., 7.];
        let mut total = 0;
        for a in 0_usize..9 {
            for b in 0_usize..9 {
                let ids = [a, b];
                let r = request(&ids);
                // Enumerate all eight canonical triangles independently.
                // Compare only membership in both explicit sample IDs.
                let mut expected = Vec::new();
                let point = |id: usize| {
                    DVec3::new(
                        r.corner[0] + (id % 3) as f64 * r.spacing,
                        f64::from(heights[id]),
                        r.corner[1] + (id / 3) as f64 * r.spacing,
                    )
                };
                for z in 0..2 {
                    for x in 0..2 {
                        let c = z * 3 + x;
                        for (tri, face) in [[c, c + 3, c + 4], [c, c + 4, c + 1]]
                            .into_iter()
                            .enumerate()
                        {
                            if a != b && face.contains(&a) && face.contains(&b) {
                                let n = (point(face[1]) - point(face[0]))
                                    .cross(point(face[2]) - point(face[0]));
                                expected.push((2 * (z * 2 + x) + tri, n.x.hypot(n.z) / n.y.abs()));
                            }
                        }
                    }
                }
                let actual = audit_heightfield_corridor_surface(3, 3, &heights, r);
                if expected.is_empty() {
                    assert!(actual.is_err());
                    continue;
                }
                let actual = actual?;
                total += 1;
                assert_eq!(actual.faces.len(), expected.len());
                assert_eq!(actual.edges.len(), 1);
                assert_eq!(
                    actual.edges[0]
                        .face_ids
                        .iter()
                        .flatten()
                        .copied()
                        .collect::<Vec<_>>(),
                    expected.iter().map(|f| f.0).collect::<Vec<_>>()
                );
                for (actual, (id, ratio)) in actual.faces.iter().zip(&expected) {
                    assert_eq!(actual.face_id, *id);
                    assert!((actual.grade - ratio).abs() < 1e-12);
                    assert_eq!(actual.violates, *ratio > 1.);
                }
                let edge = point(b) - point(a);
                assert!(
                    (actual.max_edge_grade - edge.y.abs() / edge.x.hypot(edge.z)).abs() < 1e-12
                );
                let equality = audit_heightfield_corridor_surface(
                    3,
                    3,
                    &heights,
                    CorridorSurfaceAuditRequest {
                        max_face_grade: actual.max_face_grade,
                        ..r
                    },
                )?;
                assert!(equality.passed && equality.violating_faces == 0);
            }
        }
        assert_eq!(total, 32);
        println!(
            "independent all 32 directed canonical edges, exact incident IDs, actual signed fractional coordinates, cross-product ratios and strict equality accepted"
        );
        Ok(())
    }
    #[test]
    fn corridor_surface_unique_caps_loop_and_rejects_invalid() -> EngineResult<()> {
        let heights = [0., 0., 1., 0., 0., 1., 0., 0., 1.];
        let ids = [0, 4, 1, 0, 4];
        let r = CorridorSurfaceAuditRequest {
            spacing: 1.,
            corner: [0., 0.],
            ..request(&ids)
        };
        let a = audit_heightfield_corridor_surface(3, 3, &heights, r)?;
        assert_eq!(
            a.faces.iter().map(|f| f.face_id).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(a.edges.len(), 4);
        assert_eq!(a.max_edge_grade, 0.);
        assert_eq!(a.max_face_grade, 1.);
        assert!(a.passed);
        assert_eq!(
            a,
            audit_heightfield_corridor_surface(
                3,
                3,
                &heights,
                CorridorSurfaceAuditRequest { max_faces: 3, ..r }
            )?
        );
        assert!(matches!(
            audit_heightfield_corridor_surface(
                3,
                3,
                &heights,
                CorridorSurfaceAuditRequest { max_faces: 2, ..r }
            ),
            Err(EngineError::OutOfCapacity(_))
        ));
        for bad in [
            CorridorSurfaceAuditRequest {
                sample_ids: &[1, 3],
                ..r
            },
            CorridorSurfaceAuditRequest {
                sample_ids: &[0, 0],
                ..r
            },
            CorridorSurfaceAuditRequest {
                sample_ids: &[0, 8],
                ..r
            },
            CorridorSurfaceAuditRequest {
                sample_ids: &[0, 9],
                ..r
            },
            CorridorSurfaceAuditRequest { spacing: 1e-6, ..r },
            CorridorSurfaceAuditRequest {
                spacing: f64::MAX,
                ..r
            },
            CorridorSurfaceAuditRequest {
                corner: [f64::MAX, 0.],
                ..r
            },
            CorridorSurfaceAuditRequest {
                max_face_grade: f64::NAN,
                ..r
            },
            CorridorSurfaceAuditRequest {
                max_face_grade: -1.,
                ..r
            },
        ] {
            assert!(matches!(
                audit_heightfield_corridor_surface(3, 3, &heights, bad),
                Err(EngineError::InvalidArgument(_))
            ));
        }
        for bad in [
            CorridorSurfaceAuditRequest {
                max_samples: 8,
                ..r
            },
            CorridorSurfaceAuditRequest {
                max_segments: 3,
                ..r
            },
            CorridorSurfaceAuditRequest {
                max_faces: MAX_AUDIT_FACES + 1,
                ..r
            },
        ] {
            assert!(matches!(
                audit_heightfield_corridor_surface(3, 3, &heights, bad),
                Err(EngineError::OutOfCapacity(_))
            ));
        }
        assert!(audit_heightfield_corridor_surface(3, 3, &heights[..8], r).is_err());
        let mut corrupt = heights;
        corrupt[8] = f32::NAN;
        assert!(audit_heightfield_corridor_surface(3, 3, &corrupt, r).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod repair_tests {
    use super::*;

    #[test]
    fn corridor_face_repair_interval_and_rounding_oracle() {
        let range = gradient_interval([3., 4.], [2., 0.], 5.).unwrap();
        assert_eq!(range, [-3., 0.]);
        assert_eq!(
            gradient_interval([3., 0.], [2., 0.], 0.).unwrap(),
            [-1.5, -1.5]
        );
        assert!(gradient_interval([0., 2.], [1., 0.], 1.).is_err());
        assert!(gradient_interval([0., 0.], [0., 0.], 1.).is_err());
        let mut checked = 0;
        for b in [[1., 2.], [-3., 4.], [0., 0.], [1.5, -2.25]] {
            for a in [[1., 0.], [0., -2.], [2., 3.], [-1., 1.]] {
                let Ok([lo, hi]) = gradient_interval(b, a, 5.) else {
                    continue;
                };
                let norm = |h: f64| (b[0] + a[0] * h).hypot(b[1] + a[1] * h);
                assert!((norm(lo) - 5.).abs() < 1e-12);
                assert!((norm(hi) - 5.).abs() < 1e-12);
                assert!(norm((lo + hi) * 0.5) <= 5.);
                assert!(norm(lo - 0.01) > 5. && norm(hi + 0.01) > 5.);
                checked += 1;
            }
        }
        assert_eq!(checked, 16);
        let v = nearest_interval_f32(4., -2.0_f64.sqrt(), 2.0_f64.sqrt()).unwrap();
        assert!(f64::from(v) <= 2.0_f64.sqrt() && f64::from(next_up_f32(v)) > 2.0_f64.sqrt());
        assert_eq!(
            nearest_interval_f32(-4., -2.0_f64.sqrt(), 2.0_f64.sqrt()).unwrap(),
            -v
        );
        assert_eq!(
            nearest_interval_f32(-0., 0., 0.).unwrap().to_bits(),
            (-0.0_f32).to_bits()
        );
        assert!(nearest_interval_f32(1., 1. + f64::EPSILON, 1. + 2. * f64::EPSILON).is_err());
        println!(
            "actual independent analytic 16 interval endpoints/midpoints and adjacent f32 bounds"
        );
    }

    #[test]
    fn corridor_face_repair_bounds_and_signed_grid() {
        let h = [0., -0.0, 0., -4., 0., 0., 0., 0., 0.];
        let mut r = CorridorFaceRepairRequest {
            audit: CorridorSurfaceAuditRequest {
                corner: [-1e9, 1e9],
                spacing: 0.3,
                sample_ids: &[0, 4],
                max_face_grade: 1.,
                max_samples: 9,
                max_segments: 2,
                max_faces: 8,
            },
            mutable_sample_ids: &[3, 8],
            max_cut: 0.,
            max_fill: 4.,
            max_work: 128,
        };
        let result = repair_heightfield_corridor_faces(3, 3, &h, r).unwrap();
        assert_eq!(result.changed_samples, [3]);
        assert!(result.after.passed && result.max_fill > 0. && result.max_cut == 0.);
        assert_eq!(result.heights[1].to_bits(), h[1].to_bits());
        assert_eq!(result.heights[8].to_bits(), h[8].to_bits());
        r.audit.max_face_grade = 0.;
        assert_eq!(
            repair_heightfield_corridor_faces(3, 3, &h, r)
                .unwrap()
                .heights[3],
            0.
        );
        r.max_fill = 3.;
        assert!(repair_heightfield_corridor_faces(3, 3, &h, r).is_err());
        r.max_fill = 4.;
        r.mutable_sample_ids = &[3, 3];
        assert!(repair_heightfield_corridor_faces(3, 3, &h, r).is_err());
        r.mutable_sample_ids = &[3];
        r.max_work = 1;
        assert!(repair_heightfield_corridor_faces(3, 3, &h, r).is_err());
        r.max_work = 128;
        r.audit.max_faces = 2;
        assert!(repair_heightfield_corridor_faces(3, 3, &h, r).is_err());
        r.audit.max_faces = 8;
        r.audit.corner = [1e300, 0.];
        assert!(repair_heightfield_corridor_faces(3, 3, &h, r).is_err());
        r.audit.corner = [0., 0.];
        r.max_fill = f64::NAN;
        assert!(repair_heightfield_corridor_faces(3, 3, &h, r).is_err());
        println!(
            "actual signed fractional grid repair, zero ratio/fill/duplicate/work/collateral/precision controls"
        );
    }
}
