//! Bounded optional short-grass roots. Canonical cells are independent of render origin.
use super::combat_live::AshenGameState;
use crate::open_world::{
    RIVER_WATER_LEVEL_M, SeoulScaleWorldField, WORLD_HALF_SPAN_M, grass_cover_density,
};
use pp_base::{DVec3, EngineResult, Vec3};
use pp_render::{
    FoliageBatchDraw, FoliageInstanceGpu, GpuFoliageBatchId, GpuMeshId, GpuSceneRenderer, MeshData,
    PbrVertex,
};
use std::collections::BTreeMap;

type Cell = [i32; 2];
type Key = (i32, i32, i32);
const RADIUS: i32 = 3;
const LIMIT: usize = 49;
const SLOTS: usize = 16;
const FILL_BUDGET: usize = 8;

#[derive(Debug, Clone, Copy)]
struct Root {
    key: Key,
    xz: [f64; 2],
    scale: f32,
    height: f32,
    yaw: f32,
    phase: f32,
    color: [f32; 3],
}

#[derive(Debug, Default)]
pub(super) struct GrassPatch {
    cells: BTreeMap<Cell, Vec<Root>>,
    projected: Vec<FoliageInstanceGpu>,
    keys: Vec<Key>,
    center: Option<Cell>,
    revision: Option<u64>,
    origin: Option<DVec3>,
    mesh: Option<GpuMeshId>,
    batch: Option<GpuFoliageBatchId>,
    published: bool,
    selected: Vec<FoliageInstanceGpu>,
    proposals: usize,
    pending: usize,
}

fn build_mesh() -> MeshData {
    let mut mesh = MeshData::new();
    for (yaw, h, width, lean, curl) in [
        (0.37_f32, 0.26, 0.025, 0.08, 0.01),
        (1.49, 0.34, 0.031, 0.10, -0.02),
        (2.68, 0.41, 0.028, 0.09, 0.015),
        (3.83, 0.29, 0.024, 0.075, -0.01),
        (5.16, 0.36, 0.029, 0.1, 0.02),
    ] {
        let (sin, cos) = yaw.sin_cos();
        let rotate = |v: Vec3| Vec3::new(v.x * cos - v.z * sin, v.y, v.x * sin + v.z * cos);
        let v = |t: f32, side: f32| {
            let p = rotate(Vec3::new(
                curl * t * t + side * width * (1. - t * t),
                h * t,
                lean * t * t,
            ));
            PbrVertex::new(
                p.to_array(),
                rotate(Vec3::new(side * 0.25, -lean * t / h, 1.))
                    .normalize()
                    .to_array(),
                [0.17 + 0.12 * t, 0.22 + 0.10 * t, 0.10 + 0.04 * t, 1.],
                [side * 0.5 + 0.5, h * t, 0.68, 0.],
                [0.; 3],
                0.65 + 0.35 * t,
            )
        };
        mesh.push_quad(v(0., -1.), v(0., 1.), v(0.55, 1.), v(0.55, -1.));
        mesh.push_tri(v(0.55, -1.), v(0.55, 1.), v(1., 0.));
    }
    mesh
}

fn roots(cell: Cell, local: &dyn Fn(f32, f32) -> f32, proposals: &mut usize) -> Vec<Root> {
    let mut result = Vec::new();
    let [cx, cz] = cell;
    for slot in 0..SLOTS as i32 {
        *proposals += 1;
        let seed = crate::open_world::splitmix64(
            (cx as u64).wrapping_mul(0x9e3779b97f4a7c15)
                ^ (cz as u64).wrapping_mul(0xd6e8feb86659fd93)
                ^ (slot as u64).wrapping_mul(0xa0761d6478bd642f)
                ^ 0x7061746368,
        );
        let rand =
            |i| ((crate::open_world::splitmix64(seed ^ i) >> 11) as f64) / (1u64 << 53) as f64;
        let x = f64::from(cx) * 4. + f64::from(slot % 4) + 0.2 + 0.6 * rand(1);
        let z = f64::from(cz) * 4. + f64::from(slot / 4) + 0.2 + 0.6 * rand(2);
        if x.abs() > WORLD_HALF_SPAN_M || z.abs() > WORLD_HALF_SPAN_M {
            continue;
        }
        let surf = SeoulScaleWorldField::sample_surface(x, z, 1., Some(local));
        let (_, weights, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, Some(local));
        let density = grass_cover_density(x, z, surf.height, surf.normal, weights, road);
        if !density.is_finite() || density <= 0. || rand(3) >= density {
            continue;
        }
        result.push(Root {
            key: (cx, cz, slot),
            xz: [x, z],
            scale: (0.75 + 0.35 * rand(4)) as f32,
            height: (0.65 + 0.25 * rand(5)) as f32,
            yaw: (rand(6) * std::f64::consts::TAU) as f32,
            phase: (rand(7) * std::f64::consts::TAU) as f32,
            color: [
                0.19 + 0.04 * rand(8) as f32,
                0.25 + 0.05 * rand(9) as f32,
                0.08 + 0.03 * rand(10) as f32,
            ],
        });
    }
    result
}

impl GrassPatch {
    pub(super) fn invalidate(&mut self) {
        self.cells.clear();
        self.projected.clear();
        self.keys.clear();
        self.center = None;
        self.revision = None;
        self.origin = None;
        self.published = false;
    }

    fn update(&mut self, state: &AshenGameState, settle: bool) {
        self.proposals = 0;
        let eye = state.camera_world_pos;
        let origin = state.render_origin;
        if !eye.is_finite()
            || !origin.is_finite()
            || eye.x.abs() > WORLD_HALF_SPAN_M
            || eye.z.abs() > WORLD_HALF_SPAN_M
        {
            self.invalidate();
            return;
        }
        let center = [(eye.x / 4.).floor() as i32, (eye.z / 4.).floor() as i32];
        let previous = self.cells.len();
        self.cells.retain(|p, _| {
            (p[0] - center[0]).abs() <= RADIUS && (p[1] - center[1]).abs() <= RADIUS
        });
        let mut dirty = self.center != Some(center) || previous != self.cells.len();
        let mut missing = Vec::new();
        for x in -RADIUS..=RADIUS {
            for z in -RADIUS..=RADIUS {
                let p = [center[0] + x, center[1] + z];
                if !self.cells.contains_key(&p) {
                    missing.push((x.abs() + z.abs(), p));
                }
            }
        }
        missing.sort_unstable();
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        for (_, p) in missing
            .into_iter()
            .take(if settle { LIMIT } else { FILL_BUDGET })
        {
            self.cells.insert(p, roots(p, &local, &mut self.proposals));
            dirty = true;
        }
        let revision = state.clipmap.surface_revision();
        dirty |= self.revision != Some(revision)
            || self.origin != Some(origin)
            || state.vista_grass.receipt().filled_cells != 0;
        if !dirty {
            return;
        }
        self.center = Some(center);
        self.revision = Some(revision);
        self.origin = Some(origin);
        self.published = false;
        self.keys.clear();
        self.projected.clear();
        self.pending = LIMIT - self.cells.len();
        for (&[cx, cz], roots) in &self.cells {
            let x = f64::from(cx) * 4. + 2.;
            let z = f64::from(cz) * 4. + 2.;
            if state
                .vista_grass
                .patch_old_clearance(x, z, 0., revision)
                .is_none()
                || state.clipmap.surface_height_at(x, z).is_none()
            {
                self.pending += 1;
                continue;
            }
            let mut unknown = false;
            for root in roots {
                let [x, z] = root.xz;
                match state.vista_grass.patch_old_clearance(x, z, 0.18, revision) {
                    None => {
                        unknown = true;
                        continue;
                    }
                    Some(false) => continue,
                    Some(true) => {}
                }
                let Some(y) = state.clipmap.surface_height_at(x, z) else {
                    unknown = true;
                    continue;
                };
                if !y.is_finite() || y <= RIVER_WATER_LEVEL_M + 2.5 {
                    continue;
                }
                let position = (DVec3::new(x, y, z) - origin).as_vec3();
                if !position.is_finite() {
                    unknown = true;
                    continue;
                }
                self.keys.push(root.key);
                self.projected.push(FoliageInstanceGpu {
                    position,
                    scale: root.scale,
                    height_mul: root.height,
                    yaw: root.yaw,
                    phase: root.phase,
                    color: root.color,
                    tip_boost: 0.35,
                });
            }
            self.pending += usize::from(unknown);
        }
        debug_assert!(self.cells.len() <= LIMIT && self.projected.len() <= LIMIT * SLOTS);
    }

    fn clear(&mut self, renderer: &mut GpuSceneRenderer) -> EngineResult<usize> {
        self.published = false;
        self.selected.clear();
        if let Some(id) = self.batch {
            match renderer.update_foliage_batch(id, &[]) {
                Ok(r) => Ok(r.written_bytes),
                Err(err) => {
                    let _ = renderer.release_foliage_batch(id);
                    self.batch = None;
                    Err(err)
                }
            }
        } else {
            Ok(0)
        }
    }

    pub(super) fn refresh(
        state: &mut AshenGameState,
        renderer: &mut GpuSceneRenderer,
        settle: bool,
    ) -> usize {
        let mut patch = std::mem::take(&mut state.grass_patch);
        let result = patch.publish(state, renderer, settle);
        let bytes = match result {
            Ok(n) => n,
            Err(err) => {
                patch.published = false;
                eprintln!("optional short grass publication failed: {err}");
                0
            }
        };
        state.grass_patch = patch;
        bytes
    }

    fn publish(
        &mut self,
        state: &AshenGameState,
        renderer: &mut GpuSceneRenderer,
        settle: bool,
    ) -> EngineResult<usize> {
        if !state.vista_grass_blades {
            self.proposals = 0;
            self.release(renderer)?;
            return Ok(0);
        }
        if !state.dirty_clipmap_rings.is_empty() {
            self.proposals = 0;
            return self.clear(renderer);
        }
        self.update(state, settle);
        if self.projected.is_empty() {
            return self.clear(renderer);
        }
        if self.mesh.is_none() {
            self.mesh = Some(renderer.upload_mesh(&build_mesh())?);
        }
        let mesh = self.mesh.expect("short grass mesh allocated");
        let view = if state.vista_grass_selection.reference {
            pp_render::FoliageCullView::default()
        } else {
            renderer.foliage_batch_cull_view(
                mesh,
                super::renderer_bridge::scene_camera(state),
                false,
            )
        };
        let selected: Vec<_> = self
            .projected
            .iter()
            .copied()
            .filter(|r| view.may_be_visible(r))
            .collect();
        if self.published && super::same_grass_rows(&self.selected, &selected) {
            return Ok(0);
        }
        self.published = false;
        if self.batch.is_none() && !selected.is_empty() {
            self.batch = Some(renderer.create_foliage_batch()?);
        }
        let bytes = if let Some(id) = self.batch {
            match renderer.update_foliage_batch(id, &selected) {
                Ok(r) => r.written_bytes,
                Err(err) => {
                    // A failed optional upload never contributes a descriptor. Discard its slot if possible;
                    // the next normal call retries with a fresh checked batch.
                    let _ = renderer.release_foliage_batch(id);
                    self.batch = None;
                    return Err(err);
                }
            }
        } else {
            0
        };
        self.selected = selected;
        self.published = true;
        Ok(bytes)
    }

    pub(super) fn draw(&self, state: &AshenGameState) -> Option<FoliageBatchDraw> {
        if !self.published
            || !state.vista_grass_blades
            || !state.dirty_clipmap_rings.is_empty()
            || self.origin != Some(state.render_origin)
            || self.revision != Some(state.clipmap.surface_revision())
            || self.selected.is_empty()
        {
            return None;
        }
        Some(FoliageBatchDraw {
            batch: self.batch?,
            mesh: self.mesh?,
            casts_shadows: false,
        })
    }

    pub(super) fn release(&mut self, renderer: &mut GpuSceneRenderer) -> EngineResult<()> {
        self.published = false;
        if let Some(id) = self.batch.take() {
            renderer.release_foliage_batch(id)?;
        }
        if let Some(id) = self.mesh.take() {
            renderer.release_mesh(id)?;
        }
        self.selected.clear();
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn control(&self) -> (&[Key], &[FoliageInstanceGpu], usize, usize, usize) {
        (
            &self.keys,
            &self.projected,
            self.cells.len(),
            self.proposals,
            self.pending,
        )
    }

    #[cfg(test)]
    pub(super) fn inject_released_batch(
        &mut self,
        renderer: &mut GpuSceneRenderer,
    ) -> EngineResult<()> {
        if let Some(id) = self.batch {
            renderer.release_foliage_batch(id)?;
            self.published = false;
        }
        Ok(())
    }
}
