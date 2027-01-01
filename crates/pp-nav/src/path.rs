//! Swappable navigation backend trait, 3D polygon A*, and Simple Stupid Funnel
//! Algorithm (SSFA) path smoothing with multi-layer elevation preservation.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use pp_base::{EngineError, EngineResult, Vec3};

use crate::mesh::{NavMesh3D, NavPortal, tri_area_2d};

/// Maximum vertical deviation from a straight segment before inserting an
/// intermediate elevation waypoint along a crossed ramp or stair portal.
const ELEVATION_BEND_TOLERANCE: f32 = 0.05;

/// Common trait implemented by built-in and external (e.g., Recast) navigation
/// backends so pathfinding and crowd steering remain completely decoupled.
pub trait NavBackend: Send + Sync {
    /// Returns the number of walkable polygons in this navigation backend.
    fn poly_count(&self) -> usize;

    /// Finds the nearest walkable polygon within `max_distance` in 3D space,
    /// returning `(poly_index, closest_point)`.
    fn find_nearest_poly(&self, point: Vec3, max_distance: f32) -> Option<(u32, Vec3)>;

    /// Samples the surface elevation (`y`) on `poly_index` at the XZ coordinates
    /// of `pos`.
    fn sample_height(&self, poly_index: u32, pos: Vec3) -> Option<f32>;

    /// Computes a smooth 3D waypoint path from `start` to `goal`.
    fn find_path(&self, start: Vec3, goal: Vec3) -> EngineResult<Vec<Vec3>>;
}

impl NavBackend for NavMesh3D {
    fn poly_count(&self) -> usize {
        NavMesh3D::poly_count(self)
    }

    fn find_nearest_poly(&self, point: Vec3, max_distance: f32) -> Option<(u32, Vec3)> {
        if !point.is_finite() || max_distance.is_nan() || max_distance < 0.0 {
            return None;
        }
        let max_dist_sq = if max_distance.is_infinite() {
            f32::INFINITY
        } else {
            max_distance * max_distance
        };

        let mut best: Option<(u32, Vec3, f32)> = None;
        for poly in self.polys() {
            if !self.is_walkable(poly.index) {
                continue;
            }
            let Some(closest) = self.closest_point_on_poly(poly.index, point) else {
                continue;
            };
            let dist_sq = closest.distance_squared(point);
            if dist_sq.is_finite() && dist_sq <= max_dist_sq {
                let replace = match best {
                    None => true,
                    Some((best_idx, _, best_dist)) => {
                        dist_sq < best_dist || (dist_sq == best_dist && poly.index < best_idx)
                    }
                };
                if replace {
                    best = Some((poly.index, closest, dist_sq));
                }
            }
        }
        best.map(|(idx, closest, _)| (idx, closest))
    }

    fn sample_height(&self, poly_index: u32, pos: Vec3) -> Option<f32> {
        if !self.is_walkable(poly_index) {
            return None;
        }
        self.sample_poly_height(poly_index, pos.x, pos.z)
    }

    fn find_path(&self, start: Vec3, goal: Vec3) -> EngineResult<Vec<Vec3>> {
        if !start.is_finite() || !goal.is_finite() {
            return Err(EngineError::InvalidArgument(
                "start and goal positions must be finite".to_owned(),
            ));
        }
        if self.is_empty() {
            return Err(EngineError::NotFound("navmesh is empty".to_owned()));
        }

        let (start_poly, start_pos) = self
            .find_nearest_poly(start, f32::INFINITY)
            .ok_or_else(|| EngineError::NotFound("no walkable polygon near start".to_owned()))?;
        let (goal_poly, goal_pos) = self
            .find_nearest_poly(goal, f32::INFINITY)
            .ok_or_else(|| EngineError::NotFound("no walkable polygon near goal".to_owned()))?;

        if start_poly == goal_poly {
            if start_pos.distance_squared(goal_pos) <= 1e-8 {
                return Ok(vec![goal_pos]);
            }
            return Ok(vec![start_pos, goal_pos]);
        }

        let portals =
            find_polygon_corridor_astar(self, start_poly, goal_poly)?.ok_or_else(|| {
                EngineError::NotFound("no navigable path between start and goal".to_owned())
            })?;

        smooth_corridor_ssfa(start_pos, goal_pos, &portals)
    }
}

impl NavMesh3D {
    /// Bounded endpoint projection and unsmoothed surface route through the
    /// existing A* polygon corridor. Each crossed shared edge contributes its
    /// midpoint; successive segments lie in a corridor triangle, subject to
    /// the mesh's welding and f32 accuracy. Not a globally shortest route or
    /// a clearance/locomotion guarantee. Existing trait/funnel is unchanged.
    pub fn find_surface_path_bounded(
        &self,
        start: Vec3,
        goal: Vec3,
        max_snap: f32,
        max_waypoints: usize,
    ) -> EngineResult<Vec<Vec3>> {
        if !start.is_finite()
            || !goal.is_finite()
            || !max_snap.is_finite()
            || max_snap < 0.0
            || !(max_snap * max_snap).is_finite()
            || max_waypoints == 0
        {
            return Err(EngineError::InvalidArgument(
                "finite bounded surface path arguments required".into(),
            ));
        }
        let (start_poly, start_pos) = self.find_nearest_poly(start, max_snap).ok_or_else(|| {
            EngineError::NotFound("no walkable polygon within start snap limit".into())
        })?;
        let (goal_poly, goal_pos) = self.find_nearest_poly(goal, max_snap).ok_or_else(|| {
            EngineError::NotFound("no walkable polygon within goal snap limit".into())
        })?;
        // The existing f32 nearest comparison can round squared distance
        // down (including underflow for a zero snap). Check the selected
        // endpoints again in f64 without changing the old trait behavior.
        if start.as_dvec3().distance(start_pos.as_dvec3()) > f64::from(max_snap)
            || goal.as_dvec3().distance(goal_pos.as_dvec3()) > f64::from(max_snap)
        {
            return Err(EngineError::NotFound(
                "projected surface endpoints exceed snap limit".into(),
            ));
        }
        if start_poly == goal_poly && start_pos == goal_pos {
            return Ok(vec![goal_pos]);
        }
        let corridor = if start_poly == goal_poly {
            Vec::new()
        } else {
            find_polygon_corridor_astar(self, start_poly, goal_poly)?.ok_or_else(|| {
                EngineError::NotFound("no navigable path between start and goal".into())
            })?
        };
        let count = corridor.len().checked_add(2).ok_or_else(|| {
            EngineError::OutOfCapacity("surface path waypoint count overflow".into())
        })?;
        if count > max_waypoints {
            return Err(EngineError::OutOfCapacity(
                "surface path exceeds waypoint limit".into(),
            ));
        }
        let mut path = scratch(count)?;
        path.push(start_pos);
        for portal in corridor {
            let point = portal.left * 0.5 + portal.right * 0.5;
            if !point.is_finite() {
                return Err(EngineError::InvalidArgument(
                    "surface portal midpoint is not finite".into(),
                ));
            }
            path.push(point);
        }
        path.push(goal_pos);
        Ok(path)
    }
}
#[derive(Debug, Clone, Copy)]
struct OpenEntry {
    f_score: f32,
    poly_index: u32,
}

impl PartialEq for OpenEntry {
    fn eq(&self, other: &Self) -> bool {
        self.f_score.total_cmp(&other.f_score) == Ordering::Equal
            && self.poly_index == other.poly_index
    }
}

impl Eq for OpenEntry {}

impl PartialOrd for OpenEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OpenEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed ordering so BinaryHeap behaves as a deterministic min-heap.
        other
            .f_score
            .total_cmp(&self.f_score)
            .then_with(|| other.poly_index.cmp(&self.poly_index))
    }
}

fn capacity_error(_: std::collections::TryReserveError) -> EngineError {
    EngineError::OutOfCapacity("navigation query allocation failed".into())
}

fn scratch<T>(count: usize) -> EngineResult<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(count).map_err(capacity_error)?;
    Ok(buffer)
}

fn find_polygon_corridor_astar(
    mesh: &NavMesh3D,
    start_poly: u32,
    goal_poly: u32,
) -> EngineResult<Option<Vec<NavPortal>>> {
    let invalid = || EngineError::CorruptData("invalid polygon in navigation graph".into());
    // Match the center-to-center edge metric, including a zero heuristic at the goal.
    let goal_pos = mesh.poly(goal_poly).ok_or_else(invalid)?.center;
    let count = mesh.poly_count();
    let mut g_score = scratch(count)?;
    g_score.resize(count, f32::INFINITY);
    let mut closed = scratch(count)?;
    closed.resize(count, false);
    let mut came_from: Vec<Option<(u32, NavPortal)>> = scratch(count)?;
    came_from.resize(count, None);
    let mut open = BinaryHeap::new();
    open.try_reserve(count).map_err(capacity_error)?;

    let start_center = mesh.poly(start_poly).ok_or_else(invalid)?.center;
    g_score[start_poly as usize] = 0.0;
    open.push(OpenEntry {
        f_score: start_center.distance(goal_pos),
        poly_index: start_poly,
    });

    while let Some(current) = open.pop() {
        let cur_idx = current.poly_index as usize;
        if closed[cur_idx] {
            continue;
        }
        closed[cur_idx] = true;

        if current.poly_index == goal_poly {
            let mut corridor = Vec::new();
            let mut trace = goal_poly;
            while let Some((prev, portal)) = came_from[trace as usize] {
                corridor.try_reserve(1).map_err(capacity_error)?;
                corridor.push(portal);
                trace = prev;
            }
            corridor.reverse();
            return Ok(Some(corridor));
        }

        let cur_poly = mesh.poly(current.poly_index).ok_or_else(invalid)?;
        let cur_g = g_score[cur_idx];

        for &portal in &cur_poly.portals {
            let next_idx = portal.neighbor as usize;
            if closed[next_idx] || !mesh.is_walkable(portal.neighbor) {
                continue;
            }
            let Some(next_poly) = mesh.poly(portal.neighbor) else {
                continue;
            };
            let tentative_g = cur_g + cur_poly.center.distance(next_poly.center);
            if tentative_g < g_score[next_idx] {
                g_score[next_idx] = tentative_g;
                came_from[next_idx] = Some((current.poly_index, portal));
                let h = next_poly.center.distance(goal_pos);
                open.try_reserve(1).map_err(capacity_error)?;
                open.push(OpenEntry {
                    f_score: tentative_g + h,
                    poly_index: portal.neighbor,
                });
            }
        }
    }

    Ok(None)
}

/// Smooths a sequence of corridor portals using the Simple Stupid Funnel
/// Algorithm (SSFA), preserving exact 3D surface elevation across slope changes
/// and multi-layer ramps or bridges.
fn smooth_corridor_ssfa(
    start: Vec3,
    goal: Vec3,
    corridor: &[NavPortal],
) -> EngineResult<Vec<Vec3>> {
    // Skip any leading portal whose edge already contains `start` (for example,
    // when `start` sits directly on a shared triangle diagonal).
    let mut first_portal = 0usize;
    while first_portal < corridor.len() {
        let p = corridor[first_portal];
        if point_on_segment_xz(start, p.left, p.right, 1e-4) {
            first_portal += 1;
        } else {
            break;
        }
    }
    let corridor = &corridor[first_portal..];

    let mut portals: Vec<(Vec3, Vec3)> = scratch(corridor.len() + 1)?;
    for p in corridor {
        portals.push((p.left, p.right));
    }
    portals.push((goal, goal));

    let mut tagged = scratch(portals.len() + 1)?;
    tagged.push((start, 0));
    let mut portal_apex = start;
    let mut portal_left = start;
    let mut portal_right = start;
    let mut left_index = 0usize;
    let mut right_index = 0usize;

    let mut i = 0usize;
    let max_iters = portals.len().saturating_mul(8).saturating_add(16);
    let mut iters = 0usize;

    while i < portals.len() && iters < max_iters {
        iters += 1;
        let (left, right) = portals[i];

        // Update right boundary of the funnel.
        if tri_area_2d(portal_apex, portal_right, right) >= 0.0 {
            if points_close_xz(portal_apex, portal_right)
                || tri_area_2d(portal_apex, portal_left, right) < 0.0
            {
                portal_right = right;
                right_index = i;
            } else {
                // Right crossed over left: emit left corner as new apex.
                push_unique_tagged(&mut tagged, portal_left, left_index);
                portal_apex = portal_left;
                let apex_index = left_index;
                portal_left = portal_apex;
                portal_right = portal_apex;
                left_index = apex_index;
                right_index = apex_index;
                i = if apex_index < i {
                    apex_index + 1
                } else {
                    i + 1
                };
                continue;
            }
        }

        // Update left boundary of the funnel.
        if tri_area_2d(portal_apex, portal_left, left) <= 0.0 {
            if points_close_xz(portal_apex, portal_left)
                || tri_area_2d(portal_apex, portal_right, left) > 0.0
            {
                portal_left = left;
                left_index = i;
            } else {
                // Left crossed over right: emit right corner as new apex.
                push_unique_tagged(&mut tagged, portal_right, right_index);
                portal_apex = portal_right;
                let apex_index = right_index;
                portal_left = portal_apex;
                portal_right = portal_apex;
                left_index = apex_index;
                right_index = apex_index;
                i = if apex_index < i {
                    apex_index + 1
                } else {
                    i + 1
                };
                continue;
            }
        }

        i += 1;
    }

    if i < portals.len() {
        return Err(EngineError::OutOfCapacity(
            "funnel iteration budget exhausted".into(),
        ));
    }
    push_unique_tagged(&mut tagged, goal, portals.len());
    let with_elevation = insert_elevation_points(&tagged, corridor);
    Ok(remove_colinear_3d(with_elevation))
}

/// Removes interior waypoints that lie strictly on the 3D line segment between
/// their immediate neighbors, preserving all horizontal turns and vertical
/// ramp/bridge slope hinges.
fn remove_colinear_3d(points: Vec<Vec3>) -> Vec<Vec3> {
    if points.len() <= 2 {
        return points;
    }
    let mut out = Vec::with_capacity(points.len());
    out.push(points[0]);
    for idx in 1..(points.len() - 1) {
        let Some(&prev) = out.last() else {
            break;
        };
        let curr = points[idx];
        let next = points[idx + 1];
        let seg = next - prev;
        let seg_len_sq = seg.length_squared();
        if seg_len_sq <= 1e-8 {
            continue;
        }
        let to_curr = curr - prev;
        let cross_len_sq = to_curr.cross(seg).length_squared();
        let proj = to_curr.dot(seg);
        let is_colinear = cross_len_sq <= 1e-8 * seg_len_sq && proj >= 0.0 && proj <= seg_len_sq;
        if !is_colinear {
            out.push(curr);
        }
    }
    if let Some(&last) = points.last() {
        out.push(last);
    }
    out
}

#[inline]
fn points_close_xz(a: Vec3, b: Vec3) -> bool {
    let dx = a.x - b.x;
    let dz = a.z - b.z;
    dx * dx + dz * dz <= 1e-8
}

/// Returns `true` if `p` lies on the 2D XZ segment `[a, b]` within `epsilon`.
fn point_on_segment_xz(p: Vec3, a: Vec3, b: Vec3, epsilon: f32) -> bool {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let len_sq = abx * abx + abz * abz;
    if len_sq <= 1e-8 {
        return points_close_xz(p, a);
    }
    let t = (((p.x - a.x) * abx + (p.z - a.z) * abz) / len_sq).clamp(0.0, 1.0);
    let cx = a.x + abx * t;
    let cz = a.z + abz * t;
    let dx = p.x - cx;
    let dz = p.z - cz;
    dx * dx + dz * dz <= epsilon * epsilon
}

#[inline]
fn push_unique_tagged(out: &mut Vec<(Vec3, usize)>, point: Vec3, portal_idx: usize) {
    if let Some((last, _)) = out.last()
        && last.distance_squared(point) <= 1e-8
    {
        return;
    }
    out.push((point, portal_idx));
}

/// Inserts intermediate 3D waypoints wherever a straight funnel segment crosses
/// a ramp or bridge portal whose height deviates beyond [`ELEVATION_BEND_TOLERANCE`].
fn insert_elevation_points(tagged: &[(Vec3, usize)], corridor: &[NavPortal]) -> Vec<Vec3> {
    let Some(&(first, _)) = tagged.first() else {
        return Vec::new();
    };
    let mut result = Vec::with_capacity(tagged.len());
    result.push(first);

    for window in tagged.windows(2) {
        let (a, idx_a) = window[0];
        let (b, idx_b) = window[1];
        let start_p = idx_a.min(corridor.len());
        let end_p = idx_b.min(corridor.len());

        let mut bends: Vec<(f32, Vec3)> = Vec::new();
        for portal in &corridor[start_p..end_p] {
            if let Some((t_ab, t_lr)) = intersect_segments_xz(a, b, portal.left, portal.right)
                && t_ab > 1e-4
                && t_ab < 1.0 - 1e-4
            {
                let portal_pt = portal.left.lerp(portal.right, t_lr.clamp(0.0, 1.0));
                let linear_y = a.y + (b.y - a.y) * t_ab;
                if (portal_pt.y - linear_y).abs() > ELEVATION_BEND_TOLERANCE {
                    bends.push((t_ab, portal_pt));
                }
            }
        }

        bends.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0));
        for (_, pt) in bends {
            if result
                .last()
                .is_none_or(|prev| prev.distance_squared(pt) > 1e-6)
                && pt.distance_squared(b) > 1e-6
            {
                result.push(pt);
            }
        }

        if result
            .last()
            .is_none_or(|prev| prev.distance_squared(b) > 1e-8)
        {
            result.push(b);
        }
    }

    result
}

/// Computes the intersection parameters `(t_ab, t_cd)` of two 2D segments in
/// the XZ plane if they cross properly.
fn intersect_segments_xz(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> Option<(f32, f32)> {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let cdx = d.x - c.x;
    let cdz = d.z - c.z;
    let denom = abx * cdz - abz * cdx;
    if denom.abs() <= 1e-8 {
        return None;
    }
    let acx = c.x - a.x;
    let acz = c.z - a.z;
    let t = (acx * cdz - acz * cdx) / denom;
    let u = (acx * abz - acz * abx) / denom;
    if (-1e-4..=1.0 + 1e-4).contains(&u) && (0.0..=1.0).contains(&t) {
        Some((t, u))
    } else {
        None
    }
}
