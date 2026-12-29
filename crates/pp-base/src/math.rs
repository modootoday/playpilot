//! Precision-aware math types and camera-relative world transform helpers.
//!
//! World coordinates use `f64` to preserve sub-millimeter precision across
//! multi-kilometer open worlds. GPU matrices are constructed in `f32`
//! camera-relative space by subtracting the floating origin in `f64` first.

pub use glam::{DMat4, DQuat, DVec3, Mat4, Quat, Vec2, Vec3, Vec4};

/// Canonical double-precision world-space position vector (`f64`).
pub type WorldVec3 = DVec3;

/// Converts a double-precision world position into single-precision
/// camera-relative coordinates anchored at `origin`.
#[inline]
pub fn to_camera_relative(world: WorldVec3, origin: WorldVec3) -> Vec3 {
    (world - origin).as_vec3()
}

#[inline]
fn normalize_or_identity(rotation: DQuat) -> DQuat {
    let len_sq = rotation.length_squared();
    if len_sq > 0.0 && len_sq.is_finite() {
        rotation / len_sq.sqrt()
    } else {
        DQuat::IDENTITY
    }
}

/// Hierarchical transform storing world position and rotation in `f64`
/// and local scale in `f32`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldTransform {
    /// World-space translation in double precision.
    pub position: WorldVec3,
    /// Orientation quaternion in double precision.
    pub rotation: DQuat,
    /// Non-uniform local scale factor.
    pub scale: Vec3,
}

impl WorldTransform {
    /// Identity transform with zero translation, unit rotation, and unit scale.
    pub const IDENTITY: Self = Self {
        position: DVec3::ZERO,
        rotation: DQuat::IDENTITY,
        scale: Vec3::ONE,
    };

    /// Creates a transform from position, rotation, and scale.
    #[inline]
    pub const fn new(position: WorldVec3, rotation: DQuat, scale: Vec3) -> Self {
        Self {
            position,
            rotation,
            scale,
        }
    }

    /// Creates a translation-only transform with identity rotation and unit scale.
    #[inline]
    pub const fn from_position(position: WorldVec3) -> Self {
        Self {
            position,
            rotation: DQuat::IDENTITY,
            scale: Vec3::ONE,
        }
    }

    /// Creates a rigid transform from position and rotation with unit scale.
    #[inline]
    pub const fn from_position_rotation(position: WorldVec3, rotation: DQuat) -> Self {
        Self {
            position,
            rotation,
            scale: Vec3::ONE,
        }
    }

    /// Composes this parent transform with a child transform in local space.
    #[inline]
    pub fn compose_child(&self, local: &Self) -> Self {
        let parent_rot = normalize_or_identity(self.rotation);
        let scaled_local_pos = local.position * self.scale.as_dvec3();
        let position = self.position + parent_rot * scaled_local_pos;
        let rotation = normalize_or_identity(parent_rot * local.rotation);
        let scale = self.scale * local.scale;
        Self {
            position,
            rotation,
            scale,
        }
    }

    /// Transforms a single-precision local point into double-precision world space.
    #[inline]
    pub fn transform_point(&self, local_point: Vec3) -> WorldVec3 {
        let rot = normalize_or_identity(self.rotation);
        self.position + rot * (local_point.as_dvec3() * self.scale.as_dvec3())
    }

    /// Builds an `f32` model matrix relative to the camera floating `origin`.
    ///
    /// Subtraction happens in `f64` before narrowing to `f32` to eliminate
    /// far-from-origin jitter on the GPU.
    #[inline]
    pub fn to_camera_relative_matrix(&self, origin: WorldVec3) -> Mat4 {
        let rel_pos = to_camera_relative(self.position, origin);
        let rot = normalize_or_identity(self.rotation).as_quat();
        Mat4::from_scale_rotation_translation(self.scale, rot, rel_pos)
    }
}

impl Default for WorldTransform {
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn identity_leaves_points_unchanged() {
        let pt = Vec3::new(1.25, -2.5, 3.75);
        let world = WorldTransform::IDENTITY.transform_point(pt);
        assert!((world - pt.as_dvec3()).length() < 1e-12);
        assert_eq!(
            WorldTransform::IDENTITY.to_camera_relative_matrix(DVec3::ZERO),
            Mat4::IDENTITY
        );
    }

    #[test]
    fn compose_child_applies_scale_rotation_and_translation() {
        let parent = WorldTransform::new(
            DVec3::new(10.0, 0.0, 0.0),
            DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2),
            Vec3::splat(2.0),
        );
        let child = WorldTransform::from_position(DVec3::new(1.0, 0.5, 0.0));
        let composed = parent.compose_child(&child);
        // Local (1, 0.5, 0) scaled by 2 => (2, 1, 0), rotated +90 deg around Y => (0, 1, -2).
        let expected = DVec3::new(10.0, 1.0, -2.0);
        assert!((composed.position - expected).length() < 1e-9);
    }

    #[test]
    fn sub_millimeter_precision_preserved_beyond_100km() {
        let origin = DVec3::new(150_000.0, 1_250.0, -240_000.0);
        let offset = DVec3::new(0.0005, -0.00025, 0.00075);
        let target = WorldTransform::from_position(origin + offset);

        let rel = to_camera_relative(target.position, origin);
        let expected = offset.as_vec3();
        assert!((rel - expected).length() < 1e-6);

        let mat = target.to_camera_relative_matrix(origin);
        let transformed = mat.transform_point3(Vec3::ZERO);
        assert!((transformed - expected).length() < 1e-6);
    }

    #[test]
    fn zero_quaternion_falls_back_to_identity() {
        let transform = WorldTransform::new(
            DVec3::new(1.0, 2.0, 3.0),
            DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0),
            Vec3::ONE,
        );
        let mat = transform.to_camera_relative_matrix(DVec3::ZERO);
        assert!(mat.is_finite());
        assert_eq!(mat.transform_point3(Vec3::X), Vec3::new(2.0, 2.0, 3.0));
    }

    proptest! {
        #[test]
        fn camera_relative_precision_holds_at_large_world_coordinates(
            ox in -1_000_000.0_f64..1_000_000.0_f64,
            oy in -100_000.0_f64..100_000.0_f64,
            oz in -1_000_000.0_f64..1_000_000.0_f64,
            dx in -50.0_f64..50.0_f64,
            dy in -50.0_f64..50.0_f64,
            dz in -50.0_f64..50.0_f64,
        ) {
            let origin = DVec3::new(ox, oy, oz);
            let offset = DVec3::new(dx, dy, dz);
            let world = origin + offset;
            let rel = to_camera_relative(world, origin);
            let err = (rel.as_dvec3() - offset).length();
            // Sub-millimeter tolerance (< 1e-3 m).
            prop_assert!(err < 1e-3, "error {err} exceeded 1 mm at origin {origin:?}");
        }
    }
}
