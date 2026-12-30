//! Smooth round tubes swept along a curve, shared by armor details and tree limbs.

use std::f32::consts::TAU;

use pp_base::Vec3;

/// Tube through control points, each with its own radius.
pub(crate) struct Sweep {
    points: Vec<(Vec3, f32)>,
    /// Direction the curve never runs along; it fixes where the tube's seam lies.
    side: Vec3,
}

impl Sweep {
    /// Creates a tube through at least two `points`.
    pub(crate) fn new(points: Vec<(Vec3, f32)>, side: Vec3) -> Self {
        debug_assert!(points.len() >= 2);
        Self { points, side }
    }

    /// Center and radius a fraction `v` of the way along the curve.
    pub(crate) fn center(&self, v: f32) -> (Vec3, f32) {
        let last = self.points.len() - 1;
        let along = v.clamp(0.0, 1.0) * last as f32;
        let index = (along as usize).min(last - 1);
        let t = along - index as f32;
        let at = |k: usize| self.points[k.min(last)];
        let (before, a) = (at(index.saturating_sub(1)), at(index));
        let (b, after) = (at(index + 1), at(index + 2));
        // Catmull-Rom, so the curve passes through every control point.
        let position = a.0
            + ((b.0 - before.0)
                + ((before.0 * 2.0 - a.0 * 5.0 + b.0 * 4.0 - after.0)
                    + (a.0 * 3.0 - before.0 - b.0 * 3.0 + after.0) * t)
                    * t)
                * (0.5 * t);
        (position, a.1 + (b.1 - a.1) * t)
    }

    /// Direction of travel at `v`.
    pub(crate) fn direction(&self, v: f32) -> Vec3 {
        let (behind, ahead) = ((v - 0.01).max(0.0), (v + 0.01).min(1.0));
        (self.center(ahead).0 - self.center(behind).0).normalize_or(Vec3::Y)
    }

    /// Unit vector from the center toward the surface, `u` turns around the tube at `v`.
    pub(crate) fn outward(&self, u: f32, v: f32) -> Vec3 {
        let forward = self.direction(v);
        let right = self.side.cross(forward).normalize_or(Vec3::X);
        let (sin, cos) = (u * TAU).sin_cos();
        right * cos + forward.cross(right) * sin
    }

    /// Surface point `u` turns around the tube at `v`.
    pub(crate) fn surface(&self, u: f32, v: f32) -> Vec3 {
        let (center, radius) = self.center(v);
        center + self.outward(u, v) * radius
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sweep_passes_through_its_points_at_their_radius() {
        let points = vec![
            (Vec3::ZERO, 0.3),
            (Vec3::new(0.0, 1.0, 0.2), 0.2),
            (Vec3::new(0.5, 2.0, 0.0), 0.1),
        ];
        let sweep = Sweep::new(points.clone(), Vec3::Z);
        for (index, (point, radius)) in points.into_iter().enumerate() {
            let v = index as f32 * 0.5;
            assert!(sweep.center(v).0.distance(point) < 1e-5);
            for u in [0.0, 0.3, 0.8] {
                assert!((sweep.surface(u, v).distance(point) - radius).abs() < 1e-5);
            }
        }
    }
}
