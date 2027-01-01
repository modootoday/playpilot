//! Bounded deterministic offline centerline search on authored heightfield edges.
//! This is a discrete profile authoring query, not continuous road design,
//! clearance checking, runtime navigation or a road network.

use crate::corridor_grade::{MAX_GRADE_SAMPLES, MAX_GRADE_SEGMENTS, MAX_GRADE_WORK};
use pp_base::{EngineError, EngineResult};
use std::{cmp::Ordering, collections::BinaryHeap};

#[derive(Debug, Clone, Copy)]
pub struct CorridorPlanRequest<'a> {
    pub corner: [f64; 2],
    pub spacing: f64,
    pub start_grid: [u32; 2],
    pub goal_grid: [u32; 2],
    pub max_grade: f64,
    pub grade_weight: f64,
    /// Explicit row-major sample IDs only; no whole-cell/clearance semantics.
    pub blocked_samples: &'a [usize],
    pub max_samples: usize,
    /// Bound on examined candidate offsets, including out-of-grid/blocked.
    pub max_work: usize,
    pub max_points: usize,
}
#[derive(Debug, Clone, PartialEq)]
pub struct CorridorPlanResult {
    pub sample_ids: Vec<usize>,
    /// Original height samples at actual absolute f64 X/Z coordinates.
    pub points: Vec<[f64; 3]>,
    pub cost: f64,
    pub horizontal_length: f64,
    pub max_edge_grade: f64,
    pub examined_edges: usize,
    pub heap_pops: usize,
}

#[derive(Clone, Copy)]
struct QueueEntry {
    cost: f64,
    id: usize,
}
impl PartialEq for QueueEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits() && self.id == other.id
    }
}
impl Eq for QueueEntry {}
impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.id.cmp(&self.id))
    }
}
impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Dijkstra on four axis and two matching (00↔11) triangle diagonal edges.
/// The cost is horizontal length * (1 + grade_weight * absolute_grade^2).
/// Finite positive costs, strict improving relaxation and row-major heap
/// tie-breaks yield a deterministic minimum of the admitted discrete graph,
/// subject to representable arithmetic. No continuous optimum or width model.
/// A blocked endpoint or unreachable graph is rejected. If the shortest path
/// exceeds the output or existing grading work bound, return capacity error
/// rather than claiming no path or silently truncating/simplifying.
pub fn plan_heightfield_corridor(
    width: u32,
    depth: u32,
    heights: &[f32],
    request: CorridorPlanRequest<'_>,
) -> EngineResult<CorridorPlanResult> {
    let invalid = || {
        EngineError::InvalidArgument("invalid authored corridor planner input/arithmetic".into())
    };
    let capacity = || EngineError::OutOfCapacity("authored corridor planner capacity".into());
    let r = request;
    if width < 2
        || depth < 2
        || !r.corner.iter().all(|v| v.is_finite())
        || !r.spacing.is_finite()
        || r.spacing <= 0.
        || !r.max_grade.is_finite()
        || r.max_grade < 0.
        || !r.grade_weight.is_finite()
        || r.grade_weight < 0.
        || r.start_grid == r.goal_grid
        || r.start_grid[0] >= width
        || r.start_grid[1] >= depth
        || r.goal_grid[0] >= width
        || r.goal_grid[1] >= depth
    {
        return Err(invalid());
    }
    let count = (width as usize)
        .checked_mul(depth as usize)
        .ok_or_else(capacity)?;
    if r.max_samples == 0
        || r.max_samples > MAX_GRADE_SAMPLES
        || r.max_work == 0
        || r.max_work > MAX_GRADE_WORK
        || r.max_points < 2
        || r.max_points > MAX_GRADE_SEGMENTS + 1
        || count > r.max_samples
        || r.blocked_samples.len() > count
    {
        return Err(capacity());
    }
    if heights.len() != count || !heights.iter().all(|v| v.is_finite()) {
        return Err(invalid());
    }
    // Same actual lattice expression as grading. Each edge must also exceed
    // its strict minimum squared planar segment length.
    let axis = |corner: f64, n: u32| -> EngineResult<f64> {
        let mut last = corner;
        for i in 1..n {
            let next = corner + f64::from(i) * r.spacing;
            let delta = next - last;
            if !next.is_finite()
                || next <= last
                || !((delta * delta).is_finite())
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
    let mut blocked = Vec::new();
    blocked.try_reserve_exact(count).map_err(|_| capacity())?;
    blocked.resize(count, false);
    for &id in r.blocked_samples {
        if id >= count || blocked[id] {
            return Err(invalid());
        }
        blocked[id] = true;
    }
    let w = width as usize;
    let start = r.start_grid[1] as usize * w + r.start_grid[0] as usize;
    let goal = r.goal_grid[1] as usize * w + r.goal_grid[0] as usize;
    if blocked[start] || blocked[goal] {
        return Err(invalid());
    }
    let point = |id: usize| -> [f64; 3] {
        [
            r.corner[0] + (id % w) as f64 * r.spacing,
            f64::from(heights[id]),
            r.corner[1] + (id / w) as f64 * r.spacing,
        ]
    };
    let edge = |a: usize, b: usize| -> EngineResult<Option<(f64, f64, f64)>> {
        let a = point(a);
        let b = point(b);
        let length = (b[0] - a[0]).hypot(b[2] - a[2]);
        let grade = (b[1] - a[1]).abs() / length;
        if !length.is_finite() || length <= 0. || !grade.is_finite() {
            return Err(invalid());
        }
        if grade > r.max_grade {
            return Ok(None);
        }
        let cost = length * (1. + r.grade_weight * (grade * grade));
        if !cost.is_finite() || cost <= 0. {
            return Err(invalid());
        }
        Ok(Some((length, grade, cost)))
    };
    let mut dist = Vec::new();
    dist.try_reserve_exact(count).map_err(|_| capacity())?;
    dist.resize(count, f64::INFINITY);
    let mut prev = Vec::new();
    prev.try_reserve_exact(count).map_err(|_| capacity())?;
    prev.resize(count, usize::MAX);
    let mut queue = BinaryHeap::new();
    queue.try_reserve(1).map_err(|_| capacity())?;
    dist[start] = 0.;
    queue.push(QueueEntry {
        cost: 0.,
        id: start,
    });
    let mut examined = 0;
    let mut pops = 0;
    // Fixed order; only same-sign diagonal directions match the actual
    // heightfield triangulation. No hidden diagonal or snapping.
    const OFFSETS: [(i64, i64); 6] = [(-1, -1), (0, -1), (-1, 0), (1, 0), (0, 1), (1, 1)];
    while let Some(QueueEntry { cost, id }) = queue.pop() {
        pops += 1; // Each pop corresponds to the initial push or a charged relaxation.
        if cost != dist[id] {
            continue;
        }
        if id == goal {
            break;
        }
        let x = (id % w) as i64;
        let z = (id / w) as i64;
        for (dx, dz) in OFFSETS {
            if examined == r.max_work {
                return Err(capacity());
            }
            examined += 1;
            let nx = x + dx;
            let nz = z + dz;
            if nx < 0 || nz < 0 || nx >= i64::from(width) || nz >= i64::from(depth) {
                continue;
            }
            let next = nz as usize * w + nx as usize;
            if blocked[next] {
                continue;
            }
            let Some((_, _, step_cost)) = edge(id, next)? else {
                continue;
            };
            let candidate = cost + step_cost;
            if !candidate.is_finite() || candidate <= cost {
                return Err(invalid());
            }
            if candidate < dist[next] {
                queue.try_reserve(1).map_err(|_| capacity())?;
                dist[next] = candidate;
                prev[next] = id;
                queue.push(QueueEntry {
                    cost: candidate,
                    id: next,
                });
            }
        }
    }
    if !dist[goal].is_finite() {
        return Err(EngineError::NotFound(
            "no eligible authored centerline".into(),
        ));
    }
    let allowed = r.max_points.min(MAX_GRADE_WORK / count + 1);
    let mut ids = Vec::new();
    ids.try_reserve_exact(allowed).map_err(|_| capacity())?;
    let mut node = goal;
    loop {
        if ids.len() == allowed {
            return Err(capacity());
        }
        ids.push(node);
        if node == start {
            break;
        }
        let p = prev[node];
        if p >= count || dist[p] >= dist[node] {
            return Err(invalid());
        }
        node = p;
    }
    ids.reverse();
    let mut points = Vec::new();
    points
        .try_reserve_exact(ids.len())
        .map_err(|_| capacity())?;
    points.extend(ids.iter().map(|&id| point(id)));
    let mut horizontal = 0.0;
    let mut max_grade = 0.0_f64;
    for pair in ids.windows(2) {
        let (length, grade, _) = edge(pair[0], pair[1])?.ok_or_else(invalid)?;
        horizontal += length;
        max_grade = max_grade.max(grade);
    }
    if !horizontal.is_finite() {
        return Err(invalid());
    }
    Ok(CorridorPlanResult {
        sample_ids: ids,
        points,
        cost: dist[goal],
        horizontal_length: horizontal,
        max_edge_grade: max_grade,
        examined_edges: examined,
        heap_pops: pops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(blocked_samples: &[usize]) -> CorridorPlanRequest<'_> {
        CorridorPlanRequest {
            corner: [0., 0.],
            spacing: 1.,
            start_grid: [0, 1],
            goal_grid: [2, 1],
            max_grade: 1.,
            grade_weight: 0.,
            blocked_samples,
            max_samples: 9,
            max_work: 54,
            max_points: 9,
        }
    }
    // Independent all-pairs shortest paths on a tiny explicit grid. No heap,
    // no production edge helper or neighbor list; enumerate every ordered pair.
    fn oracle(heights: &[f32; 9], r: CorridorPlanRequest<'_>) -> f64 {
        let mut d = [[f64::INFINITY; 9]; 9];
        for i in 0..9 {
            if r.blocked_samples.contains(&i) {
                continue;
            }
            d[i][i] = 0.;
            for j in 0..9 {
                if i == j || r.blocked_samples.contains(&j) {
                    continue;
                }
                let dx = (j % 3) as i32 - (i % 3) as i32;
                let dz = (j / 3) as i32 - (i / 3) as i32;
                if !((dx.abs() + dz.abs() == 1) || (dx == dz && dx.abs() == 1)) {
                    continue;
                }
                let length = (f64::from(dx * dx + dz * dz)).sqrt() * r.spacing;
                let grade = f64::from((heights[j] - heights[i]).abs()) / length;
                if grade <= r.max_grade {
                    d[i][j] = length + r.grade_weight * grade * grade * length;
                }
            }
        }
        for k in 0..9 {
            for i in 0..9 {
                for j in 0..9 {
                    d[i][j] = d[i][j].min(d[i][k] + d[k][j]);
                }
            }
        }
        d[(r.start_grid[1] * 3 + r.start_grid[0]) as usize]
            [(r.goal_grid[1] * 3 + r.goal_grid[0]) as usize]
    }
    #[test]
    fn corridor_plan_discrete_oracle_weighted_and_tie() -> EngineResult<()> {
        let h = [0., 0., 0., 0., 1., 0., 0., 0., 0.];
        let base = request(&[]);
        let a = plan_heightfield_corridor(3, 3, &h, base)?;
        let b = plan_heightfield_corridor(
            3,
            3,
            &h,
            CorridorPlanRequest {
                grade_weight: 8.,
                ..base
            },
        )?;
        assert_eq!(a.sample_ids, [3, 4, 5]);
        assert!(!b.sample_ids.contains(&4));
        assert!(b.horizontal_length > a.horizontal_length);
        for weight in [0., 0.5, 2., 8.] {
            for slope in [0., 0.5, 1., 10.] {
                for blocked in [&[][..], &[1][..], &[4][..], &[6, 7][..]] {
                    let r = CorridorPlanRequest {
                        grade_weight: weight,
                        max_grade: slope,
                        blocked_samples: blocked,
                        ..base
                    };
                    let expected = oracle(&h, r);
                    let actual = plan_heightfield_corridor(3, 3, &h, r);
                    if expected.is_finite() {
                        let actual = actual?;
                        assert!((actual.cost - expected).abs() < 1e-10);
                        assert_eq!(actual, plan_heightfield_corridor(3, 3, &h, r)?);
                        assert!(actual.max_edge_grade <= slope);
                        assert!(
                            actual.examined_edges <= r.max_work
                                && actual.heap_pops <= actual.examined_edges + 1
                        );
                    } else {
                        assert!(matches!(actual, Err(EngineError::NotFound(_))));
                    }
                }
            }
        }
        // Flat 3x3, direct forbidden diagonal from (0,1) to (1,0)
        // takes two axis edges, including when adjacent sample is blocked.
        let r = CorridorPlanRequest {
            goal_grid: [1, 0],
            ..base
        };
        let tie = plan_heightfield_corridor(3, 3, &[0.; 9], r)?;
        assert_eq!(tie.cost, 2.);
        assert_eq!(tie.sample_ids, [3, 0, 1]);
        println!(
            "independent 64-case Floyd-Warshall oracle, weighted path {:?} -> {:?}, tied forbidden diagonal {:?}",
            a.sample_ids, b.sample_ids, tie.sample_ids
        );
        Ok(())
    }
    #[test]
    fn corridor_plan_capacity_no_path_and_actual_signed_lattice() -> EngineResult<()> {
        let h = [0.; 9];
        let r = request(&[]);
        for bad in [
            CorridorPlanRequest { spacing: 1e-6, ..r },
            CorridorPlanRequest {
                corner: [f64::MAX, 0.],
                ..r
            },
            CorridorPlanRequest {
                max_grade: f64::NAN,
                ..r
            },
            CorridorPlanRequest {
                grade_weight: -1.,
                ..r
            },
            CorridorPlanRequest {
                start_grid: [3, 0],
                ..r
            },
            CorridorPlanRequest {
                goal_grid: r.start_grid,
                ..r
            },
            CorridorPlanRequest {
                blocked_samples: &[3],
                ..r
            },
            CorridorPlanRequest {
                blocked_samples: &[9],
                ..r
            },
            CorridorPlanRequest {
                blocked_samples: &[0, 0],
                ..r
            },
        ] {
            assert!(matches!(
                plan_heightfield_corridor(3, 3, &h, bad),
                Err(EngineError::InvalidArgument(_))
            ));
        }
        for bad in [
            CorridorPlanRequest { max_work: 1, ..r },
            CorridorPlanRequest {
                max_samples: 8,
                ..r
            },
            CorridorPlanRequest { max_points: 2, ..r },
            CorridorPlanRequest {
                max_points: MAX_GRADE_SEGMENTS + 2,
                ..r
            },
        ] {
            assert!(matches!(
                plan_heightfield_corridor(3, 3, &h, bad),
                Err(EngineError::OutOfCapacity(_))
            ));
        }
        assert!(matches!(
            plan_heightfield_corridor(
                3,
                3,
                &h,
                CorridorPlanRequest {
                    blocked_samples: &[1, 4, 7],
                    ..r
                }
            ),
            Err(EngineError::NotFound(_))
        ));
        let signed = CorridorPlanRequest {
            corner: [-1_000_000_000., 1_000_000_000.],
            spacing: 0.25,
            ..r
        };
        let path = plan_heightfield_corridor(3, 3, &h, signed)?;
        assert_eq!(
            path.points,
            vec![
                [-1_000_000_000., 0., 1_000_000_000.25],
                [-999_999_999.75, 0., 1_000_000_000.25],
                [-999_999_999.5, 0., 1_000_000_000.25]
            ]
        );
        assert!(plan_heightfield_corridor(3, 3, &h[..8], r).is_err());
        let mut corrupt = h;
        corrupt[0] = f32::NAN;
        assert!(plan_heightfield_corridor(3, 3, &corrupt, r).is_err());
        assert!(
            plan_heightfield_corridor(
                3,
                3,
                &[0., 1., 0., 0., 1., 0., 0., 1., 0.],
                CorridorPlanRequest {
                    grade_weight: f64::MAX,
                    max_grade: 10.,
                    ..r
                }
            )
            .is_err()
        );
        Ok(())
    }
}
