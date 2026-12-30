//! Continuous distance-dependent terrain LOD on a centered height grid.
//! Patch bounds are inclusive sample indices. Adjacent patches share their border.

use crate::terrain::HeightmapTerrain;
use pp_base::{DVec3, EngineError, EngineResult};

const CELLS: u32 = 8;

/// A leaf of the selected quadtree. Use the same terrain for selection and sampling.
/// Triangulate each grid cell with a consistent diagonal from its minimum to maximum corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainPatch {
    min: [u32; 2],
    max: [u32; 2],
    step: u32,
    camera: [f64; 2],
    root: bool,
}

impl TerrainPatch {
    /// Inclusive XZ bounds in heightmap samples.
    pub fn bounds(&self) -> ([u32; 2], [u32; 2]) {
        (self.min, self.max)
    }

    /// Number of source grid intervals between samples at this level.
    pub fn step(&self) -> u32 {
        self.step
    }

    /// Number of quads on each axis. The last quad may be clipped at the terrain edge.
    pub fn cells(&self) -> [u32; 2] {
        std::array::from_fn(|i| (self.max[i] - self.min[i]).div_ceil(self.step))
    }

    /// Returns a terrain-local vertex in meters with odd grid coordinates continuously
    /// collapsing toward the coarser grid. Exterior endpoints remain fixed.
    pub fn vertex(&self, terrain: &HeightmapTerrain, uv: [u32; 2]) -> Option<DVec3> {
        let cells = self.cells();
        if uv[0] > cells[0] || uv[1] > cells[1] {
            return None;
        }
        let extent = [terrain.width() - 1, terrain.depth() - 1];
        let index: [u32; 2] =
            std::array::from_fn(|i| (self.min[i] + uv[i] * self.step).min(self.max[i]));
        let parent: [u32; 2] = std::array::from_fn(|i| {
            if index[i] == extent[i] {
                index[i]
            } else {
                index[i] & !self.step
            }
        });
        let point = |[x, z]: [u32; 2]| {
            let cell = f64::from(terrain.cell_size());
            Some(DVec3::new(
                (f64::from(x) - f64::from(extent[0]) * 0.5) * cell,
                f64::from(terrain.sample_grid(x, z)?),
                (f64::from(z) - f64::from(extent[1]) * 0.5) * cell,
            ))
        };
        let fine = point(index)?;
        if self.root || index == parent {
            return Some(fine);
        }
        let distance =
            (self.camera[0] - f64::from(index[0])).hypot(self.camera[1] - f64::from(index[1]));
        // A split neighbor can extend 2 + sqrt(2) patch widths from the camera.
        // Keep the coarse side fixed throughout that range, then morph by width 4.
        let t = ((distance / f64::from(CELLS * self.step) - 3.5) * 2.0).clamp(0.0, 1.0);
        if t == 1.0 {
            return point(parent);
        }
        Some(fine.lerp(point(parent)?, t))
    }
}

impl HeightmapTerrain {
    /// Selects a deterministic, non-overlapping cover using terrain-local XZ meters.
    /// Horizontal distance keeps selection stable when the terrain is sculpted.
    pub fn cdlod_patches(&self, camera_xz: [f64; 2]) -> EngineResult<Vec<TerrainPatch>> {
        let extent = [self.width() - 1, self.depth() - 1];
        let camera = std::array::from_fn(|i| {
            camera_xz[i] / f64::from(self.cell_size()) + f64::from(extent[i]) * 0.5
        });
        if !camera.iter().all(|v| v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "invalid terrain camera".into(),
            ));
        }
        let size = extent[0]
            .max(extent[1])
            .max(CELLS)
            .checked_next_power_of_two()
            .ok_or_else(|| EngineError::OutOfCapacity("terrain root size overflow".into()))?;
        let mut output = Vec::new();
        select(&mut output, extent, camera, [0, 0], size, true)?;
        Ok(output)
    }
}

fn select(
    output: &mut Vec<TerrainPatch>,
    extent: [u32; 2],
    camera: [f64; 2],
    min: [u32; 2],
    size: u32,
    root: bool,
) -> EngineResult<()> {
    if min[0] >= extent[0] || min[1] >= extent[1] {
        return Ok(());
    }
    let max = std::array::from_fn(|i| (min[i] + size).min(extent[i]));
    let delta = |i: usize| camera[i] - camera[i].clamp(f64::from(min[i]), f64::from(max[i]));
    // At the split distance all child vertices have finished morphing (four child widths).
    if size > CELLS && delta(0).hypot(delta(1)) < 2.0 * f64::from(size) {
        let half = size / 2;
        for dz in [0, half] {
            for dx in [0, half] {
                select(
                    output,
                    extent,
                    camera,
                    [min[0] + dx, min[1] + dz],
                    half,
                    false,
                )?;
            }
        }
    } else {
        output
            .try_reserve(1)
            .map_err(|_| EngineError::OutOfCapacity("terrain patch allocation failed".into()))?;
        output.push(TerrainPatch {
            min,
            max,
            step: size / CELLS,
            camera,
            root,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn terrain(width: u32, depth: u32) -> HeightmapTerrain {
        let heights = (0..width * depth).map(|i| (i % 17) as f32).collect();
        HeightmapTerrain::from_heights(width, depth, 1.0, heights).expect("grid")
    }

    #[test]
    fn mixed_edges_share_identical_morphed_samples() {
        let map = terrain(260, 195);
        for camera in [
            [0.25, -0.75],
            [60.25, 3.125],
            [-110.5, -72.5],
            [129.0, 90.25],
        ] {
            check_seams(&map, camera);
        }
    }

    fn check_seams(map: &HeightmapTerrain, camera: [f64; 2]) {
        let patches = map.cdlod_patches(camera).expect("selection");
        assert_eq!(patches, map.cdlod_patches(camera).expect("replay"));
        let mut mixed = 0;
        for a in &patches {
            for b in &patches {
                for axis in 0..2 {
                    let other = 1 - axis;
                    let lo = a.min[other].max(b.min[other]);
                    let hi = a.max[other].min(b.max[other]);
                    if a.max[axis] != b.min[axis] || hi <= lo {
                        continue;
                    }
                    if a.step != b.step {
                        mixed += 1;
                        assert_eq!(a.step.max(b.step), 2 * a.step.min(b.step));
                    }
                    let edge = |p: &TerrainPatch, high: bool| {
                        let mut values = Vec::new();
                        for i in 0..=p.cells()[other] {
                            let mut uv = [0; 2];
                            uv[axis] = if high { p.cells()[axis] } else { 0 };
                            uv[other] = i;
                            let sample = (p.min[other] + i * p.step).min(p.max[other]);
                            if (lo..=hi).contains(&sample) {
                                values.push(p.vertex(map, uv).expect("edge vertex"));
                            }
                        }
                        values.dedup();
                        values
                    };
                    assert_eq!(edge(a, true), edge(b, false));
                }
            }
        }
        assert!(mixed > 0);
    }

    #[test]
    fn invalid_camera_and_out_of_bounds_vertex_are_rejected() {
        let map = terrain(33, 33);
        assert!(map.cdlod_patches([f64::NAN, 0.0]).is_err());
        let far = map.cdlod_patches([1e9, 1e9]).expect("far");
        assert_eq!(far.len(), 1);
        assert!(far[0].vertex(&map, [9, 0]).is_none());
        assert_eq!(far[0].vertex(&map, [8, 8]).expect("corner").x, 16.0);
    }

    #[test]
    fn split_converges_to_parent_at_transition_distance() {
        let map = terrain(17, 17);
        let coarse = map.cdlod_patches([-40.0, 0.0]).expect("root");
        let fine = map.cdlod_patches([-40.0 + 1e-10, 0.0]).expect("children");
        assert_eq!((coarse.len(), fine.len()), (1, 4));
        for patch in fine {
            for x in 0..=8 {
                for z in 0..=8 {
                    let parent_uv = [(patch.min[0] + x) / 2, (patch.min[1] + z) / 2];
                    let a = patch.vertex(&map, [x, z]).expect("child");
                    let b = coarse[0].vertex(&map, parent_uv).expect("parent");
                    assert!(a.distance(b) < 1e-8);
                }
            }
        }
    }

    proptest! {
        #[test]
        fn non_square_grid_is_covered_once(w in 2..130u32, d in 2..130u32, x in -300.0..300f64,z in -300.0..300f64) {
            let map = terrain(w,d);
            let mut counts = vec![0u8; ((w-1)*(d-1)) as usize];
            for patch in map.cdlod_patches([x,z]).expect("select") {
                prop_assert!(patch.cells().iter().all(|&n| (1..=8).contains(&n)));
                for row in patch.min[1]..patch.max[1] {
                    for col in patch.min[0]..patch.max[0] {
                        counts[(row*(w-1)+col) as usize]+=1;
                    }
                }
            }
            prop_assert!(counts.into_iter().all(|n| n==1));
        }
    }
}
