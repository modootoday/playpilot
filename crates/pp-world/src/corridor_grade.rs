//! Offline, game-agnostic grading of one explicit authored heightfield corridor.
//! It does not infer road topology, change the field format or rebuild runtime assets.

use pp_base::{EngineError, EngineResult};

use crate::{PolylineField, terrain_ops::smootherstep_edges};

/// Hard implementation caps for bounded offline work, not world-size contracts.
pub const MAX_GRADE_SAMPLES: usize = 1_048_576;
pub const MAX_GRADE_SEGMENTS: usize = 4096;
pub const MAX_GRADE_WORK: usize = 16_777_216;

/// Caller-owned f64 world grid and authored X/Y/Z longitudinal profile.
#[derive(Debug, Clone, Copy)]
pub struct CorridorGradeRequest<'a> {
    pub corner: [f64; 2],
    pub spacing: f64,
    pub points: &'a [[f64; 3]],
    pub core_half_width: f64,
    pub outer_half_width: f64,
    pub max_samples: usize,
    pub max_segments: usize,
    pub max_work: usize,
}

/// Exact new row-major samples; cut/fill statistics describe only sample values.
#[derive(Debug, Clone, PartialEq)]
pub struct CorridorGradeResult {
    pub heights: Vec<f32>,
    pub changed_samples: usize,
    pub max_cut: f64,
    pub max_fill: f64,
}

/// Grade a bounded raw sample grid using nearest planar segment and clamped
/// profile interpolation. Within core, use profile height; between core and
/// outer, blend via quintic smootherstep; at/outside outer, copy source bits.
/// Endpoint caps are rounded in plan, equal distances select first segment.
/// This is independent per-grid evaluation, not a seam stitcher: equal input
/// border samples at equal representable world coordinates yield equal bits.
/// Consecutive planar segment squared length <= 1e-9 is rejected, as there
/// is no unambiguous longitudinal grade. No per-sample heap allocation.
pub fn grade_heightfield_corridor(
    width: u32,
    depth: u32,
    heights: &[f32],
    request: CorridorGradeRequest<'_>,
) -> EngineResult<CorridorGradeResult> {
    let invalid = || EngineError::InvalidArgument("invalid authored corridor grid/profile".into());
    let capacity = || EngineError::OutOfCapacity("authored corridor grading work limit".into());
    let r = request;
    if width < 2
        || depth < 2
        || !r.spacing.is_finite()
        || r.spacing <= 0.
        || !r.corner.iter().all(|v| v.is_finite())
        || !r.core_half_width.is_finite()
        || !r.outer_half_width.is_finite()
        || r.core_half_width <= 0.
        || r.outer_half_width <= r.core_half_width
        || r.points.len() < 2
    {
        return Err(invalid());
    }
    let count = (width as usize)
        .checked_mul(depth as usize)
        .ok_or_else(capacity)?;
    let segments = r.points.len() - 1;
    if r.max_samples == 0
        || r.max_samples > MAX_GRADE_SAMPLES
        || r.max_segments == 0
        || r.max_segments > MAX_GRADE_SEGMENTS
        || r.max_work == 0
        || r.max_work > MAX_GRADE_WORK
        || count > r.max_samples
        || segments > r.max_segments
        || count.checked_mul(segments).ok_or_else(capacity)? > r.max_work
    {
        return Err(capacity());
    }
    let core_sq = r.core_half_width * r.core_half_width;
    let outer_sq = r.outer_half_width * r.outer_half_width;
    if core_sq <= 0.
        || !outer_sq.is_finite()
        || outer_sq <= core_sq
        || heights.len() != count
        || !heights.iter().all(|h| h.is_finite())
    {
        return Err(invalid());
    }
    // Validate all actual lattice coordinates before evaluating any sample.
    // Reject collapsed adjacent f64 steps, and unrepresentable interactions
    // between corridor and grid envelopes before distance-squared arithmetic.
    let axis = |corner: f64, n: u32| -> EngineResult<f64> {
        let mut last = corner;
        for i in 1..n {
            let next = corner + f64::from(i) * r.spacing;
            if !next.is_finite() || next <= last {
                return Err(invalid());
            }
            last = next;
        }
        Ok(last)
    };
    let max_x = axis(r.corner[0], width)?;
    let max_z = axis(r.corner[1], depth)?;
    let mut planar = Vec::new();
    planar
        .try_reserve_exact(r.points.len())
        .map_err(|_| capacity())?;
    for &[x, y, z] in r.points {
        if !x.is_finite() || !z.is_finite() || !y.is_finite() || !(y as f32).is_finite() {
            return Err(invalid());
        }
        planar.push([x, z]);
    }
    let field = PolylineField::new(&planar).ok_or_else(invalid)?;
    for pair in planar.windows(2) {
        let dx = pair[1][0] - pair[0][0];
        let dz = pair[1][1] - pair[0][1];
        if dx * dx + dz * dz <= 1e-9 {
            return Err(invalid());
        }
    }
    let [lo_x, hi_x, lo_z, hi_z] = field.bounds().extents();
    let dx = hi_x.max(max_x) - lo_x.min(r.corner[0]);
    let dz = hi_z.max(max_z) - lo_z.min(r.corner[1]);
    if !(dx * dx + dz * dz).is_finite() {
        return Err(invalid());
    }
    let mut result = CorridorGradeResult {
        heights: Vec::new(),
        changed_samples: 0,
        max_cut: 0.,
        max_fill: 0.,
    };
    result
        .heights
        .try_reserve_exact(count)
        .map_err(|_| capacity())?;
    for z in 0..depth {
        let pz = r.corner[1] + f64::from(z) * r.spacing;
        for x in 0..width {
            let px = r.corner[0] + f64::from(x) * r.spacing;
            let source = heights[(z as usize) * (width as usize) + x as usize];
            let Some(hit) = field.nearest_capped(px, pz, outer_sq) else {
                result.heights.push(source);
                continue;
            };
            let a = r.points[hit.segment_index][1];
            let b = r.points[hit.segment_index + 1][1];
            let grade = if hit.t == 0. {
                a
            } else if hit.t == 1. {
                b
            } else {
                a + (b - a) * hit.t
            };
            let output = if hit.distance_squared <= core_sq {
                grade
            } else {
                let t = (hit.distance_squared.sqrt() - r.core_half_width)
                    / (r.outer_half_width - r.core_half_width);
                let weight = 1. - smootherstep_edges(0., 1., t);
                f64::from(source) + (grade - f64::from(source)) * weight
            };
            let h = output as f32;
            if !output.is_finite() || !h.is_finite() {
                return Err(invalid());
            }
            if h.to_bits() != source.to_bits() {
                result.changed_samples += 1;
            }
            let delta = f64::from(h) - f64::from(source);
            result.max_cut = result.max_cut.max(-delta);
            result.max_fill = result.max_fill.max(delta);
            result.heights.push(h);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(points: &[[f64; 3]]) -> CorridorGradeRequest<'_> {
        CorridorGradeRequest {
            corner: [-4., -4.],
            spacing: 2.,
            points,
            core_half_width: 1.,
            outer_half_width: 4.,
            max_samples: 25,
            max_segments: 8,
            max_work: 200,
        }
    }

    #[test]
    fn corridor_grade_independent_shoulder_endcaps_and_bits() -> EngineResult<()> {
        let points = [[-2., 4., 0.], [2., 8., 0.]];
        let mut heights = [-2.; 25];
        heights[0] = -0.;
        heights[24] = -0.;
        let result = grade_heightfield_corridor(5, 5, &heights, request(&points))?;
        // Independent straight finite-segment oracle and factored quintic
        // polynomial (not the production corridor or smootherstep functions).
        for z in 0..5 {
            for x in 0..5 {
                let px = -4. + x as f64 * 2.;
                let pz = -4. + z as f64 * 2.;
                let along = px.clamp(-2., 2.);
                let d = (px - along).hypot(pz);
                let grade = 6. + 1.0 * along;
                let source = heights[z * 5 + x];
                let expected = if d >= 4. {
                    source
                } else if d <= 1. {
                    grade as f32
                } else {
                    let u = (d - 1.) / 3.;
                    let smooth = 10. * u.powi(3) - 15. * u.powi(4) + 6. * u.powi(5);
                    (f64::from(source) * smooth + grade * (1. - smooth)) as f32
                };
                let actual = result.heights[z * 5 + x];
                if d >= 4. {
                    assert_eq!(actual.to_bits(), source.to_bits());
                }
                assert!((actual - expected).abs() < 1e-6);
            }
        }
        assert_eq!(result.heights[12], 6.);
        assert!(result.heights[10] > 0. && result.heights[10] < 4.);
        assert!(result.changed_samples > 0 && result.max_fill > 0. && result.max_cut == 0.);
        let repeat = grade_heightfield_corridor(5, 5, &heights, request(&points))?;
        assert_eq!(
            repeat
                .heights
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            result
                .heights
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn corridor_grade_first_tie_large_signed_seam_and_rejects_invalid() -> EngineResult<()> {
        let points = [[-2., 1., 0.], [2., 3., 0.], [2., 5., 2.], [-2., 7., 2.]];
        let r = CorridorGradeRequest {
            corner: [0., 1.],
            spacing: 1.,
            ..request(&points)
        };
        let hit = grade_heightfield_corridor(2, 2, &[10.; 4], r)?;
        assert_eq!(hit.heights[0], 2.); // equal first/third distance, first profile wins
        let origin = [-1_000_000_000., 1_000_000_000.];
        let profile = [
            [origin[0], 8., origin[1] + 2.],
            [origin[0] + 8., 0., origin[1] + 2.],
        ];
        let a = CorridorGradeRequest {
            corner: origin,
            spacing: 2.,
            ..request(&profile)
        };
        let b = CorridorGradeRequest {
            corner: [origin[0] + 4., origin[1]],
            ..a
        };
        let left = grade_heightfield_corridor(3, 3, &[1., 2., 3., 4., 5., 6., 7., 8., 9.], a)?;
        let right = grade_heightfield_corridor(3, 3, &[3., 2., 1., 6., 5., 4., 9., 8., 7.], b)?;
        for z in 0..3 {
            assert_eq!(
                left.heights[z * 3 + 2].to_bits(),
                right.heights[z * 3].to_bits()
            );
        }
        let invalid_points = [[0., 0., 0.], [0., 5., 0.]];
        let tiny = [[0., 0., 0.], [1e-6, 5., 0.]];
        let nonfinite = [[0., 0., 0.], [1., f64::NAN, 0.]];
        let overflow = [[0., 0., 0.], [1e200, 0., 0.]];
        for bad in [&invalid_points[..], &tiny, &nonfinite, &overflow] {
            assert!(grade_heightfield_corridor(2, 2, &[0.; 4], request(bad)).is_err());
        }
        for bad in [
            CorridorGradeRequest { spacing: 0., ..r },
            CorridorGradeRequest {
                corner: [f64::MAX, 0.],
                ..r
            },
            CorridorGradeRequest {
                outer_half_width: 1.,
                ..r
            },
            CorridorGradeRequest {
                outer_half_width: f64::MAX,
                ..r
            },
            CorridorGradeRequest {
                max_samples: 3,
                ..r
            },
            CorridorGradeRequest {
                max_segments: 2,
                ..r
            },
            CorridorGradeRequest { max_work: 11, ..r },
            CorridorGradeRequest {
                max_work: MAX_GRADE_WORK + 1,
                ..r
            },
        ] {
            assert!(grade_heightfield_corridor(2, 2, &[0.; 4], bad).is_err());
        }
        assert!(grade_heightfield_corridor(1, 2, &[0.; 2], r).is_err());
        assert!(grade_heightfield_corridor(2, 2, &[0.; 3], r).is_err());
        assert!(grade_heightfield_corridor(2, 2, &[0., 0., 0., f32::NAN], r).is_err());
        println!(
            "independent corridor shoulder/endcap/first-tie signed seam and invalid grid/work controls passed"
        );
        Ok(())
    }
}
