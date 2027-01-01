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
