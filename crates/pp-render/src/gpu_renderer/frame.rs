//! Per-frame uniform packing, instance uploads, and render pass encoding.

use std::{cell::Cell, collections::HashMap, ops::Range};
use web_time::Instant;

use pp_base::{EngineResult, Mat4, Vec3, Vec4};

use super::pipelines::{BlendedPipelines, SurfacePipelines, bind_group};
use super::types::unpack_material_id;
use super::{
    CASCADE_COUNT, DEBUG_LINE_FLOATS, DRAW_INSTANCE_FLOATS, FOLIAGE_INSTANCE_FLOATS,
    FRAME_UNIFORM_FLOATS, FoliageBatchDraw, GpuMesh, GpuMeshId, GpuSceneRenderer,
    INITIAL_BONE_CAPACITY, MAX_INTERACTORS, MAX_POINT_LIGHTS, PARTICLE_INSTANCE_FLOATS,
    POST_UNIFORM_FLOATS, ParticleGpu, RIBBON_VERTEX_FLOATS, RibbonVertex, SHADOW_MAP_SIZE,
    SHADOW_UNIFORM_FLOATS, SceneDepthMode, SceneDrawItem, SceneFrameInput, SceneShader,
    SkinnedDrawItem, StaticFrameReceipt, StaticPassReceipt, StaticPreparationReceipt,
    StaticSurfaceMode, create_bone_buffer,
};
use crate::cooked::SurfaceCoverage;
use crate::csm::{CsmConfig, CsmSplit, compute_scene_csm_splits, unit_or};
use crate::frame_plan::{FrameFeatures, FramePass};
use crate::mesh::DebugLineBatch;
use crate::post::color_grading_params;
use crate::sky_model::{
    MIE_ANISOTROPY, MIE_EXTINCTION, MIE_SCALE_HEIGHT, MIE_SCATTERING, RAYLEIGH,
    RAYLEIGH_SCALE_HEIGHT,
};

/// Farthest view depth that receives sun shadows, in meters.
const SHADOW_DISTANCE: f32 = 95.0;
const SHADOW_SPLIT_LAMBDA: f32 = 0.72;
/// Cascades that render instanced foliage; blades are sub-texel in the last one.
const FOLIAGE_CASCADES: usize = 2;

/// Sequential writer for uniform blocks composed of matrices and `vec4`s.
struct UniformWriter<const N: usize> {
    data: [f32; N],
    len: usize,
}

impl<const N: usize> UniformWriter<N> {
    const fn new() -> Self {
        Self {
            data: [0.0; N],
            len: 0,
        }
    }

    fn push(&mut self, values: &[f32]) {
        self.data[self.len..self.len + values.len()].copy_from_slice(values);
        self.len += values.len();
    }

    fn mat(&mut self, m: &Mat4) {
        self.push(&m.to_cols_array());
    }

    fn vec(&mut self, v: Vec3, w: f32) {
        self.push(&[v.x, v.y, v.z, w]);
    }

    fn finish(self) -> [f32; N] {
        debug_assert_eq!(self.len, N, "uniform block size mismatch");
        self.data
    }
}

/// Camera and light transforms derived once per frame.
struct FrameView {
    view: Mat4,
    proj: Mat4,
    view_proj: Mat4,
    cull_view_proj: Mat4,
    sun_dir: Vec3,
    /// Sun position in UV space and its visibility weight.
    sun_screen: [f32; 3],
    cascades: Vec<CsmSplit>,
}

impl FrameView {
    fn new(input: &SceneFrameInput<'_>, aspect: f32, mode: SceneDepthMode) -> EngineResult<Self> {
        let camera = &input.camera;
        let view = camera.view_matrix();
        let proj = camera.proj_matrix_for_depth(aspect, mode);
        let cull_view_proj = camera.proj_matrix(aspect) * view;
        let view_proj = proj * view;
        let sun_dir = unit_or(
            input.lighting.atmosphere.sun_direction,
            Vec3::new(0.4, 0.5, -0.6),
        );
        let (near, far) = camera.clip_planes();
        let cascades = compute_scene_csm_splits(
            &CsmConfig {
                cascades: CASCADE_COUNT as u32,
                near,
                max_far: SHADOW_DISTANCE.min(far),
                split_lambda: SHADOW_SPLIT_LAMBDA,
                shadow_map_size: SHADOW_MAP_SIZE,
            },
            camera.clamped_fov_y(),
            aspect.max(0.1),
            view.inverse(),
            sun_dir,
        )?;
        Ok(Self {
            view,
            proj,
            view_proj,
            cull_view_proj,
            sun_dir,
            sun_screen: project_sun(&view_proj, camera.position, sun_dir),
            cascades,
        })
    }
}

/// Projects the sun disc to UV space, fading its weight as it leaves the frame.
fn project_sun(view_proj: &Mat4, eye: Vec3, sun_dir: Vec3) -> [f32; 3] {
    let clip = *view_proj * (eye + sun_dir * 500.0).extend(1.0);
    if clip.w <= 0.01 {
        return [0.5, 0.5, 0.0];
    }
    let u = clip.x / clip.w * 0.5 + 0.5;
    let v = 0.5 - clip.y / clip.w * 0.5;
    let off_x = ((u - 0.5).abs() - 0.5).max(0.0);
    let off_y = ((v - 0.5).abs() - 0.5).max(0.0);
    let fade = (1.0 - off_x.hypot(off_y) / 0.85).clamp(0.0, 1.0);
    let elevation = sun_dir.y.clamp(0.0, 1.0).powf(0.35).max(0.18);
    [u, v, fade * fade * elevation]
}

/// Culling volume bounded by the side and far planes of a clip-space transform.
///
/// The near plane is ignored because shadow casters behind it still matter.
struct CullVolume {
    planes: [Vec4; 5],
}

impl CullVolume {
    fn new(view_proj: &Mat4) -> Self {
        let [x, y, z, w] = [0, 1, 2, 3].map(|i| view_proj.row(i));
        Self {
            planes: [w + x, w - x, w + y, w - y, w - z],
        }
    }

    fn contains_sphere(&self, center: Vec3, radius: f32) -> bool {
        self.planes.iter().all(|p| {
            let normal = p.truncate();
            normal.dot(center) + p.w >= -radius * normal.length()
        })
    }

    // Plane support of a transformed local box. Dot products are evaluated in
    // f64 and padded for f32 shader arithmetic. Unlike max-axis sphere scaling,
    // this is conservative for nonuniform scale, reflections and affine shear.
    fn contains_affine_box(&self, lo: Vec3, hi: Vec3, model: &Mat4) -> bool {
        if !model.is_finite()
            || !lo.is_finite()
            || !hi.is_finite()
            || model.x_axis.w != 0.0
            || model.y_axis.w != 0.0
            || model.z_axis.w != 0.0
            || model.w_axis.w != 1.0
        {
            return true;
        }
        self.planes.iter().all(|plane| {
            let n = plane.truncate().as_dvec3();
            let translation = n.dot(model.w_axis.truncate().as_dvec3());
            let terms = [
                n.dot(model.x_axis.truncate().as_dvec3()),
                n.dot(model.y_axis.truncate().as_dvec3()),
                n.dot(model.z_axis.truncate().as_dvec3()),
            ];
            let mut support = translation + f64::from(plane.w);
            let n_abs = n.abs();
            let mut magnitude =
                n_abs.dot(model.w_axis.truncate().as_dvec3().abs()) + f64::from(plane.w).abs();
            let axes = [model.x_axis, model.y_axis, model.z_axis];
            for (((coefficient, axis), low), high) in terms
                .into_iter()
                .zip(axes)
                .zip(lo.to_array())
                .zip(hi.to_array())
            {
                let a = coefficient * f64::from(low);
                let b = coefficient * f64::from(high);
                support += a.max(b);
                // Include uncancelled component magnitudes, not just the
                // dot product result, for conservative roundoff at large coordinates.
                magnitude += n_abs.dot(axis.truncate().as_dvec3().abs())
                    * f64::from(low.abs().max(high.abs()));
            }
            !support.is_finite() || support >= -(magnitude + 1.0) * 16.0 * f64::from(f32::EPSILON)
        })
    }

    fn contains_mesh(&self, mesh: &GpuMesh, model: &Mat4) -> bool {
        let radius = mesh.bounds_radius * max_scale(model);
        self.contains_sphere(model.transform_point3(mesh.bounds_center), radius)
    }
}

/// Largest axis scale of an affine transform, used to grow bounding spheres.
fn max_scale(m: &Mat4) -> f32 {
    m.x_axis
        .truncate()
        .length_squared()
        .max(m.y_axis.truncate().length_squared())
        .max(m.z_axis.truncate().length_squared())
        .sqrt()
}

const fn flag(enabled: bool) -> f32 {
    if enabled { 1.0 } else { 0.0 }
}

const CLEAR: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::BLACK);

fn color_attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
    })
}

fn depth_attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<f32>,
) -> Option<wgpu::RenderPassDepthStencilAttachment<'_>> {
    Some(wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        }),
        stencil_ops: None,
    })
}

fn draw_fullscreen(
    pass: &mut wgpu::RenderPass<'_>,
    pipeline: &wgpu::RenderPipeline,
    bindings: &[&wgpu::BindGroup],
) {
    pass.set_pipeline(pipeline);
    for (index, group) in (0_u32..).zip(bindings) {
        pass.set_bind_group(index, *group, &[]);
    }
    pass.draw(0..3, 0..1);
}

/// Encodes one fullscreen triangle pass overwriting `target`.
fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    bindings: &[&wgpu::BindGroup],
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[color_attachment(target, CLEAR)],
        ..Default::default()
    });
    draw_fullscreen(&mut pass, pipeline, bindings);
}

/// What the effects pass draws this frame.
struct EffectCounts<'a> {
    foliage_batches: &'a [FoliageBatchDraw],
    static_visibility: StaticVisibility<'a>,
    god_rays: bool,
    alpha_particles: u32,
    particles: u32,
    ribbon_vertices: u32,
    debug_vertices: u32,
}

/// How one render pass draws the static and skinned meshes of a frame.
struct MeshPass<'a> {
    input: &'a SceneFrameInput<'a>,
    /// Static items outside are skipped.
    volume: &'a CullVolume,
    accept: fn(&SceneDrawItem) -> bool,
    visibility: &'a StaticVisibility<'a>,
    visibility_bit: u8,
    /// Pipelines of static and skinned meshes.
    pipelines: [&'a SurfacePipelines; 2],
    /// Whether solid meshes need their material too, which cutouts always do.
    shaded: bool,
}

/// One see-through mesh of a frame.
struct BlendedDraw<'a> {
    mesh: &'a GpuMesh,
    bindings: &'a wgpu::BindGroup,
    pipelines: &'a BlendedPipelines,
    instances: &'a wgpu::Buffer,
    indices: Range<u32>,
    /// Row of the instance buffer.
    index: u32,
    two_sided: bool,
    /// Squared distance of the camera from the center of the mesh.
    distance: f32,
}

// A shared visibility mask ensures that rejected rows never split an opaque
// compatibility group in any of the independent camera/shadow passes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SolidBatchKey {
    mesh: GpuMeshId,
    material_id: u32,
    mirrored: bool,
    visibility: u8,
}

#[derive(Default)]
pub(super) struct StaticPacking {
    groups: Vec<Vec<SceneDrawItem>>,
    group_masks: Vec<u8>,
    group_indices: HashMap<SolidBatchKey, usize>,
    other: Vec<SceneDrawItem>,
    items: Vec<SceneDrawItem>,
    masks: Vec<u8>,
    affine_tests: usize,
}

struct StaticVisibility<'a> {
    masks: &'a [u8],
    draw_affine_tests: Cell<usize>,
}

fn elapsed_us(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Default)]
struct EncodedDraws {
    commands: usize,
    instances: usize,
}

fn pass_receipt(solid: EncodedDraws, cutout: EncodedDraws) -> StaticPassReceipt {
    StaticPassReceipt {
        solid_draws: solid.commands,
        solid_instances: solid.instances,
        cutout_draws: cutout.commands,
        cutout_instances: cutout.instances,
    }
}

impl GpuSceneRenderer {
    fn prepare_solid_batches(
        &self,
        items: &[SceneDrawItem],
        frame: &FrameView,
        packed: &mut StaticPacking,
    ) {
        let camera = CullVolume::new(&frame.cull_view_proj);
        let cascades: Vec<_> = frame
            .cascades
            .iter()
            .map(|cascade| CullVolume::new(&(cascade.light_proj * cascade.light_view)))
            .collect();
        packed.group_indices.clear();
        packed.group_masks.clear();
        packed.other.clear();
        packed.items.clear();
        packed.masks.clear();
        packed.affine_tests = 0;
        for group in &mut packed.groups {
            group.clear();
        }
        for &item in items {
            let Some(mesh) = self.meshes.get(item.mesh.0) else {
                continue;
            };
            if mesh.index_count == 0 {
                continue;
            }
            if self.coverage(mesh, item.material_id) != SurfaceCoverage::Solid {
                packed.other.push(item);
                continue;
            }
            packed.affine_tests += 1;
            let mut mask =
                u8::from(camera.contains_affine_box(mesh.bounds_min, mesh.bounds_max, &item.model));
            if item.casts_shadow {
                for (index, volume) in cascades.iter().enumerate() {
                    packed.affine_tests += 1;
                    if volume.contains_affine_box(mesh.bounds_min, mesh.bounds_max, &item.model) {
                        mask |= 1 << (index + 1);
                    }
                }
            }
            if mask == 0 {
                continue;
            }
            let key = SolidBatchKey {
                mesh: item.mesh,
                material_id: item.material_id,
                mirrored: mesh.index_range(&item.model).start != 0,
                visibility: mask,
            };
            let index = *packed.group_indices.entry(key).or_insert_with(|| {
                let index = packed.group_masks.len();
                packed.group_masks.push(mask);
                if index == packed.groups.len() {
                    packed.groups.push(Vec::new());
                }
                index
            });
            packed.groups[index].push(item);
        }
        // Deterministic first occurrence group order, stable non-solid order.
        for (group, &mask) in packed.groups.iter().zip(&packed.group_masks) {
            packed.items.extend_from_slice(group);
            packed.masks.extend(std::iter::repeat_n(mask, group.len()));
        }
        packed.items.extend_from_slice(&packed.other);
        packed.masks.resize(packed.items.len(), 0);
    }

    /// Uploads frame data and encodes every pass, ending with graded color in `output`.
    pub(super) fn encode_frame(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: &SceneFrameInput<'_>,
        output: &wgpu::TextureView,
        foliage_batches: &[FoliageBatchDraw],
    ) -> EngineResult<()> {
        let frame = FrameView::new(
            input,
            self.width as f32 / self.height as f32,
            self.depth_mode,
        )?;
        let submitted_items = input.draw_items.len();
        let optimized = self.static_batching && self.static_preparation_optimized;
        let packing_start = Instant::now();
        let mut packed = std::mem::take(&mut self.static_packing);
        if self.static_batching {
            self.prepare_solid_batches(input.draw_items, &frame, &mut packed);
        }
        let packing_us = elapsed_us(packing_start);
        let effective = SceneFrameInput {
            draw_items: if self.static_batching {
                &packed.items
            } else {
                input.draw_items
            },
            ..input.clone()
        };
        let input = &effective;
        self.update_color_lut(input.lighting.color_grading);
        self.update_material_table();
        self.upload_uniforms(input, &frame);
        self.upload_bone_matrices(input.bone_matrices);
        let upload_start = Instant::now();
        let (written_bytes, write_calls) = self.upload_draw_instances(input.draw_items, optimized);
        let upload_us = elapsed_us(upload_start);
        self.foliage_receipt.set(Default::default());
        let mut static_receipt = StaticFrameReceipt {
            submitted_items,
            uploaded_items: input.draw_items.len(),
            uploaded_bytes: input.draw_items.len()
                * DRAW_INSTANCE_FLOATS
                * core::mem::size_of::<f32>(),
            buffer_capacity_bytes: self.draw_instances.capacity_bytes,
            ..Default::default()
        };
        self.upload_skinned_instances(input.skinned_draws);
        let alpha_particles = self.upload_particles(input.particles);
        let lighting = &input.lighting;
        let features = FrameFeatures {
            ssao: lighting.enable_ssao && lighting.ssao_strength > 0.001,
            god_rays: lighting.enable_god_rays && lighting.god_ray_intensity > 0.001,
            bloom: lighting.bloom_intensity > 0.0,
        };
        let counts = EffectCounts {
            foliage_batches,
            static_visibility: StaticVisibility {
                masks: if optimized { &packed.masks } else { &[] },
                draw_affine_tests: Cell::new(0),
            },
            god_rays: features.god_rays,
            alpha_particles,
            particles: u32::try_from(input.particles.len()).unwrap_or(u32::MAX),
            ribbon_vertices: self.upload_ribbon_vertices(input.ribbon_vertices),
            debug_vertices: self.upload_debug_lines(input.debug_lines),
        };

        let schedule = match self.schedule.take() {
            Some((planned, passes)) if planned == features => passes,
            _ => self.targets.layout.schedule(features)?,
        };
        let encode_start = Instant::now();
        for &pass in &schedule {
            if let Some(stats) = self.encode_pass(encoder, pass, input, &frame, &counts, output) {
                match pass {
                    FramePass::Shadow(index) => static_receipt.shadows[index] = stats,
                    FramePass::DepthPrepass => static_receipt.depth = stats,
                    FramePass::Scene => static_receipt.scene = stats,
                    _ => {}
                }
            }
        }
        self.schedule = Some((features, schedule));
        self.static_receipt = static_receipt;
        self.static_preparation_receipt = StaticPreparationReceipt {
            packing_affine_tests: if self.static_batching {
                packed.affine_tests
            } else {
                0
            },
            draw_affine_tests: counts.static_visibility.draw_affine_tests.get(),
            written_bytes,
            write_calls,
            packing_us,
            upload_us,
            encode_us: elapsed_us(encode_start),
        };
        self.static_packing = packed;
        Ok(())
    }

    fn encode_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pass: FramePass,
        input: &SceneFrameInput<'_>,
        frame: &FrameView,
        counts: &EffectCounts<'_>,
        output: &wgpu::TextureView,
    ) -> Option<StaticPassReceipt> {
        let targets = &self.targets;
        let pipelines = &self.pipelines;
        let bloom = &targets.bloom_levels;
        match pass {
            FramePass::Shadow(index) => {
                return Some(self.encode_shadow(
                    encoder,
                    input,
                    frame,
                    index,
                    &counts.static_visibility,
                    counts.foliage_batches,
                ));
            }
            FramePass::DepthPrepass => {
                return Some(self.encode_depth_prepass(
                    encoder,
                    input,
                    frame,
                    &counts.static_visibility,
                ));
            }
            FramePass::Ssao => fullscreen_pass(
                encoder,
                "pp-ssao-pass",
                &targets.ssao_raw_view,
                &pipelines.ssao,
                &[&targets.depth_effect_bind_group],
            ),
            FramePass::SsaoBlur => fullscreen_pass(
                encoder,
                "pp-ssao-blur-pass",
                &targets.ssao_view,
                &pipelines.ssao_blur,
                &[&targets.ssao_blur_bind_group],
            ),
            FramePass::GodRays => fullscreen_pass(
                encoder,
                "pp-godrays-pass",
                &targets.godrays_view,
                &pipelines.godrays,
                &[&self.frame_bind_group, &targets.depth_input_bind_group],
            ),
            FramePass::Clouds => fullscreen_pass(
                encoder,
                "pp-clouds-pass",
                &targets.clouds_view,
                &pipelines.clouds,
                &[&self.frame_bind_group, &targets.clouds_bind_group],
            ),
            FramePass::Scene => {
                return Some(self.encode_scene(
                    encoder,
                    input,
                    frame,
                    &counts.static_visibility,
                    counts.foliage_batches,
                ));
            }
            FramePass::Effects => self.encode_effects(encoder, counts),
            FramePass::BloomPrefilter => fullscreen_pass(
                encoder,
                "pp-bloom-prefilter-pass",
                &bloom[0].view,
                &pipelines.bloom_prefilter,
                &[&targets.post_bind_group],
            ),
            FramePass::BloomDownsample(level) => fullscreen_pass(
                encoder,
                "pp-bloom-downsample-pass",
                &bloom[level].view,
                &pipelines.bloom_downsample,
                &[&bloom[level - 1].bind_group],
            ),
            FramePass::BloomUpsample(level) => self.encode_bloom_upsample(encoder, level),
            FramePass::Tonemap => fullscreen_pass(
                encoder,
                "pp-tonemap-pass",
                &targets.ldr_view,
                &pipelines.tonemap,
                &[&targets.post_bind_group, &self.grading_bind_group],
            ),
            FramePass::Fxaa => fullscreen_pass(
                encoder,
                "pp-fxaa-pass",
                output,
                &pipelines.fxaa,
                &[&targets.fxaa_bind_group],
            ),
        }
        None
    }

    /// Adds the next smaller bloom level on top of `level`.
    fn encode_bloom_upsample(&self, encoder: &mut wgpu::CommandEncoder, level: usize) {
        let levels = &self.targets.bloom_levels;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pp-bloom-upsample-pass"),
            color_attachments: &[color_attachment(&levels[level].view, wgpu::LoadOp::Load)],
            ..Default::default()
        });
        draw_fullscreen(
            &mut pass,
            &self.pipelines.bloom_upsample,
            &[&levels[level + 1].bind_group],
        );
    }

    fn encode_shadow(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        input: &SceneFrameInput<'_>,
        frame: &FrameView,
        index: usize,
        visibility: &StaticVisibility<'_>,
        foliage_batches: &[FoliageBatchDraw],
    ) -> StaticPassReceipt {
        let cascade = &frame.cascades[index];
        let volume = CullVolume::new(&(cascade.light_proj * cascade.light_view));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pp-shadow-cascade"),
            depth_stencil_attachment: depth_attachment(
                &self.shadow_layer_views[index],
                wgpu::LoadOp::Clear(1.0),
            ),
            ..Default::default()
        });
        pass.set_bind_group(0, &self.shadow_bind_groups[index], &[]);
        let meshes = MeshPass {
            input,
            volume: &volume,
            accept: |item| item.casts_shadow,
            visibility,
            visibility_bit: 1 << (index + 1),
            pipelines: [
                &self.pipelines.shadow_static,
                &self.pipelines.shadow_skinned,
            ],
            shaded: false,
        };
        let solid = self.draw_meshes(&mut pass, &meshes, SurfaceCoverage::Solid);
        let cutout = self.draw_meshes(&mut pass, &meshes, SurfaceCoverage::Cutout);
        if index < FOLIAGE_CASCADES {
            self.draw_foliage(
                &mut pass,
                input,
                foliage_batches,
                &self.pipelines.shadow_foliage,
                true,
            );
        }
        pass_receipt(solid, cutout)
    }

    fn encode_depth_prepass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        input: &SceneFrameInput<'_>,
        frame: &FrameView,
        visibility: &StaticVisibility<'_>,
    ) -> StaticPassReceipt {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pp-depth-prepass"),
            depth_stencil_attachment: depth_attachment(
                &self.targets.depth_view,
                wgpu::LoadOp::Clear(self.depth_mode.clear()),
            ),
            ..Default::default()
        });
        pass.set_bind_group(0, &self.prepass_bind_group, &[]);
        let meshes = MeshPass {
            input,
            volume: &CullVolume::new(&frame.cull_view_proj),
            accept: |_| true,
            visibility,
            visibility_bit: 1,
            pipelines: [
                &self.pipelines.prepass_static,
                &self.pipelines.prepass_skinned,
            ],
            shaded: false,
        };
        let solid = self.draw_meshes(&mut pass, &meshes, SurfaceCoverage::Solid);
        let cutout = self.draw_meshes(&mut pass, &meshes, SurfaceCoverage::Cutout);
        pass_receipt(solid, cutout)
    }

    fn encode_scene(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        input: &SceneFrameInput<'_>,
        frame: &FrameView,
        visibility: &StaticVisibility<'_>,
        foliage_batches: &[FoliageBatchDraw],
    ) -> StaticPassReceipt {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pp-hdr-scene-pass"),
            color_attachments: &[color_attachment(&self.targets.hdr_view, CLEAR)],
            depth_stencil_attachment: depth_attachment(
                &self.targets.depth_view,
                wgpu::LoadOp::Load,
            ),
            ..Default::default()
        });
        // The sky only survives where the prepass left the depth buffer cleared.
        draw_fullscreen(
            &mut pass,
            &self.pipelines.sky,
            &[&self.frame_bind_group, &self.targets.sky_bind_group],
        );

        let meshes = MeshPass {
            input,
            volume: &CullVolume::new(&frame.cull_view_proj),
            accept: |_| true,
            visibility,
            visibility_bit: 1,
            pipelines: [&self.pipelines.pbr_static, &self.pipelines.pbr_skinned],
            shaded: true,
        };
        let solid = self.draw_meshes(&mut pass, &meshes, SurfaceCoverage::Solid);
        self.draw_foliage(
            &mut pass,
            input,
            foliage_batches,
            &self.pipelines.foliage,
            false,
        );
        // Soft edges blend over everything solid behind them.
        let cutout = self.draw_meshes(&mut pass, &meshes, SurfaceCoverage::Cutout);
        self.draw_blended(&mut pass, &meshes);
        pass_receipt(solid, cutout)
    }

    /// Draws transparent effects over the opaque scene, sampling its depth to fade softly.
    fn encode_effects(&self, encoder: &mut wgpu::CommandEncoder, counts: &EffectCounts<'_>) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pp-effects-pass"),
            color_attachments: &[color_attachment(&self.targets.hdr_view, wgpu::LoadOp::Load)],
            // Leaving out depth operations makes the attachment read-only, so it can be sampled.
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.targets.depth_view,
                depth_ops: None,
                stencil_ops: None,
            }),
            ..Default::default()
        });
        if counts.god_rays {
            draw_fullscreen(
                &mut pass,
                &self.pipelines.godrays_composite,
                &[&self.targets.godrays_composite_bind_group],
            );
        }
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        pass.set_bind_group(1, &self.targets.depth_input_bind_group, &[]);

        pass.set_vertex_buffer(0, self.particle_instances.buffer.slice(..));
        if counts.alpha_particles > 0 {
            pass.set_pipeline(&self.pipelines.particle_alpha);
            pass.draw(0..6, 0..counts.alpha_particles);
        }
        if counts.particles > counts.alpha_particles {
            pass.set_pipeline(&self.pipelines.particle_additive);
            pass.draw(0..6, counts.alpha_particles..counts.particles);
        }
        if counts.ribbon_vertices > 0 {
            pass.set_pipeline(&self.pipelines.ribbon);
            pass.set_vertex_buffer(0, self.ribbon_vertices.buffer.slice(..));
            pass.draw(0..counts.ribbon_vertices, 0..1);
        }
        if counts.debug_vertices > 0 {
            pass.set_pipeline(&self.pipelines.debug_line);
            pass.set_vertex_buffer(0, self.debug_lines.buffer.slice(..));
            pass.draw(0..counts.debug_vertices, 0..1);
        }
    }

    /// Draws either the solid meshes or the cutouts of a frame.
    fn draw_meshes(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        meshes: &MeshPass<'_>,
        coverage: SurfaceCoverage,
    ) -> EncodedDraws {
        let cutout = coverage == SurfaceCoverage::Cutout;
        let [statics, skinned] = meshes.pipelines.map(|pipelines| {
            if cutout {
                &pipelines.cutout
            } else {
                &pipelines.solid
            }
        });
        let textured = meshes.shaded || cutout;
        pass.set_pipeline(statics);
        let counts = self.draw_static(pass, meshes, coverage, textured);
        if !meshes.input.skinned_draws.is_empty() {
            pass.set_pipeline(skinned);
            pass.set_bind_group(1, &self.bones_bind_group, &[]);
            self.draw_skinned(pass, meshes.input.skinned_draws, coverage, textured);
        }
        counts
    }

    /// Draws see-through meshes over everything solid, the farthest first.
    ///
    /// Meshes are sorted as wholes by their centers, for skinned ones that of the bind pose, so
    /// surfaces of one mesh or of meshes that pierce each other may blend in the wrong order.
    fn draw_blended(&self, pass: &mut wgpu::RenderPass<'_>, meshes: &MeshPass<'_>) {
        let input = meshes.input;
        let draw = |mesh, model: &Mat4, material_id, index| {
            let mesh: &GpuMesh = mesh;
            let SurfaceCoverage::Blended { two_sided } = self.coverage(mesh, material_id) else {
                return None;
            };
            let center = model.transform_point3(mesh.bounds_center);
            (mesh.index_count > 0).then(|| BlendedDraw {
                mesh,
                bindings: self.draw_bindings(mesh, material_id),
                indices: mesh.index_range(model),
                pipelines: &self.pipelines.blended_static,
                instances: &self.draw_instances.buffer,
                index,
                two_sided,
                distance: center.distance_squared(input.camera.position),
            })
        };
        let statics = (0_u32..).zip(input.draw_items).filter_map(|(index, item)| {
            let mesh = self.meshes.get(item.mesh.0)?;
            let visible = meshes.volume.contains_mesh(mesh, &item.model);
            draw(mesh, &item.model, item.material_id, index).filter(|_| visible)
        });
        let skinned = (0_u32..)
            .zip(input.skinned_draws)
            .filter_map(|(index, item)| {
                let mesh = self.skinned_meshes.get(item.mesh.0)?;
                Some(BlendedDraw {
                    pipelines: &self.pipelines.blended_skinned,
                    instances: &self.skinned_instances.buffer,
                    ..draw(mesh, &item.model, item.material_id, index)?
                })
            });
        let mut draws: Vec<_> = statics.chain(skinned).collect();
        draws.sort_by(|a, b| b.distance.total_cmp(&a.distance));
        for draw in draws {
            pass.set_bind_group(1, draw.bindings, &[]);
            pass.set_vertex_buffer(0, draw.mesh.vertex_buffer.slice(..));
            pass.set_vertex_buffer(1, draw.instances.slice(..));
            pass.set_index_buffer(draw.mesh.index_buffer.slice(..), draw.mesh.index_format);
            let sides = [
                draw.two_sided.then_some(&draw.pipelines.back),
                Some(&draw.pipelines.front),
            ];
            for pipeline in sides.into_iter().flatten() {
                pass.set_pipeline(pipeline);
                pass.draw_indexed(draw.indices.clone(), 0, draw.index..draw.index + 1);
            }
        }
    }

    /// Draws accepted items in view, merging runs that share a mesh into instanced draws.
    fn draw_static(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        meshes: &MeshPass<'_>,
        coverage: SurfaceCoverage,
        textured: bool,
    ) -> EncodedDraws {
        let items = meshes.input.draw_items;
        let visible = |index: usize| {
            let item = &items[index];
            self.meshes
                .get(item.mesh.0)
                .filter(|mesh| mesh.index_count > 0 && (meshes.accept)(item))
                .filter(|mesh| self.coverage(mesh, item.material_id) == coverage)
                .filter(|mesh| {
                    if self.static_batching && coverage == SurfaceCoverage::Solid {
                        if let Some(mask) = meshes.visibility.masks.get(index) {
                            mask & meshes.visibility_bit != 0
                        } else {
                            let count = &meshes.visibility.draw_affine_tests;
                            count.set(count.get() + 1);
                            meshes.volume.contains_affine_box(
                                mesh.bounds_min,
                                mesh.bounds_max,
                                &item.model,
                            )
                        }
                    } else {
                        meshes.volume.contains_mesh(mesh, &item.model)
                    }
                })
        };
        pass.set_vertex_buffer(1, self.draw_instances.buffer.slice(..));
        let mut counts = EncodedDraws::default();
        let mut start = 0;
        while start < items.len() {
            let Some(mesh) = visible(start) else {
                start += 1;
                continue;
            };
            let bindings = self.draw_bindings(mesh, items[start].material_id);
            let indices = mesh.index_range(&items[start].model);
            let mut end = start + 1;
            while end < items.len()
                && items[end].mesh == items[start].mesh
                && (!self.static_batching
                    || coverage != SurfaceCoverage::Solid
                    || items[end].material_id == items[start].material_id)
                && std::ptr::eq(self.draw_bindings(mesh, items[end].material_id), bindings)
                && mesh.index_range(&items[end].model) == indices
                && visible(end).is_some()
            {
                end += 1;
            }
            if textured {
                pass.set_bind_group(1, bindings, &[]);
            }
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.set_index_buffer(mesh.index_buffer.slice(..), mesh.index_format);
            pass.draw_indexed(indices, 0, start as u32..end as u32);
            counts.commands += 1;
            counts.instances += end - start;
            start = end;
        }
        counts
    }

    /// Draws skinned items; animated bounds are unknown here, so none are culled.
    fn draw_skinned(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        items: &[SkinnedDrawItem],
        coverage: SurfaceCoverage,
        textured: bool,
    ) {
        pass.set_vertex_buffer(1, self.skinned_instances.buffer.slice(..));
        for (index, item) in (0_u32..).zip(items) {
            if let Some(mesh) = self.skinned_meshes.get(item.mesh.0)
                && mesh.index_count > 0
                && self.coverage(mesh, item.material_id) == coverage
            {
                if textured {
                    pass.set_bind_group(1, self.draw_bindings(mesh, item.material_id), &[]);
                }
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                pass.set_index_buffer(mesh.index_buffer.slice(..), mesh.index_format);
                pass.draw_indexed(mesh.index_range(&item.model), 0, index..index + 1);
            }
        }
    }

    fn draw_foliage(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        input: &SceneFrameInput<'_>,
        batches: &[FoliageBatchDraw],
        pipeline: &wgpu::RenderPipeline,
        shadow: bool,
    ) {
        if (!shadow || self.foliage_casts_shadows)
            && let Some(mesh) = input.foliage_mesh.and_then(|id| self.meshes.get(id.0))
        {
            self.draw_foliage_rows(
                pass,
                mesh,
                &self.foliage_instances.buffer,
                self.foliage_instance_count,
                pipeline,
                shadow,
            );
        }
        for draw in batches {
            if shadow && !draw.casts_shadows {
                continue;
            }
            if let (Some(mesh), Some(batch)) =
                (self.meshes.get(draw.mesh.0), self.foliage_batch(draw.batch))
                && let Some(buffer) = batch.buffer.as_ref()
            {
                self.draw_foliage_rows(
                    pass,
                    mesh,
                    &buffer.buffer,
                    (batch.raw.len() / FOLIAGE_INSTANCE_FLOATS) as u32,
                    pipeline,
                    shadow,
                );
            }
        }
    }

    fn draw_foliage_rows(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        mesh: &GpuMesh,
        buffer: &wgpu::Buffer,
        instances: u32,
        pipeline: &wgpu::RenderPipeline,
        shadow: bool,
    ) {
        if instances == 0 || mesh.index_count == 0 {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        pass.set_vertex_buffer(1, buffer.slice(..));
        pass.set_index_buffer(mesh.index_buffer.slice(..), mesh.index_format);
        pass.draw_indexed(0..mesh.index_count, 0, 0..instances);
        let mut receipt = self.foliage_receipt.get();
        if shadow {
            receipt.shadow_draws += 1;
            receipt.shadow_instances += instances as usize;
        } else {
            receipt.scene_draws += 1;
            receipt.scene_instances += instances as usize;
        }
        self.foliage_receipt.set(receipt);
    }
    fn upload_uniforms(&self, input: &SceneFrameInput<'_>, frame: &FrameView) {
        let lighting = &input.lighting;
        let atm = &lighting.atmosphere;
        let light_count = input.point_lights.len().min(MAX_POINT_LIGHTS);
        let interactor_count = lighting.interactor_count.min(MAX_INTERACTORS) as f32;

        // Field order mirrors `FrameUniforms` in `frame_common.wgsl`.
        let mut w = UniformWriter::<FRAME_UNIFORM_FLOATS>::new();
        w.mat(&frame.view_proj);
        w.mat(&frame.view_proj.inverse());
        for cascade in &frame.cascades {
            w.mat(&(cascade.light_proj * cascade.light_view));
        }
        w.mat(&frame.view);
        w.mat(&frame.proj);
        w.mat(&frame.proj.inverse());
        w.vec(input.camera.position, lighting.time_sec);
        w.vec(frame.sun_dir, atm.sun_intensity);
        w.vec(atm.sun_color, atm.ambient_intensity);
        w.vec(atm.zenith_color, atm.fog_density);
        w.vec(atm.horizon_color, atm.fog_start);
        w.vec(atm.ground_color, atm.fog_end);
        w.vec(atm.fog_color, lighting.height_fog_falloff);
        for cascade in &frame.cascades {
            w.push(&[cascade.far]);
        }
        w.push(&[1.0 / SHADOW_MAP_SIZE as f32]);
        for cascade in &frame.cascades {
            w.push(&[cascade.ortho_extents.world_units_per_texel]);
        }
        w.push(&[0.0]);
        w.push(&[
            light_count as f32,
            interactor_count,
            self.settings.cloud_coverage.clamp(0.0, 1.0),
            flag(self.depth_mode == SceneDepthMode::ReverseInfinite),
        ]);
        w.push(&[
            flag(lighting.enable_ssao),
            flag(lighting.enable_god_rays),
            flag(lighting.enable_normal_maps),
            lighting.ssao_strength.clamp(0.0, 1.5),
        ]);
        w.push(&[
            self.width as f32,
            self.height as f32,
            lighting.god_ray_intensity.clamp(0.0, 2.0),
            input.camera.clip_planes().1,
        ]);
        w.vec(Vec3::from_array(frame.sun_screen), 0.0);
        w.push(lighting.interactors.as_flattened());
        for i in 0..MAX_POINT_LIGHTS {
            let raw = input.point_lights.get(i).map_or([0.0; 8], |light| {
                let (p, c) = (light.position, light.color);
                [
                    p.x,
                    p.y,
                    p.z,
                    light.radius,
                    c[0],
                    c[1],
                    c[2],
                    light.intensity,
                ]
            });
            w.push(&raw);
        }
        // Append to preserve every existing frame-uniform field offset.
        w.vec(RAYLEIGH, RAYLEIGH_SCALE_HEIGHT);
        w.push(&[
            MIE_SCATTERING,
            MIE_EXTINCTION,
            MIE_SCALE_HEIGHT,
            MIE_ANISOTROPY,
        ]);
        let aerial = self.aerial_perspective.map_or([0.0; 4], |settings| {
            let [rayleigh, aerosol] = settings.density_scales();
            [
                rayleigh,
                aerosol,
                settings.camera_altitude_m() as f32,
                settings.blend_weight(),
            ]
        });
        w.push(&aerial);
        w.vec(self.procedural_material_origin, 0.0);
        self.queue
            .write_buffer(&self.frame_uniforms, 0, bytemuck::cast_slice(&w.finish()));

        for (cascade, buffer) in frame.cascades.iter().zip(&self.shadow_uniforms) {
            let mut s = UniformWriter::<SHADOW_UNIFORM_FLOATS>::new();
            s.mat(&(cascade.light_proj * cascade.light_view));
            s.push(&[lighting.time_sec, interactor_count, 0.0, 0.0]);
            s.push(lighting.interactors.as_flattened());
            self.queue
                .write_buffer(buffer, 0, bytemuck::cast_slice(&s.finish()));
        }

        let grading = color_grading_params(lighting.color_grading);
        let mut p = UniformWriter::<POST_UNIFORM_FLOATS>::new();
        p.push(&[
            lighting.bloom_threshold.max(0.0),
            lighting.bloom_intensity.max(0.0),
            grading.vignette_strength,
            grading.chromatic_aberration,
            flag(!self.output_format.is_srgb()),
            flag(self.settings.antialiasing),
            0.0,
            0.0,
        ]);
        self.queue
            .write_buffer(&self.post_uniforms, 0, bytemuck::cast_slice(&p.finish()));
    }

    /// Atlas layer and shader flags of a draw.
    fn surface_params(&self, mesh: Option<&GpuMesh>, material_id: u32) -> (f32, f32) {
        let textured = mesh.is_some_and(|mesh| self.texture_set(mesh, material_id).is_some());
        let row = self.picked_material(material_id).map_or(0, |(_, row)| row);
        unpack_material_id(material_id, textured, row)
    }

    fn upload_draw_instances(
        &mut self,
        items: &[SceneDrawItem],
        optimized: bool,
    ) -> (usize, usize) {
        let mut raw = std::mem::take(&mut self.static_raw);
        raw.clear();
        raw.reserve(items.len() * DRAW_INSTANCE_FLOATS);
        for item in items {
            raw.extend_from_slice(&item.model.to_cols_array());
            raw.extend_from_slice(&item.tint);
            let emissive = item
                .emissive_override
                .map_or([0.0; 4], |em| [em[0], em[1], em[2], 1.0]);
            raw.extend_from_slice(&emissive);
            let mesh = self.meshes.get(item.mesh.0);
            let (layer, flags) = self.surface_params(mesh, item.material_id);
            // The static row's y component was unused. Skinned rows retain
            // their separate bone offset/count packing.
            let water = mesh.is_some_and(|mesh| {
                mesh.surface_mode == StaticSurfaceMode::OpaqueWater
                    && mesh.opaque_vertices
                    && item.tint[3] == 1.0
                    && layer == 0.0
                    && (flags as u32 & 3) == 0
                    && self.texture_set(mesh, item.material_id).is_none()
                    && self.shader_sources.is_builtin(SceneShader::PbrScene)
            });
            let biome_ground = mesh.is_some_and(|mesh| {
                mesh.biome_ground
                    && mesh.biome_profile_valid
                    && item.tint[3] == 1.0
                    && item.material_id == crate::MaterialAtlasId::MossEarth as u32
                    && self.texture_set(mesh, item.material_id).is_none()
                    && self.shader_sources.is_builtin(SceneShader::PbrScene)
            });
            raw.extend_from_slice(&[layer, flag(water), flag(biome_ground), flags]);
        }
        let bytes: &[u8] = bytemuck::cast_slice(&raw);
        let grow = bytes.len() > self.draw_instances.capacity_bytes;
        let result = if !optimized || grow {
            self.draw_instances.upload(&self.device, &self.queue, &raw);
            (bytes.len(), usize::from(!bytes.is_empty()))
        } else {
            let previous: &[u8] = bytemuck::cast_slice(&self.static_previous);
            let row_bytes = DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>();
            let mut written = 0;
            let mut calls = 0;
            let mut start = 0;
            let dirty = |index: usize| {
                let range = index * row_bytes..(index + 1) * row_bytes;
                previous.get(range.clone()) != Some(&bytes[range])
            };
            while start < items.len() {
                if !dirty(start) {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < items.len() && dirty(end) {
                    end += 1;
                }
                let range = start * row_bytes..end * row_bytes;
                self.queue.write_buffer(
                    &self.draw_instances.buffer,
                    range.start as u64,
                    &bytes[range.clone()],
                );
                written += range.len();
                calls += 1;
                start = end;
            }
            (written, calls)
        };
        if optimized {
            // Valid prefix only: after shrink/empty the next expansion is dirty.
            std::mem::swap(&mut raw, &mut self.static_previous);
        } else {
            self.static_previous.clear();
        }
        self.static_raw = raw;
        result
    }

    fn upload_skinned_instances(&mut self, items: &[SkinnedDrawItem]) {
        let mut raw = Vec::with_capacity(items.len() * DRAW_INSTANCE_FLOATS);
        for item in items {
            raw.extend_from_slice(&item.model.to_cols_array());
            raw.extend_from_slice(&item.color_tint);
            let boost = item.emissive_boost;
            raw.extend_from_slice(&[boost[0], boost[1], boost[2], 0.0]);
            let (layer, flags) =
                self.surface_params(self.skinned_meshes.get(item.mesh.0), item.material_id);
            raw.extend_from_slice(&[
                layer,
                item.bone_offset as f32,
                item.bone_count.max(1) as f32,
                flags,
            ]);
        }
        self.skinned_instances
            .upload(&self.device, &self.queue, &raw);
    }

    fn upload_bone_matrices(&mut self, mats: &[Mat4]) {
        if mats.is_empty() {
            return;
        }
        if mats.len() > self.bone_capacity {
            self.bone_capacity = mats.len().next_power_of_two().max(INITIAL_BONE_CAPACITY);
            self.bone_buffer = create_bone_buffer(&self.device, self.bone_capacity);
            self.bones_bind_group = bind_group(
                &self.device,
                "pp-bones-bg",
                &self.layouts.bones,
                &[self.bone_buffer.as_entire_binding()],
            );
            self.rebuild_material_bind_groups();
        }
        let raw: Vec<[f32; 16]> = mats.iter().map(Mat4::to_cols_array).collect();
        self.queue
            .write_buffer(&self.bone_buffer, 0, bytemuck::cast_slice(&raw));
    }

    /// Uploads alpha-blended particles followed by additive ones and returns the alpha count.
    fn upload_particles(&mut self, particles: &[ParticleGpu]) -> u32 {
        let mut raw = Vec::with_capacity(particles.len() * PARTICLE_INSTANCE_FLOATS);
        for additive in [false, true] {
            for p in particles.iter().filter(|p| p.additive == additive) {
                raw.extend_from_slice(&[
                    p.position.x,
                    p.position.y,
                    p.position.z,
                    p.size.max(0.01),
                ]);
                raw.extend_from_slice(&p.color);
                raw.extend_from_slice(&[flag(additive), p.softness.max(0.5), p.rotation, 0.0]);
            }
        }
        self.particle_instances
            .upload(&self.device, &self.queue, &raw);
        let alpha = particles.iter().filter(|p| !p.additive).count();
        u32::try_from(alpha).unwrap_or(u32::MAX)
    }

    /// Uploads whole ribbon triangles and returns the vertex count.
    fn upload_ribbon_vertices(&mut self, vertices: &[RibbonVertex]) -> u32 {
        let usable = vertices.len() - vertices.len() % 3;
        let mut raw = Vec::with_capacity(usable * RIBBON_VERTEX_FLOATS);
        for v in &vertices[..usable] {
            raw.extend_from_slice(&v.to_raw());
        }
        self.ribbon_vertices.upload(&self.device, &self.queue, &raw);
        u32::try_from(usable).unwrap_or(u32::MAX)
    }

    /// Uploads whole debug line segments and returns the vertex count.
    fn upload_debug_lines(&mut self, batch: Option<&DebugLineBatch>) -> u32 {
        let raw = batch
            .map(DebugLineBatch::packed_vertices)
            .unwrap_or_default();
        self.debug_lines.upload(&self.device, &self.queue, &raw);
        let count = raw.len() / DEBUG_LINE_FLOATS;
        u32::try_from(count - count % 2).unwrap_or(u32::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csm_blend_receivers_fit_both_maps() -> EngineResult<()> {
        let camera = super::super::RenderCamera {
            position: Vec3::ZERO,
            target: -Vec3::Z,
            fov_y_rad: 0.1,
            near: 0.2,
            far: 95.0,
            ..Default::default()
        };
        let mut input = SceneFrameInput {
            camera,
            ..Default::default()
        };
        input.lighting.atmosphere.sun_direction = Vec3::Y;
        let view = FrameView::new(&input, 1.0, SceneDepthMode::ForwardFinite)?;
        let mut min_margin = f32::INFINITY;
        for i in 0..2 {
            let d = view.cascades[i].far * 0.93;
            let p = Vec3::new(0.0, 0.0, -d);
            let c = &view.cascades[i + 1];
            let lp = c.light_proj
                * c.light_view
                * (p + Vec3::Y * (1.2 * c.ortho_extents.world_units_per_texel)).extend(1.0);
            let margin = (1.0 - lp.x.abs().max(lp.y.abs())) * 0.5 * SHADOW_MAP_SIZE as f32;
            println!(
                "CSM overlap {i}: receiver depth={d:.6} next margin={margin:.4} texels, next z={:.6}",
                lp.z
            );
            min_margin = min_margin.min(margin);
        }
        assert!(
            min_margin >= 3.0,
            "positive-weight receivers require the actual shader margin: {min_margin}"
        );
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn csm_blend_gpu_shadow_interior() -> EngineResult<()> {
        use crate::{MeshData, PbrVertex, RenderCamera, RenderSettings, SceneLightingParams};
        let (w, h) = (193, 193);
        let mut renderer = GpuSceneRenderer::new_headless(w, h)?;
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        renderer.set_static_batching(true);
        let mut plane = MeshData::new();
        let v = |x, z| {
            PbrVertex::new(
                [x, 0.0, z],
                [0.0, 1.0, 0.0],
                [0.5, 0.5, 0.5, 1.0],
                [x, z, 0.8, 0.0],
                [0.0; 3],
                1.0,
            )
        };
        plane.push_quad(
            v(-10.0, -100.0),
            v(-10.0, -1.0),
            v(10.0, -1.0),
            v(10.0, -100.0),
        );
        let floor = renderer.upload_mesh(&plane)?;
        let mut caster_mesh = MeshData::new();
        caster_mesh.push_quad(v(-5.0, -40.0), v(-5.0, -3.0), v(5.0, -3.0), v(5.0, -40.0));
        let roof = renderer.upload_mesh(&caster_mesh)?;
        let mut ground = SceneDrawItem::new(floor, Mat4::IDENTITY);
        ground.casts_shadow = false;
        let mut caster = SceneDrawItem::new(roof, Mat4::from_translation(Vec3::Y * 2.0));
        caster.casts_shadow = true;
        let camera = RenderCamera {
            position: Vec3::Y * 0.45,
            target: Vec3::new(0.0, 0.405, -1.0),
            fov_y_rad: 0.1,
            near: 0.2,
            far: 95.0,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            enable_ssao: false,
            enable_god_rays: false,
            bloom_intensity: 0.0,
            time_sec: 1.0,
            ..Default::default()
        };
        lighting.atmosphere.sun_direction = Vec3::Y;
        lighting.atmosphere.fog_density = 0.0;
        let source = SceneShader::PbrScene.builtin_source();
        let target = "return vec4<f32>(max(color, vec3<f32>(0.0)), in.color.a);";
        assert_eq!(source.matches(target).count(), 1);
        let diagnostic = source.replace(target, "return vec4<f32>(sun_vis, sample_cascade(in.world_pos, base_n, l_sun, 0), sample_cascade(in.world_pos, base_n, l_sun, 1), 1.0);");
        renderer.reload_shader(SceneShader::PbrScene, &diagnostic)?;
        let items = [ground, caster];
        let input = SceneFrameInput {
            camera,
            lighting,
            draw_items: &items,
            ..Default::default()
        };
        let frame = FrameView::new(&input, 1.0, SceneDepthMode::ForwardFinite)?;
        renderer.render_frame_to_rgba8(&input)?;
        let shadow = read_water_color_depth(&renderer)?;
        let open_input = SceneFrameInput {
            draw_items: &[ground],
            ..input
        };
        renderer.render_frame_to_rgba8(&open_input)?;
        let open = read_water_color_depth(&renderer)?;
        if let Some(dir) = std::env::var_os("PLAYPILOT_CSM_EVIDENCE_DIR") {
            // Direct raw visibility visualization, without the post pipeline.
            for (name, pixels) in [("narrow-shadow", &shadow), ("narrow-open", &open)] {
                let image: Vec<u8> = pixels
                    .iter()
                    .flat_map(|p| {
                        let gray = (p[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                        [gray, gray, gray, 255]
                    })
                    .collect();
                GpuSceneRenderer::save_rgba8_png(
                    std::path::Path::new(&dir).join(format!("{name}.png")),
                    w,
                    h,
                    &image,
                )?;
            }
        }
        let f = (camera.target - camera.position).normalize();
        let right = f.cross(Vec3::Y).normalize();
        let up = right.cross(f);
        let tan = (camera.fov_y_rad * 0.5).tan();
        let mut count = [0usize; 2];
        let mut max_visibility = [0.0f32; 2];
        let mut bad = [0usize; 2];
        let mut open_min = 1.0f32;
        for y in 0..h {
            for x in 0..w {
                let nx = 2.0 * (x as f32 + 0.5) / w as f32 - 1.0;
                let ny = 1.0 - 2.0 * (y as f32 + 0.5) / h as f32;
                let ray = f + (right * nx + up * ny) * tan;
                if ray.y >= 0.0 {
                    continue;
                }
                let d = -camera.position.y / ray.y;
                let point = camera.position + ray * d;
                // Ray-to-sun lands well inside the known overhead opaque
                // caster footprint; keep away from rasterized boundary taps.
                if point.x.abs() >= 4.0 || point.z >= -4.0 || point.z <= -39.0 {
                    continue;
                }
                let idx = (y * w + x) as usize;
                if shadow[idx][3] >= 1.0 || open[idx][3] >= 1.0 {
                    continue;
                }
                for i in 0..2 {
                    let far = frame.cascades[i].far;
                    if d > 0.91 * far && d < 0.99 * far {
                        count[i] += 1;
                        max_visibility[i] = max_visibility[i].max(shadow[idx][0]);
                        bad[i] += usize::from(shadow[idx][0] > 0.02);
                        open_min = open_min.min(open[idx][0]);
                    }
                }
            }
        }
        println!(
            "CSM GPU interior: counts={count:?} false-light={bad:?} max-vis={max_visibility:?} no-caster min={open_min}"
        );
        assert!(
            count.iter().all(|&n| n > 100),
            "independent overlap receiver oracle must cover both bands"
        );
        assert!(open_min > 0.99, "no-caster receiver control");
        assert_eq!(
            bad,
            [0, 0],
            "opaque interior must not become light in either blend band"
        );
        renderer.release_mesh(floor)?;
        renderer.release_mesh(roof)?;
        assert_eq!(
            renderer.resource_usage(),
            crate::GpuResourceUsage::default()
        );
        Ok(())
    }

    #[test]
    fn csm_blend_frustum_grid_covers_bias_and_preserves_logical_splits() -> EngineResult<()> {
        use pp_base::DVec3;
        let mut points = 0usize;
        let mut min_margin = f64::INFINITY;
        let mut depth_range = [f64::INFINITY, f64::NEG_INFINITY];
        let mut texel_increase = [0.0f32; 3];
        let mut retained_depth = true;
        for (fov, aspect) in [(0.1, 1.0), (0.91, 16.0 / 9.0), (0.91, 0.6), (2.4, 2.5)] {
            for (eye, direction) in [
                (Vec3::ZERO, -Vec3::Z),
                (
                    Vec3::new(12.003, 3.7, -19.002),
                    Vec3::new(0.23, -0.34, -1.0),
                ),
                (Vec3::new(-512.0, 21.0, 512.0), Vec3::new(-0.41, 0.18, -1.0)),
            ] {
                for light in [Vec3::Y, -Vec3::Y, Vec3::new(0.35, 0.65, -0.45).normalize()] {
                    for (near, far) in [(0.2, 95.0), (0.25, 42.0)] {
                        let camera = super::super::RenderCamera {
                            position: eye,
                            target: eye + direction,
                            fov_y_rad: fov,
                            near,
                            far,
                            ..Default::default()
                        };
                        let mut input = SceneFrameInput {
                            camera,
                            ..Default::default()
                        };
                        input.lighting.atmosphere.sun_direction = light;
                        let frame =
                            FrameView::new(&input, aspect, SceneDepthMode::ReverseInfinite)?;
                        let nominal = crate::compute_csm_splits(
                            &CsmConfig {
                                cascades: 3,
                                near,
                                max_far: far,
                                split_lambda: SHADOW_SPLIT_LAMBDA,
                                shadow_map_size: SHADOW_MAP_SIZE,
                            },
                            fov,
                            aspect,
                            camera.view_matrix().inverse(),
                            light,
                        )?;
                        let f = (camera.target - camera.position).as_dvec3().normalize();
                        let right = f.cross(DVec3::Y).normalize();
                        let up = right.cross(f);
                        let tan = (f64::from(fov) * 0.5).tan();
                        for (i, (c, old)) in frame.cascades.iter().zip(&nominal).enumerate() {
                            assert_eq!((c.near, c.far), (old.near, old.far));
                            texel_increase[i] = texel_increase[i].max(
                                c.ortho_extents.world_units_per_texel
                                    / old.ortho_extents.world_units_per_texel
                                    - 1.0,
                            );
                            retained_depth &= c.ortho_extents.min.z <= old.ortho_extents.min.z
                                && c.ortho_extents.max.z >= old.ortho_extents.max.z;
                            let start = if i == 0 {
                                near
                            } else {
                                (0.90 * frame.cascades[i - 1].far).max(near)
                            };
                            let vp = (c.light_proj * c.light_view).to_cols_array().map(f64::from);
                            let l = light.as_dvec3();
                            let t = f64::from(c.ortho_extents.world_units_per_texel);
                            for j in 0..=8 {
                                let d = f64::from(start)
                                    + f64::from(c.far - start) * f64::from(j) / 8.0;
                                for a in [-1.0, -0.5, 0.0, 0.5, 1.0] {
                                    for b in [-1.0, -0.5, 0.0, 0.5, 1.0] {
                                        let p = eye.as_dvec3()
                                            + (f + (right * a * f64::from(aspect) + up * b) * tan)
                                                * d;
                                        for n in [
                                            DVec3::Y,
                                            DVec3::X,
                                            -DVec3::Z,
                                            DVec3::new(0.4, 0.1, 0.8).normalize(),
                                        ] {
                                            let ndl = n.dot(l).clamp(0.0, 1.0);
                                            let q = p
                                                + n * (2.6 * t * (1.0 - ndl * ndl).sqrt())
                                                + l * (1.2 * t);
                                            let clip = |k: usize| {
                                                vp[k] * q.x
                                                    + vp[k + 4] * q.y
                                                    + vp[k + 8] * q.z
                                                    + vp[k + 12]
                                            };
                                            let margin = (1.0 - clip(0).abs().max(clip(1).abs()))
                                                * 0.5
                                                * f64::from(SHADOW_MAP_SIZE);
                                            min_margin = min_margin.min(margin);
                                            let z = clip(2);
                                            depth_range[0] = depth_range[0].min(z);
                                            depth_range[1] = depth_range[1].max(z);
                                            points += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        println!(
            "CSM grid {points} samples min-margin={min_margin:.6} texels depth={depth_range:?}, max texel expansion={texel_increase:?}, old caster-z retained={retained_depth}"
        );
        assert!(min_margin >= 3.0 && depth_range[0] >= 0.0 && depth_range[1] <= 1.0);
        assert!(
            retained_depth,
            "sampled configurations retain old light-depth caster bounds"
        );
        // Preserve the generic public partition even for tiny caller-owned maps.
        let generic = crate::compute_csm_splits(
            &CsmConfig {
                shadow_map_size: 1,
                ..Default::default()
            },
            0.7,
            1.0,
            Mat4::IDENTITY,
            Vec3::Y,
        )?;
        assert_eq!(generic.len(), 4);
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn csm_blend_normal_fov_rebase_and_last_fade() -> EngineResult<()> {
        use crate::{MeshData, PbrVertex, RenderCamera, RenderSettings, SceneLightingParams};
        let (w, h) = (193, 193);
        let mut renderer = GpuSceneRenderer::new_headless(w, h)?;
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        renderer.set_static_batching(true);
        let mesh = |half: f32, near: f32, far: f32| {
            let v = |x, z| {
                PbrVertex::new(
                    [x, 0.0, z],
                    [0.0, 1.0, 0.0],
                    [0.5, 0.5, 0.5, 1.0],
                    [x, z, 0.8, 0.0],
                    [0.0; 3],
                    1.0,
                )
            };
            let mut m = MeshData::new();
            m.push_quad(
                v(-half, -far),
                v(-half, -near),
                v(half, -near),
                v(half, -far),
            );
            m
        };
        let floor = renderer.upload_mesh(&mesh(100.0, 0.2, 110.0))?;
        let roof = renderer.upload_mesh(&mesh(80.0, 0.2, 110.0))?;
        let eye = Vec3::Y * 4.0;
        let angle = 0.48f32;
        let f = Vec3::new(0.0, -angle.sin(), -angle.cos());
        let camera = RenderCamera {
            position: eye,
            target: eye + f,
            fov_y_rad: 52.0_f32.to_radians(),
            near: 0.2,
            far: 100.0,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            enable_ssao: false,
            enable_god_rays: false,
            bloom_intensity: 0.0,
            time_sec: 1.0,
            ..Default::default()
        };
        lighting.atmosphere.sun_direction = Vec3::Y;
        lighting.atmosphere.fog_density = 0.0;
        let source = SceneShader::PbrScene.builtin_source();
        let target = "return vec4<f32>(max(color, vec3<f32>(0.0)), in.color.a);";
        assert_eq!(source.matches(target).count(), 1);
        let diagnostic = source.replace(target, "return vec4<f32>(vec3<f32>(sun_vis), 1.0);");
        renderer.reload_shader(SceneShader::PbrScene, &diagnostic)?;
        let original = SceneFrameInput {
            camera,
            lighting,
            ..Default::default()
        };
        let frame = FrameView::new(&original, 1.0, SceneDepthMode::ForwardFinite)?;
        let right = f.cross(Vec3::Y).normalize();
        let up = right.cross(f);
        let tan = (camera.fov_y_rad * 0.5).tan();
        let mut oracle = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let nx = 2.0 * (x as f32 + 0.5) / w as f32 - 1.0;
                let ny = 1.0 - 2.0 * (y as f32 + 0.5) / h as f32;
                let ray = f + (right * nx + up * ny) * tan;
                if ray.y >= 0.0 {
                    continue;
                }
                let d = -eye.y / ray.y;
                let p = eye + ray * d;
                if p.x.abs() >= 78.0 || p.z >= -2.0 || p.z <= -108.0 || d >= 99.0 {
                    continue;
                }
                for (i, c) in frame.cascades.iter().enumerate() {
                    if d > 0.91 * c.far && d < 0.99 * c.far {
                        let s = ((d - 0.90 * c.far) / (0.10 * c.far)).clamp(0.0, 1.0);
                        let expected = if i == 2 { s * s * (3.0 - 2.0 * s) } else { 0.0 };
                        oracle.push(((y * w + x) as usize, i, expected));
                    }
                }
            }
        }
        let mut counts = [0usize; 3];
        for &(_, i, _) in &oracle {
            counts[i] += 1;
        }
        assert!(
            counts.iter().all(|&n| n > 0),
            "normal-FOV oracle must cover both blends and final fade"
        );
        let mut baseline: Vec<f32> = Vec::new();
        for (mode, shift) in [
            (SceneDepthMode::ForwardFinite, Vec3::ZERO),
            (SceneDepthMode::ReverseInfinite, Vec3::ZERO),
            (
                SceneDepthMode::ReverseInfinite,
                Vec3::new(512.0, 0.0, -512.0),
            ),
        ] {
            renderer.set_depth_mode(mode);
            let mut ground = SceneDrawItem::new(floor, Mat4::from_translation(shift));
            ground.casts_shadow = false;
            let mut caster =
                SceneDrawItem::new(roof, Mat4::from_translation(shift + Vec3::Y * 6.0));
            caster.casts_shadow = true;
            let camera = RenderCamera {
                position: camera.position + shift,
                target: camera.target + shift,
                ..camera
            };
            let items = [ground, caster];
            let input = SceneFrameInput {
                camera,
                lighting,
                draw_items: &items,
                ..Default::default()
            };
            let image = renderer.render_frame_to_rgba8(&input)?;
            let raw = read_water_color_depth(&renderer)?;
            let receipt = renderer.static_frame_receipt();
            assert_eq!(
                receipt.scene.solid_instances, 1,
                "roof is above the camera frustum"
            );
            assert!(
                receipt.shadows.iter().all(|p| p.solid_instances == 1),
                "off-camera roof must cast into every cascade"
            );
            let mut max = [0.0f32; 3];
            let mut delta = 0.0f32;
            for &(idx, i, expected) in &oracle {
                assert!(
                    if mode == SceneDepthMode::ForwardFinite {
                        raw[idx][3] < 1.0
                    } else {
                        raw[idx][3] > 0.0
                    },
                    "oracle receiver missing"
                );
                max[i] = max[i].max((raw[idx][0] - expected).abs());
                if !baseline.is_empty() {
                    delta = delta.max((raw[idx][0] - baseline[idx]).abs());
                }
            }
            println!(
                "CSM normal FOV {mode:?} shift={shift:?}: counts={counts:?}, errors={max:?}, baseline visibility delta={delta:.8}, scene={:?}, shadows={:?}",
                receipt.scene, receipt.shadows
            );
            assert!(
                max[0] < 0.02 && max[1] < 0.02 && max[2] < 0.02,
                "actual shader must retain both shadows and intentional final fade"
            );
            if baseline.is_empty() {
                baseline = raw.iter().map(|p| p[0]).collect();
            }
            if let Some(dir) = std::env::var_os("PLAYPILOT_CSM_EVIDENCE_DIR") {
                let name = if shift != Vec3::ZERO {
                    "normal-rebased"
                } else if mode == SceneDepthMode::ForwardFinite {
                    "normal-forward"
                } else {
                    "normal-reverse"
                };
                GpuSceneRenderer::save_rgba8_png(
                    std::path::Path::new(&dir).join(format!("{name}.png")),
                    w,
                    h,
                    &image,
                )?;
            }
        }
        renderer.release_mesh(floor)?;
        renderer.release_mesh(roof)?;
        assert_eq!(
            renderer.resource_usage(),
            crate::GpuResourceUsage::default()
        );
        Ok(())
    }

    #[test]
    fn reverse_infinite_projects_near_to_one_and_retains_finite_world_culling() -> EngineResult<()>
    {
        let camera = super::super::RenderCamera {
            position: Vec3::ZERO,
            target: -Vec3::Z,
            near: 0.2,
            far: 18_500.0,
            ..Default::default()
        };
        let input = SceneFrameInput {
            camera,
            ..Default::default()
        };
        let forward = FrameView::new(&input, 1.5, SceneDepthMode::ForwardFinite)?;
        let reverse = FrameView::new(&input, 1.5, SceneDepthMode::ReverseInfinite)?;
        let mut previous = 2.0;
        for distance in [0.2, 1.0, 100.0, 18_000.0, 18_500.0, 1.0e8] {
            let clip = reverse.proj * Vec4::new(0.0, 0.0, -distance, 1.0);
            let depth = clip.z / clip.w;
            assert!((depth - camera.near / distance).abs() <= depth * 1e-6);
            assert!(depth > 0.0 && depth < previous);
            previous = depth;
        }
        assert_eq!(forward.proj, camera.proj_matrix(1.5));
        assert_eq!(forward.cull_view_proj, reverse.cull_view_proj);
        let volume = CullVolume::new(&reverse.cull_view_proj);
        assert!(volume.contains_sphere(Vec3::new(0.0, 0.0, -18_000.0), 1.0));
        assert!(!volume.contains_sphere(Vec3::new(0.0, 0.0, -20_000.0), 1.0));
        for (a, b) in forward.cascades.iter().zip(&reverse.cascades) {
            assert_eq!(a.light_proj, b.light_proj);
            assert_eq!(a.light_view, b.light_view);
            assert_eq!((a.near, a.far), (b.near, b.far));
        }
        Ok(())
    }

    #[test]
    fn aerial_perspective_validates_absolute_altitude_and_density() -> EngineResult<()> {
        use crate::AerialPerspective;
        let settings = AerialPerspective::new(-25.0, 0.0, 64.0)?;
        assert_eq!(settings.camera_altitude_m(), -25.0);
        assert_eq!(settings.density_scales(), [0.0, 64.0]);
        for (height, r, m) in [
            (f64::NAN, 1.0, 1.0),
            (1e7, 1.0, 1.0),
            (0.0, -1.0, 1.0),
            (0.0, 1.0, 65.0),
            (0.0, 1.0, f32::INFINITY),
        ] {
            assert!(AerialPerspective::new(height, r, m).is_err());
        }
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    const AERIAL_RAYS: [Vec3; 9] = [
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, -0.2),
        Vec3::new(0.0, 0.0, -1000.0),
        Vec3::new(0.0, 0.0, -18000.0),
        Vec3::new(0.0, 0.0, -18500.0),
        Vec3::new(16000.0, 6000.0, 0.0),
        Vec3::new(16000.0, -6000.0, 0.0),
        Vec3::new(0.0, 1000.0, 0.0),
        Vec3::new(18000.0, 0.0, 0.0),
    ];

    // The diagnostic runs the actual packed WGSL transfer rather than a second
    // GPU implementation. The independent CPU oracle below integrates f64 samples.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    fn read_aerial_diagnostic(renderer: &GpuSceneRenderer) -> EngineResult<[[f32; 4]; 21]> {
        use std::sync::mpsc;
        let device = &renderer.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("aerial-diagnostic"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../shaders/frame_common.wgsl"),
                    include_str!("../shaders/aerial_perspective.wgsl"),
                    r#"
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> result: array<vec4<f32>,21>;
@compute @workgroup_size(1) fn main() {
    let rays = array<vec3<f32>,9>(
        vec3<f32>(0.0), vec3<f32>(0.0,0.0,-0.2),vec3<f32>(0.0,0.0,-1000.0),
        vec3<f32>(0.0,0.0,-18000.0),vec3<f32>(0.0,0.0,-18500.0),
        vec3<f32>(16000.0,6000.0,0.0),vec3<f32>(16000.0,-6000.0,0.0),
        vec3<f32>(0.0,1000.0,0.0),vec3<f32>(18000.0,0.0,0.0));
    for (var i=0u; i<9u; i=i+1u) {
        let a = aerial_transfer(frame.camera_pos_time.xyz + rays[i]);
        result[i*2u] = vec4<f32>(a.transmittance,1.0);
        result[i*2u+1u] = vec4<f32>(a.inscatter,1.0);
    }
    let center = vec2<i32>(textureDimensions(hdr))/2;
    result[18] = textureLoad(hdr,center-vec2<i32>(8,0),0);
    result[19] = textureLoad(hdr,center+vec2<i32>(8,0),0);
    result[20] = textureLoad(hdr,center,0);
}
"#
                )
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("aerial-diagnostic"),
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        const SIZE: u64 = 21 * 16;
        let storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aerial-diagnostic-storage"),
            size: SIZE,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aerial-diagnostic-readback"),
            size: SIZE,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("aerial-diagnostic-bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: renderer.frame_uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&renderer.targets.hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: storage.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, SIZE);
        renderer.queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let values = *bytemuck::from_bytes::<[[f32; 4]; 21]>(&mapped);
        drop(mapped);
        readback.unmap();
        Ok(values)
    }

    // Independent numerical midpoint integration, using literal reference
    // sea-level coefficients and f64, then the explicitly path-averaged source.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    fn reference_aerial(
        ray: Vec3,
        altitude: f64,
        scales: [f32; 2],
        atm: crate::AtmosphereParams,
    ) -> ([f64; 3], [f64; 3]) {
        let distance = ray.as_dvec3().length();
        if distance == 0.0 {
            return ([1.0; 3], [0.0; 3]);
        }
        let samples = 8192;
        let ds = distance / f64::from(samples);
        let mut r = 0.0;
        let mut m = 0.0;
        for i in 0..samples {
            let h =
                (altitude + f64::from(ray.y) * (f64::from(i) + 0.5) / f64::from(samples)).max(0.0);
            r += (-h / 8000.0).exp() * ds;
            m += (-h / 1200.0).exp() * ds;
        }
        let mu = ray
            .as_dvec3()
            .normalize()
            .dot(atm.sun_direction.as_dvec3().normalize())
            .clamp(-1.0, 1.0);
        let pr = 3.0 * (1.0 + mu * mu) / (16.0 * std::f64::consts::PI);
        let g = 0.8_f64;
        let pm =
            (1.0 - g * g) / (4.0 * std::f64::consts::PI * (1.0 + g * g - 2.0 * g * mu).powf(1.5));
        let m_ext = m * 4.44e-6 * f64::from(scales[1]);
        let m_s = m * 3.996e-6 * f64::from(scales[1]);
        let beta = [5.802e-6, 13.558e-6, 33.1e-6];
        let mut t = [0.0; 3];
        let mut l = [0.0; 3];
        for ch in 0..3 {
            let r_tau = r * beta[ch] * f64::from(scales[0]);
            let tau = r_tau + m_ext;
            t[ch] = (-tau).exp();
            let source = f64::from(atm.sun_color[ch])
                * f64::from(atm.sun_intensity)
                * (r_tau * pr + m_s * pm)
                + 0.5 * f64::from(atm.zenith_color[ch] + atm.horizon_color[ch]) * (r_tau + m_s);
            l[ch] = if tau == 0.0 {
                0.0
            } else {
                source * (-(-tau).exp_m1()) / tau
            };
        }
        (t, l)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn aerial_gpu_matches_independent_columns_and_preserves_absolute_altitude() -> EngineResult<()>
    {
        use super::super::{RenderCamera, RenderSettings, SceneLightingParams};
        use crate::{AerialPerspective, AtmosphereParams, EnvironmentMood};
        let mut renderer = GpuSceneRenderer::new_headless(97, 65)?;
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        let mut atm = AtmosphereParams::from_mood(EnvironmentMood::Noon);
        // Near-horizontal effective key, including a forward-scattering ray.
        atm.sun_direction = Vec3::new(1.0, 0.01, 0.0).normalize();
        atm.sun_color = Vec3::new(1.0, 0.75, 0.45);
        atm.sun_intensity = 2.0;
        let camera = RenderCamera {
            position: Vec3::ZERO,
            target: -Vec3::Z,
            near: 0.2,
            far: 18_500.0,
            ..Default::default()
        };
        let lighting = SceneLightingParams {
            atmosphere: atm,
            enable_ssao: false,
            enable_god_rays: false,
            bloom_intensity: 0.0,
            ..Default::default()
        };
        let base = SceneFrameInput {
            camera,
            lighting,
            ..Default::default()
        };
        let mut max_t = 0.0_f64;
        let mut max_l = 0.0_f64;
        let mut sea_level = [[0.0; 4]; 21];
        for (height, scales) in [
            (0.0, [1.0, 1.0]),
            (433.0, [1.0, 1.0]),
            (-120.0, [1.0, 1.0]),
            (15000.0, [1.0, 1.0]),
            (0.0, [0.0, 0.0]),
            (0.0, [8.0, 4.0]),
        ] {
            renderer.set_aerial_perspective(Some(AerialPerspective::new(
                height, scales[0], scales[1],
            )?));
            renderer.render_frame_to_rgba8(&base)?;
            let actual = read_aerial_diagnostic(&renderer)?;
            for (i, ray) in AERIAL_RAYS.into_iter().enumerate() {
                let (t, l) = reference_aerial(ray, height, scales, atm);
                for ch in 0..3 {
                    let gt = f64::from(actual[i * 2][ch]);
                    let gl = f64::from(actual[i * 2 + 1][ch]);
                    max_t = max_t.max((gt - t[ch]).abs());
                    max_l = max_l.max((gl - l[ch]).abs());
                    assert!(
                        gt.is_finite() && (0.0..=1.0).contains(&gt) && (gt - t[ch]).abs() < 1e-5,
                        "T height={height} scales={scales:?} ray={ray:?} ch={ch} actual={gt} reference={}",
                        t[ch]
                    );
                    assert!(
                        gl.is_finite() && gl >= 0.0 && (gl - l[ch]).abs() < 2e-4,
                        "L height={height} scales={scales:?} ray={ray:?} ch={ch} actual={gl} reference={}",
                        l[ch]
                    );
                    if i == 0 || scales == [0.0, 0.0] {
                        assert_eq!((gt, gl), (1.0, 0.0));
                    }
                }
            }
            if height == 0.0 && scales == [1.0, 1.0] {
                sea_level = actual;
            }
        }
        // Analytical homogeneous sea level values independently calculated.
        for (ch, expected) in [0.8273917467, 0.7167967151, 0.4993290409]
            .into_iter()
            .enumerate()
        {
            assert!((f64::from(sea_level[8][ch]) - expected).abs() < 2e-6);
            assert!(
                sea_level[2][ch] >= sea_level[4][ch]
                    && sea_level[4][ch] >= sea_level[6][ch]
                    && sea_level[6][ch] >= sea_level[8][ch]
            );
        }
        assert!(sea_level[8][0] > sea_level[8][1] && sea_level[8][1] > sea_level[8][2]);
        // Rebased local coordinates, same canonical altitude, same ray transfer.
        renderer.set_aerial_perspective(Some(AerialPerspective::earth_like(433.0)?));
        renderer.render_frame_to_rgba8(&base)?;
        let original = read_aerial_diagnostic(&renderer)?;
        let offset = Vec3::new(512.0, -256.0, 1024.0);
        renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera: RenderCamera {
                position: offset,
                target: offset - Vec3::Z,
                ..camera
            },
            ..base
        })?;
        let shifted = read_aerial_diagnostic(&renderer)?;
        for i in 0..18 {
            for ch in 0..3 {
                assert!((original[i][ch] - shifted[i][ch]).abs() < 2e-6);
            }
        }
        eprintln!(
            "aerial GPU independent oracle max abs T={max_t:.8} L={max_l:.8}; sea level near={:?} 1km={:?} 18km={:?} 18.5km={:?}; origin invariant",
            sea_level[2], sea_level[4], sea_level[6], sea_level[8]
        );
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn aerial_gpu_surface_contrast_and_additive_effects_are_attenuated() -> EngineResult<()> {
        use super::super::{RenderCamera, RenderSettings, SceneLightingParams};
        use crate::{AerialPerspective, GpuResourceUsage, MeshData, PbrVertex};
        let mut renderer = GpuSceneRenderer::new_headless(97, 65)?;
        assert_eq!(renderer.aerial_perspective(), None);
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        let camera = RenderCamera {
            position: Vec3::ZERO,
            target: -Vec3::Z,
            near: 0.2,
            far: 18_500.0,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            color_grading: crate::ColorGradingPreset::Neutral,
            bloom_intensity: 0.0,
            enable_ssao: false,
            enable_god_rays: false,
            ..Default::default()
        };
        lighting.atmosphere.fog_density = 0.0;
        lighting.atmosphere.sun_intensity = 0.0;
        lighting.atmosphere.ambient_intensity = 0.0;
        let base = SceneFrameInput {
            camera,
            lighting,
            ..Default::default()
        };
        let vertex = |x, y| {
            PbrVertex::new(
                [x, y, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0; 3],
                1.0,
            )
        };
        let mut plane = MeshData::new();
        plane.push_quad(
            vertex(-1.0, -1.0),
            vertex(1.0, -1.0),
            vertex(1.0, 1.0),
            vertex(-1.0, 1.0),
        );
        let mesh = renderer.upload_mesh(&plane)?;
        let item = |d: f32, x: f32, e: f32| {
            let mut draw = SceneDrawItem::new(
                mesh,
                Mat4::from_scale_rotation_translation(
                    Vec3::new(d * 0.08, d * 0.20, 1.0),
                    pp_base::Quat::IDENTITY,
                    Vec3::new(x * d * 0.08, 0.0, -d),
                ),
            );
            draw.emissive_override = Some([e; 3]);
            draw.casts_shadow = false;
            draw
        };
        for mode in [
            SceneDepthMode::ForwardFinite,
            SceneDepthMode::ReverseInfinite,
        ] {
            renderer.set_depth_mode(mode);
            let mut contrasts = Vec::new();
            for distance in [1.0, 1000.0, 18000.0] {
                let items = [item(distance, -1.0, 0.0), item(distance, 1.0, 1.0)];
                let input = SceneFrameInput {
                    draw_items: &items,
                    ..base.clone()
                };
                renderer.set_aerial_perspective(None);
                let off = renderer.render_frame_to_rgba8(&input)?;
                let raw_off = read_aerial_diagnostic(&renderer)?;
                renderer.set_aerial_perspective(Some(AerialPerspective::earth_like(0.0)?));
                renderer.render_frame_to_rgba8(&input)?;
                let raw_on = read_aerial_diagnostic(&renderer)?;
                let ratios = std::array::from_fn::<_, 3, _>(|ch| {
                    let original = raw_off[19][ch] - raw_off[18][ch];
                    assert!(
                        original > 0.5,
                        "bad emissive fixture: {:?}",
                        &raw_off[18..20]
                    );
                    (raw_on[19][ch] - raw_on[18][ch]) / original
                });
                let (expect, _) = reference_aerial(
                    Vec3::new(0.0, 0.0, -distance),
                    0.0,
                    [1.0, 1.0],
                    lighting.atmosphere,
                );
                for ch in 0..3 {
                    assert!(
                        (f64::from(ratios[ch]) - expect[ch]).abs() < 0.025,
                        "mode={mode:?} distance={distance} ratios={ratios:?} expected={expect:?}"
                    );
                }
                contrasts.push(ratios);
                renderer.set_aerial_perspective(None);
                assert_eq!(renderer.render_frame_to_rgba8(&input)?, off);
            }
            for ((near, middle), far) in contrasts[0].iter().zip(&contrasts[1]).zip(&contrasts[2]) {
                assert!(near > middle && middle > far);
            }
            assert!(contrasts[2][0] > contrasts[2][1] && contrasts[2][1] > contrasts[2][2]);
            eprintln!("aerial real HDR contrast {mode:?}: {contrasts:?}; off switchback exact");
        }
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        let sky = renderer.render_frame_to_rgba8(&base)?;
        let sky_raw = read_aerial_diagnostic(&renderer)?;
        let d = 18000.0;
        let particle = ParticleGpu {
            position: Vec3::new(0.0, 0.0, -d),
            size: d * 0.15,
            color: [1.0; 4],
            additive: true,
            softness: 1.0,
            rotation: 0.0,
        };
        let particles = [particle];
        let input = SceneFrameInput {
            particles: &particles,
            ..base.clone()
        };
        renderer.render_frame_to_rgba8(&input)?;
        let off = read_aerial_diagnostic(&renderer)?;
        renderer.set_aerial_perspective(Some(AerialPerspective::earth_like(0.0)?));
        assert_eq!(renderer.render_frame_to_rgba8(&base)?, sky);
        renderer.render_frame_to_rgba8(&input)?;
        let on = read_aerial_diagnostic(&renderer)?;
        let ratios = std::array::from_fn::<_, 3, _>(|ch| {
            let untreated = off[20][ch] - sky_raw[20][ch];
            assert!(untreated > 0.2);
            (on[20][ch] - sky_raw[20][ch]) / untreated
        });
        let (expected, _) = reference_aerial(
            Vec3::new(0.0, 0.0, -d),
            0.0,
            [1.0, 1.0],
            lighting.atmosphere,
        );
        for ch in 0..3 {
            assert!(
                (f64::from(ratios[ch]) - expected[ch]).abs() < 0.02,
                "particle T={ratios:?}, expected={expected:?}"
            );
        }
        eprintln!("aerial additive particle HDR delta ratio {ratios:?}; sky unchanged");

        // Ribbon's hot emissive core is attenuated as well as its colored body.
        // Put the center pixel at v=.84, with every corner close to the same ray distance.
        let ribbon_vertex = |x, y, v| RibbonVertex {
            pos: [x * d * 0.10, y * d * 0.10, -d],
            uv: [0.5, v],
            color: [1.0; 4],
        };
        let a = ribbon_vertex(-1.0, -1.0, 0.68);
        let b = ribbon_vertex(1.0, -1.0, 0.68);
        let c = ribbon_vertex(1.0, 1.0, 1.0);
        let e = ribbon_vertex(-1.0, 1.0, 1.0);
        let ribbon = [a, b, c, a, c, e];
        let ribbon_input = SceneFrameInput {
            ribbon_vertices: &ribbon,
            ..base.clone()
        };
        renderer.set_aerial_perspective(None);
        renderer.render_frame_to_rgba8(&ribbon_input)?;
        let ribbon_off = read_aerial_diagnostic(&renderer)?;
        renderer.set_aerial_perspective(Some(AerialPerspective::earth_like(0.0)?));
        renderer.render_frame_to_rgba8(&ribbon_input)?;
        let ribbon_on = read_aerial_diagnostic(&renderer)?;
        let ribbon_ratio = std::array::from_fn::<_, 3, _>(|ch| {
            let delta = ribbon_off[20][ch] - sky_raw[20][ch];
            assert!(delta > 0.2);
            (ribbon_on[20][ch] - sky_raw[20][ch]) / delta
        });
        // Ribbon transfer is evaluated at vertices and perspective-interpolated.
        // Here all four vertices have equal clip w, with two equal top and
        // bottom column lengths, so the center oracle is their arithmetic mean.
        let (top, _) = reference_aerial(
            Vec3::new(d * 0.10, d * 0.10, -d),
            0.0,
            [1.0, 1.0],
            lighting.atmosphere,
        );
        let (bottom, _) = reference_aerial(
            Vec3::new(d * 0.10, -d * 0.10, -d),
            0.0,
            [1.0, 1.0],
            lighting.atmosphere,
        );
        let ribbon_expected = std::array::from_fn::<_, 3, _>(|ch| (top[ch] + bottom[ch]) * 0.5);
        for ch in 0..3 {
            assert!(
                (f64::from(ribbon_ratio[ch]) - ribbon_expected[ch]).abs() < 0.004,
                "ribbon T={ribbon_ratio:?}, interpolated expected={ribbon_expected:?}"
            );
        }
        eprintln!(
            "aerial additive ribbon HDR delta ratio {ribbon_ratio:?}; vertex-interpolated reference {ribbon_expected:?}"
        );

        // The physical mode must not apply the old volumetric fog a second
        // time; the distinct screen-space shafts remain an optional overlay.
        let mut shaft_atm = lighting.atmosphere;
        shaft_atm.sun_direction = Vec3::new(0.0, 0.1, -1.0).normalize();
        shaft_atm.sun_intensity = 2.0;
        shaft_atm.fog_density = 0.0;
        let shaft_lighting = SceneLightingParams {
            atmosphere: shaft_atm,
            enable_god_rays: true,
            god_ray_intensity: 1.0,
            ..lighting
        };
        let shafts = renderer.render_frame_to_rgba8(&SceneFrameInput {
            lighting: shaft_lighting,
            ..base.clone()
        })?;
        let dense_legacy = renderer.render_frame_to_rgba8(&SceneFrameInput {
            lighting: SceneLightingParams {
                atmosphere: crate::AtmosphereParams {
                    fog_density: 0.04,
                    ..shaft_atm
                },
                ..shaft_lighting
            },
            ..base.clone()
        })?;
        assert_eq!(
            shafts, dense_legacy,
            "legacy fog density affected physical mode"
        );
        let no_shafts = renderer.render_frame_to_rgba8(&SceneFrameInput {
            lighting: SceneLightingParams {
                enable_god_rays: false,
                ..shaft_lighting
            },
            ..base
        })?;
        let shaft_pixels = shafts
            .as_chunks::<4>()
            .0
            .iter()
            .zip(no_shafts.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        assert!(shaft_pixels > 0, "screen-space shaft overlay disappeared");
        eprintln!(
            "physical mode legacy fog-density change exact pixels; artistic shaft overlay changes {shaft_pixels} pixels"
        );
        renderer.release_mesh(mesh)?;
        assert_eq!(renderer.resource_usage(), GpuResourceUsage::default());
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn aerial_blend_real_hdr_matches_endpoint_interpolation() -> EngineResult<()> {
        use super::super::{RenderCamera, RenderSettings, SceneLightingParams};
        use crate::{AerialPerspective, MeshData, PbrVertex};
        let mut renderer = GpuSceneRenderer::new_headless(97, 65)?;
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.,
            antialiasing: false,
            ..Default::default()
        });
        let camera = RenderCamera {
            position: Vec3::ZERO,
            target: -Vec3::Z,
            near: 0.2,
            far: 18_500.,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            bloom_intensity: 0.,
            enable_ssao: false,
            enable_god_rays: false,
            ..Default::default()
        };
        lighting.atmosphere.fog_density = 0.0085;
        lighting.atmosphere.fog_start = 18.;
        lighting.atmosphere.sun_intensity = 0.;
        lighting.atmosphere.ambient_intensity = 0.;
        let vertex = |x, y| {
            PbrVertex::new(
                [x, y, 0.],
                [0., 0., 1.],
                [0., 0., 0., 1.],
                [0., 0., 1., 0.],
                [0.; 3],
                1.,
            )
        };
        let mut plane = MeshData::new();
        plane.push_quad(
            vertex(-1., -1.),
            vertex(1., -1.),
            vertex(1., 1.),
            vertex(-1., 1.),
        );
        let mesh = renderer.upload_mesh(&plane)?;
        let d = 1000.;
        let item = |side, e| {
            let mut draw = SceneDrawItem::new(
                mesh,
                Mat4::from_scale_rotation_translation(
                    Vec3::new(d * 0.08, d * 0.2, 1.),
                    pp_base::Quat::IDENTITY,
                    Vec3::new(side * d * 0.08, 0., -d),
                ),
            );
            draw.emissive_override = Some([e; 3]);
            draw.casts_shadow = false;
            draw
        };
        let items = [item(-1., 0.), item(1., 1.)];
        let base = SceneFrameInput {
            camera,
            lighting,
            draw_items: &items,
            ..Default::default()
        };
        let settings = AerialPerspective::earth_like(0.)?;
        assert_eq!(settings.blend_weight(), 1.);
        for bad in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            assert!(settings.with_blend_weight(bad).is_err());
        }
        let mut max_error = 0.0_f32;
        // Actual surface HDR and each existing effect compositing branch.
        // No use of tonemapped RGB to infer linear interpolation.
        let mut cases = Vec::new();
        cases.push(("surface", base.clone()));
        let additive = [ParticleGpu {
            position: Vec3::new(0., 0., -18000.),
            size: 2700.,
            color: [1.; 4],
            additive: true,
            softness: 1.,
            rotation: 0.,
        }];
        let alpha = [ParticleGpu {
            additive: false,
            ..additive[0]
        }];
        let ribbon_vertex = |x: f32, y: f32, v: f32| RibbonVertex {
            pos: [x * 1800., y * 1800., -18000.],
            uv: [0.5, v],
            color: [1.; 4],
        };
        let a = ribbon_vertex(-1., -1., 0.68);
        let b = ribbon_vertex(1., -1., 0.68);
        let c = ribbon_vertex(1., 1., 1.);
        let e = ribbon_vertex(-1., 1., 1.);
        let ribbon = [a, b, c, a, c, e];
        let empty = SceneFrameInput {
            draw_items: &[],
            ..base.clone()
        };
        cases.push((
            "additive",
            SceneFrameInput {
                particles: &additive,
                ..empty.clone()
            },
        ));
        cases.push((
            "alpha",
            SceneFrameInput {
                particles: &alpha,
                ..empty.clone()
            },
        ));
        cases.push((
            "ribbon",
            SceneFrameInput {
                ribbon_vertices: &ribbon,
                ..empty
            },
        ));
        let mut shaft_lighting = lighting;
        shaft_lighting.atmosphere.sun_direction = Vec3::new(0., 0.1, -1.).normalize();
        shaft_lighting.atmosphere.sun_intensity = 0.75;
        shaft_lighting.atmosphere.fog_density = 0.0085;
        shaft_lighting.enable_god_rays = true;
        shaft_lighting.god_ray_intensity = 0.3;
        cases.push((
            "godrays",
            SceneFrameInput {
                lighting: shaft_lighting,
                draw_items: &[],
                ..base.clone()
            },
        ));
        for (label, input) in cases {
            renderer.set_aerial_perspective(None);
            let off = renderer.render_frame_to_rgba8(&input)?;
            let raw_off = read_aerial_diagnostic(&renderer)?;
            renderer.set_aerial_perspective(Some(settings.with_blend_weight(0.)?));
            assert_eq!(renderer.render_frame_to_rgba8(&input)?, off);
            renderer.set_aerial_perspective(Some(settings));
            renderer.render_frame_to_rgba8(&input)?;
            let raw_on = read_aerial_diagnostic(&renderer)?;
            renderer.set_aerial_perspective(Some(settings.with_blend_weight(0.5)?));
            renderer.render_frame_to_rgba8(&input)?;
            let raw_mid = read_aerial_diagnostic(&renderer)?;
            let pixels = if label == "surface" { 18..20 } else { 20..21 };
            let mut endpoint_delta = 0.0_f32;
            for i in pixels {
                for ch in 0..3 {
                    let expected = (raw_off[i][ch] + raw_on[i][ch]) * 0.5;
                    let error = (raw_mid[i][ch] - expected).abs();
                    endpoint_delta = endpoint_delta.max((raw_off[i][ch] - raw_on[i][ch]).abs());
                    max_error = max_error.max(error);
                    assert!(
                        error < 0.006,
                        "{label} HDR midpoint {i}/{ch}: off={} mid={} on={} expected={expected}",
                        raw_off[i][ch],
                        raw_mid[i][ch],
                        raw_on[i][ch]
                    );
                }
            }
            assert!(endpoint_delta > 0.01, "non-discriminating {label} fixture");
            eprintln!(
                "actual HDR blend {label}: off={:?}, mid={:?}, on={:?}, endpoint_delta={endpoint_delta}",
                &raw_off[18..],
                &raw_mid[18..],
                &raw_on[18..]
            );
        }
        renderer.release_mesh(mesh)?;
        eprintln!("actual linear HDR midpoint max absolute error {max_error}");
        Ok(())
    }
    // Sample the actual scene depth attachment with the production WGSL depth
    // helpers. No extra usage/copy flag is needed on the production texture.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    fn read_depth_diagnostic(renderer: &GpuSceneRenderer) -> EngineResult<[f32; 4]> {
        use std::sync::mpsc;
        let device = &renderer.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("depth-diagnostic"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../shaders/frame_common.wgsl"),
                    r#"
@group(0) @binding(1) var depth_tex: texture_depth_2d;
@group(0) @binding(2) var<storage, read_write> result: vec4<f32>;
@compute @workgroup_size(1) fn main() {
    let dims = vec2<i32>(textureDimensions(depth_tex));
    let depth = textureLoad(depth_tex, dims / 2, 0);
    let sky = textureLoad(depth_tex, vec2<i32>(0), 0);
    result = vec4<f32>(depth, linear_depth(depth), sky, select(0.0, 1.0, depth_is_clear(sky)));
}
"#
                )
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("depth-diagnostic"),
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("depth-diagnostic-storage"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("depth-diagnostic-readback"),
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("depth-diagnostic-bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: renderer.frame_uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&renderer.targets.depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: storage.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, 16);
        renderer.queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let values = *bytemuck::from_bytes::<[f32; 4]>(&mapped);
        drop(mapped);
        readback.unmap();
        Ok(values)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    fn read_water_color_depth(renderer: &GpuSceneRenderer) -> EngineResult<Vec<[f32; 4]>> {
        use std::sync::mpsc;
        let device = &renderer.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("water-hdr-depth-oracle"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;
@group(0) @binding(2) var<storage, read_write> result: array<vec4<f32>>;
@compute @workgroup_size(8,8) fn main(@builtin(global_invocation_id) p: vec3<u32>) {
    let dims = textureDimensions(hdr);
    if (p.x < dims.x && p.y < dims.y) {
        let xy = vec2<i32>(p.xy);
        result[p.y*dims.x+p.x] = vec4<f32>(textureLoad(hdr,xy,0).rgb,textureLoad(depth,xy,0));
    }
}
"#
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("water-hdr-depth-oracle"),
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let size = u64::from(renderer.width) * u64::from(renderer.height) * 16;
        let storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water-hdr-depth-storage"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water-hdr-depth-readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water-hdr-depth-bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&renderer.targets.hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&renderer.targets.depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: storage.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(renderer.width.div_ceil(8), renderer.height.div_ceil(8), 1);
        }
        encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, size);
        renderer.queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let result = bytemuck::cast_slice::<u8, [f32; 4]>(&mapped).to_vec();
        drop(mapped);
        readback.unmap();
        Ok(result)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    fn read_water_normal_samples(renderer: &GpuSceneRenderer) -> EngineResult<[[f32; 4]; 3]> {
        use std::sync::mpsc;
        let device = &renderer.device;
        let source = format!(
            "{}\n{}",
            SceneShader::PbrScene.builtin_source(),
            r#"
@group(0) @binding(10) var<storage,read_write> result: array<vec4<f32>,3>;
@compute @workgroup_size(1) fn water_oracle() {
    let uv=vec2<f32>(8193.25,4095.75);
    let n=vec3<f32>(0.0,1.0,0.0);
    result[0]=vec4<f32>(water_normal(uv,vec2<f32>(0.1,0.0),vec2<f32>(0.0,0.1),n),1.0);
    result[1]=vec4<f32>(water_normal(uv,vec2<f32>(100.0,0.0),vec2<f32>(0.0,100.0),n),1.0);
    result[2]=vec4<f32>(water_normal(vec2<f32>(1e8),vec2<f32>(0.1),vec2<f32>(0.1),n),1.0);
}
"#
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("water-normal-oracle"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("water-normal-oracle"),
            layout: None,
            module: &shader,
            entry_point: Some("water_oracle"),
            compilation_options: Default::default(),
            cache: None,
        });
        let size = 48;
        let storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water-normal-storage"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water-normal-readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water-normal-bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: renderer.frame_uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: storage.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, size);
        renderer.queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|err| pp_base::EngineError::Internal(err.to_string()))?;
        let result = *bytemuck::from_bytes::<[[f32; 4]; 3]>(&mapped);
        drop(mapped);
        readback.unmap();
        Ok(result)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn opaque_water_animated_hdr_depth_rebase_and_mode_lifecycle() -> EngineResult<()> {
        use crate::{
            GpuResourceUsage, HUMANOID_BONE_COUNT, HumanoidMeshConfig, MaterialTextures, MeshData,
            PbrMaterial, PbrVertex, RenderCamera, RenderSettings, SceneLightingParams, SurfaceLobe,
            build_box_mesh, build_skinned_humanoid_mesh,
        };
        use pp_assets::{TextureAssetChunk, TexturePixelFormat};
        let (w, h) = (97, 65);
        let mut renderer = GpuSceneRenderer::new_headless(w, h)?;
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        renderer.set_static_batching(true);
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        let mut plane = MeshData::new();
        let v = |x, z| {
            PbrVertex::new(
                [x, 0.0, z],
                [0.0, 1.0, 0.0],
                [0.022, 0.048, 0.095, 1.0],
                [8192.0 + x, 4096.0 + z, 0.09, 0.0],
                [0.0; 3],
                1.0,
            )
        };
        plane.push_quad(
            v(-14.0, -18.0),
            v(-14.0, 18.0),
            v(14.0, 18.0),
            v(14.0, -18.0),
        );
        let mesh = renderer.upload_mesh(&plane)?;
        let ordinary = renderer.upload_mesh(&build_box_mesh(
            Vec3::splat(2.0),
            [0.5, 0.3, 0.1, 1.0],
            0.4,
            0.0,
            [0.0; 3],
        ))?;
        let rig = renderer
            .upload_skinned_mesh(&build_skinned_humanoid_mesh(HumanoidMeshConfig::default()))?;
        let mut water = SceneDrawItem::new(mesh, Mat4::IDENTITY);
        water.casts_shadow = false;
        let mut box_item =
            SceneDrawItem::new(ordinary, Mat4::from_translation(Vec3::new(6.0, 2.0, 0.0)));
        box_item.casts_shadow = false;
        let mut skin = SkinnedDrawItem::new(rig, Mat4::from_translation(Vec3::new(-5.0, 0.0, 0.0)));
        skin.bone_offset = 1;
        let bones = vec![Mat4::IDENTITY; HUMANOID_BONE_COUNT + 1];
        let camera = RenderCamera {
            position: Vec3::new(0.0, 9.0, 24.0),
            target: Vec3::ZERO,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            enable_ssao: false,
            enable_god_rays: false,
            bloom_intensity: 0.0,
            time_sec: 1.25,
            color_grading: crate::ColorGradingPreset::Neutral,
            ..Default::default()
        };
        lighting.atmosphere.sun_direction = Vec3::new(0.0, 0.36, -0.93).normalize();
        lighting.atmosphere.fog_density = 0.0;
        let render = |r: &mut GpuSceneRenderer,
                      c: RenderCamera,
                      light: SceneLightingParams,
                      items: &[SceneDrawItem],
                      s: SkinnedDrawItem|
         -> EngineResult<(Vec<u8>, Vec<[f32; 4]>)> {
            let image = r.render_frame_to_rgba8(&SceneFrameInput {
                camera: c,
                lighting: light,
                draw_items: items,
                skinned_draws: &[s],
                bone_matrices: &bones,
                ..Default::default()
            })?;
            Ok((image, read_water_color_depth(r)?))
        };
        let items = [water, box_item];
        let (_, without) = render(&mut renderer, camera, lighting, &[box_item], skin)?;
        renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting,
            draw_items: &items,
            ..Default::default()
        })?;
        let no_skin = read_water_color_depth(&renderer)?;
        let (pbr, pbr_raw) = render(&mut renderer, camera, lighting, &items, skin)?;
        let usage = renderer.resource_usage();
        let pbr_counts = renderer.static_frame_receipt();
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)?;
        let (animated, raw) = render(&mut renderer, camera, lighting, &items, skin)?;
        assert_eq!(renderer.static_frame_receipt(), pbr_counts);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 112);
        assert_eq!(renderer.static_preparation_receipt().write_calls, 1);
        assert_eq!(renderer.resource_usage(), usage);
        let mask: Vec<_> = pbr_raw
            .iter()
            .zip(&without)
            .map(|(a, b)| a[3] != b[3])
            .collect();
        assert!(mask.iter().filter(|m| **m).count() > 100);
        let mut changed = 0;
        let mut unchanged_geometry = 0;
        for (((p, a), original), &water_pixel) in pbr_raw.iter().zip(&raw).zip(&without).zip(&mask)
        {
            assert_eq!(p[3], a[3]);
            assert!(a.iter().all(|x| x.is_finite()));
            if water_pixel {
                changed += usize::from(p != a);
            } else {
                assert_eq!(p, a);
                if original[3] > 0.0 {
                    unchanged_geometry += 1;
                }
            }
        }
        assert!(changed > 100 && unchanged_geometry > 0);
        let mut skin_pixels = 0;
        for ((p, water), absent) in pbr_raw.iter().zip(&raw).zip(&no_skin) {
            if p[3] != absent[3] {
                assert_eq!(p, water);
                skin_pixels += 1;
            }
        }
        assert!(skin_pixels > 0);
        eprintln!(
            "water mode unchanged independently identified skinned depth pixels={skin_pixels} (nonzero bone offset)"
        );
        let (replay, replay_raw) = render(&mut renderer, camera, lighting, &items, skin)?;
        assert_eq!(replay, animated);
        assert_eq!(replay_raw, raw);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        let later = SceneLightingParams {
            time_sec: 3.75,
            ..lighting
        };
        let (later_image, later_raw) = render(&mut renderer, camera, later, &items, skin)?;
        let animated_count = raw
            .iter()
            .zip(&later_raw)
            .zip(&mask)
            .filter(|((a, b), m)| **m && a != b)
            .count();
        assert!(animated_count > 100);
        assert!(raw.iter().zip(&later_raw).all(|(a, b)| a[3] == b[3]));
        let wrapped = SceneLightingParams {
            time_sec: 17.25,
            ..lighting
        };
        let (_, wrapped_raw) = render(&mut renderer, camera, wrapped, &items, skin)?;
        assert!(
            raw.iter()
                .zip(&wrapped_raw)
                .zip(&mask)
                .all(|((a, b), m)| !m || a == b)
        );
        eprintln!(
            "opaque water {w}x{h}: water pixels={}, mode changed={changed}, time changed={animated_count}, unchanged nonwater geometry={unchanged_geometry}, mode upload112B/1, repeat0B",
            mask.iter().filter(|m| **m).count()
        );

        // Isolate actual canonical wave phase from the shadow maps and
        // the highly sensitive direct sun lobe. Use a no-caster water plane
        // and the production normal helper on fixed metre UVs.
        let shift = Vec3::new(32.0, 0.0, -64.0);
        let rebased = RenderCamera {
            position: camera.position - shift,
            target: camera.target - shift,
            ..camera
        };
        let shifted_water = SceneDrawItem {
            model: Mat4::from_translation(-shift) * water.model,
            ..water
        };
        // Keep the complete mixed lit scene as a separate diagnostic:
        // specular/shadow projection and raster interpolation need not be
        // bit-exact across origins. The phase oracle below isolates them.
        let shifted_box = SceneDrawItem {
            model: Mat4::from_translation(-shift) * box_item.model,
            ..box_item
        };
        let shifted_skin = SkinnedDrawItem {
            model: Mat4::from_translation(-shift) * skin.model,
            ..skin
        };
        let (_, mixed_rebase) = render(
            &mut renderer,
            rebased,
            lighting,
            &[shifted_water, shifted_box],
            shifted_skin,
        )?;
        let mut mixed_max = 0.0_f32;
        let mut mixed_pixels = 0;
        for ((a, b), &m) in raw.iter().zip(&mixed_rebase).zip(&mask) {
            if m {
                for i in 0..3 {
                    mixed_max = mixed_max.max((a[i] - b[i]).abs());
                }
                mixed_pixels += usize::from(a[..3] != b[..3]);
            }
        }
        eprintln!(
            "water mixed lit rebase raw RGB max delta={mixed_max}, differing={mixed_pixels}; not claimed image-exact"
        );
        let mut phase_light = lighting;
        phase_light.atmosphere.sun_intensity = 0.0;
        let isolated = |r: &mut GpuSceneRenderer, camera, water| -> EngineResult<Vec<[f32; 4]>> {
            r.render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: phase_light,
                draw_items: &[water],
                ..Default::default()
            })?;
            read_water_color_depth(r)
        };
        let before_rebase = isolated(&mut renderer, camera, water)?;
        let before_normal = read_water_normal_samples(&renderer)?;
        let rebase_raw = isolated(&mut renderer, rebased, shifted_water)?;
        let after_normal = read_water_normal_samples(&renderer)?;
        assert_eq!(before_normal, after_normal);
        assert_ne!(before_normal[0], [0.0, 1.0, 0.0, 1.0]);
        assert!(
            (Vec3::new(
                before_normal[0][0],
                before_normal[0][1],
                before_normal[0][2]
            )
            .length()
                - 1.0)
                .abs()
                < 1e-5
        );
        assert_eq!(before_normal[1], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(before_normal[2], [0.0, 1.0, 0.0, 1.0]);
        let mut max_rgb = 0.0_f32;
        let mut sum = 0.0_f64;
        let mut matching = 0usize;
        let mut differences = 0;
        for (a, b) in before_rebase.iter().zip(&rebase_raw) {
            if a[3] > 0.0 && b[3] > 0.0 {
                for i in 0..3 {
                    let diff = (a[i] - b[i]).abs();
                    max_rgb = max_rgb.max(diff);
                    sum += f64::from(diff);
                }
                matching += 1;
                differences += usize::from(a[..3] != b[..3]);
            }
        }
        assert!(matching > 100);
        eprintln!(
            "water no-caster/no-direct-sun rebase: exact canonical normal, matching depth pixels={matching}, RGB max={max_rgb}, mean={}, differing={differences}",
            sum / (matching * 3) as f64
        );
        assert!(max_rgb < 0.01);
        for c in [
            RenderCamera {
                position: Vec3::new(0.0, 1.5, 40.0),
                target: Vec3::ZERO,
                ..camera
            },
            RenderCamera {
                position: Vec3::new(0.0, 100.0, 260.0),
                target: Vec3::ZERO,
                ..camera
            },
        ] {
            let (_, a) = render(&mut renderer, c, lighting, &items, skin)?;
            let (_, b) = render(&mut renderer, c, later, &items, skin)?;
            assert!(
                a.iter()
                    .zip(&b)
                    .all(|(a, b)| a.iter().chain(b).all(|x| x.is_finite()) && a[3] == b[3])
            );
            let nonclear = a.iter().filter(|a| a[3] > 0.0).count();
            assert!(nonclear > 0);
            eprintln!(
                "water grazing/distant camera {:?}: {nonclear} depth pixels, finite and depth invariant",
                c.position
            );
        }

        // Both replacement paths retain the requested mode. Invalid
        // transparency is fail-open on replacement, and a stale ID cannot
        // opt a future allocation into water.
        renderer.replace_mesh(mesh, &plane)?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            raw
        );
        renderer.replace_mesh_batch(&[(mesh, &plane)])?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            raw
        );
        let mut transparent = plane.clone();
        transparent.vertices[0].color[3] = 0.5;
        renderer.replace_mesh(mesh, &transparent)?;
        assert!(
            renderer
                .set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)
                .is_err()
        );
        let fallback = render(&mut renderer, camera, lighting, &items, skin)?.1;
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::Pbr)?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            fallback
        );
        renderer.replace_mesh(mesh, &plane)?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            pbr_raw
        );
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)?;
        let tint_items = [
            SceneDrawItem {
                tint: [1.0, 1.0, 1.0, 0.7],
                ..water
            },
            box_item,
        ];
        let lobe_items = [water.with_lobe(SurfaceLobe::Clearcoat), box_item];
        let atlas_items = [
            water.with_material(crate::MaterialAtlasId::MossEarth as u32),
            box_item,
        ];
        let tex = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![30, 90, 170, 255]],
        };
        let set = renderer.upload_texture_set(&MaterialTextures {
            base_color: &tex,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: SurfaceCoverage::Cutout,
        })?;
        let blend_tex = TextureAssetChunk {
            mips: vec![vec![30, 90, 170, 128]],
            ..tex.clone()
        };
        let blend = renderer.upload_texture_set(&MaterialTextures {
            base_color: &blend_tex,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: SurfaceCoverage::Blended { two_sided: true },
        })?;
        renderer.set_materials(&[
            PbrMaterial {
                textures: Some(set),
                ..Default::default()
            },
            PbrMaterial {
                textures: Some(blend),
                ..Default::default()
            },
            PbrMaterial::default(),
        ])?;
        let material_items = [water.with_pbr_material(0), box_item];
        let blended_items = [water.with_pbr_material(1), box_item];
        let neutral_items = [water.with_pbr_material(2), box_item];
        for case in [
            &tint_items,
            &lobe_items,
            &atlas_items,
            &material_items,
            &blended_items,
            &neutral_items,
        ] {
            renderer.set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)?;
            let actual = render(&mut renderer, camera, lighting, case, skin)?.1;
            renderer.set_static_surface_mode(mesh, StaticSurfaceMode::Pbr)?;
            assert_eq!(
                render(&mut renderer, camera, lighting, case, skin)?.1,
                actual
            );
        }
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)?;
        renderer.set_mesh_textures(mesh, Some(set))?;
        let textured = render(&mut renderer, camera, lighting, &items, skin)?.1;
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::Pbr)?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            textured
        );
        renderer.set_mesh_textures(mesh, None)?;
        renderer.set_materials(&[])?;
        // Origin is a procedural static material coordinate ONLY. Keep the
        // actual water (canonical UV), skinned (nonzero bone offset) and
        // authored textured static geometry in one fixed raw scene while
        // changing the newly appended uniform independently.
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)?;
        renderer.set_mesh_textures(ordinary, Some(set))?;
        renderer.set_procedural_material_origin(pp_base::DVec3::ZERO)?;
        let anchored_control = render(&mut renderer, camera, lighting, &items, skin)?;
        renderer.set_procedural_material_origin(pp_base::DVec3::new(512.0, 20.25, -512.0))?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?,
            anchored_control
        );
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        assert_eq!(renderer.frame_uniforms.size(), 1360);
        eprintln!(
            "material origin control: authored texture/cutout, nonzero-offset skin and explicit water raw HDR+depth+RGBA exact, 6305 pixels, zero static row writes, frame uniform1360B"
        );
        renderer.set_procedural_material_origin(pp_base::DVec3::ZERO)?;
        renderer.set_mesh_textures(ordinary, None)?;
        renderer.release_texture_set(set)?;
        renderer.release_texture_set(blend)?;
        renderer.set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)?;
        let custom = format!(
            "{}\n// custom diagnostic",
            SceneShader::PbrScene.builtin_source()
        );
        renderer.reload_shader(SceneShader::PbrScene, &custom)?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            pbr_raw
        );
        renderer.reload_shader(
            SceneShader::PbrScene,
            SceneShader::PbrScene.builtin_source(),
        )?;
        assert_eq!(
            render(&mut renderer, camera, lighting, &items, skin)?.1,
            raw
        );
        renderer.release_mesh(mesh)?;
        let replacement = renderer.upload_mesh(&plane)?;
        assert!(
            renderer
                .set_static_surface_mode(mesh, StaticSurfaceMode::OpaqueWater)
                .is_err()
        );
        let new_items = [
            SceneDrawItem {
                mesh: replacement,
                ..water
            },
            box_item,
        ];
        assert_eq!(
            render(&mut renderer, camera, lighting, &new_items, skin)?.1,
            pbr_raw
        );
        if let Some(dir) = std::env::var_os("PLAYPILOT_WATER_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            for (name, image) in [
                ("isolated-pbr", &pbr),
                ("isolated-water", &animated),
                ("isolated-later", &later_image),
            ] {
                GpuSceneRenderer::save_rgba8_png(dir.join(format!("{name}.png")), w, h, image)?;
            }
        }
        renderer.release_mesh(replacement)?;
        renderer.release_mesh(ordinary)?;
        renderer.release_skinned_mesh(rig)?;
        assert_eq!(renderer.resource_usage(), GpuResourceUsage::default());
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn biome_ground_mode_lifecycle_and_canonical_phase() -> EngineResult<()> {
        use crate::{
            MaterialAtlasId, MaterialTextures, MeshData, PbrVertex, RenderCamera, RenderSettings,
            SceneLightingParams, SurfaceLobe,
        };
        use pp_assets::{TextureAssetChunk, TexturePixelFormat};
        use pp_base::DVec3;
        let (w, h) = (127, 95);
        let mut r = GpuSceneRenderer::new_headless(w, h)?;
        r.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        r.set_depth_mode(SceneDepthMode::ReverseInfinite);
        r.set_static_batching(true);
        let make = |cover, dry| {
            let v = |x, z| {
                PbrVertex::new(
                    [x, 0., z],
                    [0., 1., 0.],
                    [0.45, 0.40, 0.31, 1.],
                    [cover, dry, 0.78, 0.0],
                    [0.; 3],
                    1.,
                )
            };
            let mut m = MeshData::new();
            m.push_quad(v(-4., -6.), v(-4., 6.), v(4., 6.), v(4., -6.));
            m
        };
        let zero = make(0.0, 0.0);
        let meadow = make(0.85, 0.15);
        let litter = make(0.55, 0.7);
        let id = r.upload_mesh(&zero)?;
        let another = r.upload_mesh(&zero)?;
        let usage = r.resource_usage();
        let center = DVec3::new(18., 0., -34.);
        let origin = DVec3::ZERO;
        let mut lighting = SceneLightingParams {
            enable_ssao: false,
            enable_god_rays: false,
            bloom_intensity: 0.,
            time_sec: 1.25,
            ..Default::default()
        };
        lighting.atmosphere.sun_intensity = 0.;
        lighting.atmosphere.fog_density = 0.;
        let render = |r: &mut GpuSceneRenderer,
                      center: DVec3,
                      origin: DVec3,
                      id,
                      mat: u32,
                      alpha: f32|
         -> EngineResult<Vec<[f32; 4]>> {
            r.set_procedural_material_origin(origin)?;
            let camera = RenderCamera {
                position: (center + DVec3::new(0., 4., 6.) - origin).as_vec3(),
                target: (center - origin).as_vec3(),
                ..Default::default()
            };
            let mut draw =
                SceneDrawItem::new(id, Mat4::from_translation((center - origin).as_vec3()));
            draw.material_id = mat;
            draw.casts_shadow = false;
            draw.tint[3] = alpha;
            r.render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting,
                draw_items: &[draw],
                ..Default::default()
            })?;
            read_water_color_depth(r)
        };
        let moss = MaterialAtlasId::MossEarth as u32;
        let baseline = render(&mut r, center, origin, id, moss, 1.)?;
        let counts = r.static_frame_receipt();
        r.set_static_biome_ground(id, true)?;
        assert_eq!(render(&mut r, center, origin, id, moss, 1.)?, baseline);
        assert_eq!(r.static_frame_receipt(), counts);
        assert_eq!(r.static_preparation_receipt().written_bytes, 112);
        assert_eq!(r.resource_usage(), usage);
        assert_eq!(render(&mut r, center, origin, id, moss, 1.)?, baseline);
        assert_eq!(r.static_preparation_receipt().written_bytes, 0);
        r.replace_mesh(id, &meadow)?;
        let actual = render(&mut r, center, origin, id, moss, 1.)?;
        let mask: Vec<_> = actual.iter().map(|p| p[3] > 0.).collect();
        let count = mask.iter().filter(|&&m| m).count();
        assert!(count > 1000);
        let changed = actual
            .iter()
            .zip(&baseline)
            .filter(|(a, b)| a[..3] != b[..3])
            .count();
        assert!(changed > 1000);
        assert!(
            actual
                .iter()
                .zip(&baseline)
                .all(|(a, b)| a[3] == b[3] && a.iter().all(|v| v.is_finite()))
        );
        assert_eq!(r.resource_usage(), usage);
        let shift = DVec3::new(512., 0., -512.);
        let rebased = render(&mut r, center, shift, id, moss, 1.)?;
        let mean = actual
            .iter()
            .zip(&rebased)
            .zip(&mask)
            .filter(|(_, m)| **m)
            .map(|((a, b), _)| (0..3).map(|i| f64::from((a[i] - b[i]).abs())).sum::<f64>())
            .sum::<f64>()
            / (count * 3) as f64;
        let moved = render(
            &mut r,
            center + DVec3::new(21.5, 0., 12.),
            origin,
            id,
            moss,
            1.,
        )?;
        let different = actual
            .iter()
            .zip(&moved)
            .zip(&mask)
            .filter(|(_, m)| **m)
            .map(|((a, b), _)| (0..3).map(|i| f64::from((a[i] - b[i]).abs())).sum::<f64>())
            .sum::<f64>()
            / (count * 3) as f64;
        eprintln!(
            "biome ground HDR material fixture common={count} changed={changed} origin rebase mean={mean:.9} different absolute position mean={different:.9}"
        );
        assert!(mean < 0.001 && different > 0.001);
        r.replace_mesh_batch(&[(id, &litter)])?;
        let dry = render(&mut r, center, origin, id, moss, 1.)?;
        assert!(
            dry.iter()
                .zip(&actual)
                .filter(|(a, b)| a[..3] != b[..3])
                .count()
                > 1000
        );
        assert!(dry.iter().zip(&actual).all(|(a, b)| a[3] == b[3]));
        r.replace_mesh_batch(&[(id, &meadow)])?;
        assert_eq!(render(&mut r, center, origin, id, moss, 1.)?, actual);
        let mut invalid = meadow.clone();
        invalid.vertices[0].uv_rough_metal[0] = 1.1;
        assert!(r.replace_mesh(id, &invalid).is_err());
        assert!(
            r.replace_mesh_batch(&[(another, &litter), (id, &invalid)])
                .is_err()
        );
        assert_eq!(r.resource_usage(), usage);
        assert_eq!(render(&mut r, center, origin, id, moss, 1.)?, actual);
        let mut translucent = meadow.clone();
        translucent.vertices[0].color[3] = 0.5;
        assert!(r.replace_mesh(id, &translucent).is_err());
        assert!(
            r.set_static_surface_mode(id, StaticSurfaceMode::OpaqueWater)
                .is_err()
        );
        let texture = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255; 4]],
        };
        let set = r.upload_texture_set(&MaterialTextures {
            base_color: &texture,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: SurfaceCoverage::Solid,
        })?;
        assert!(r.set_mesh_textures(id, Some(set)).is_err());
        let stone = MaterialAtlasId::WeatheredStone as u32;
        let fallback = render(&mut r, center, origin, id, stone, 1.)?;
        let lobe_mat = SceneDrawItem::new(id, Mat4::IDENTITY)
            .with_material(moss)
            .with_lobe(SurfaceLobe::Clearcoat)
            .material_id;
        let lobe_fallback = render(&mut r, center, origin, id, lobe_mat, 1.)?;
        let nonopaque = render(&mut r, center, origin, id, moss, 0.7)?;
        let custom = format!(
            "{}\n// custom diagnostic",
            SceneShader::PbrScene.builtin_source()
        );
        r.reload_shader(SceneShader::PbrScene, &custom)?;
        let custom_fallback = render(&mut r, center, origin, id, moss, 1.)?;
        r.set_static_biome_ground(id, false)?;
        assert_eq!(render(&mut r, center, origin, id, stone, 1.)?, fallback);
        assert_eq!(
            render(&mut r, center, origin, id, lobe_mat, 1.)?,
            lobe_fallback
        );
        assert_eq!(render(&mut r, center, origin, id, moss, 0.7)?, nonopaque);
        assert_eq!(
            render(&mut r, center, origin, id, moss, 1.)?,
            custom_fallback
        );
        r.reload_shader(
            SceneShader::PbrScene,
            SceneShader::PbrScene.builtin_source(),
        )?;
        assert_eq!(render(&mut r, center, origin, id, moss, 1.)?, baseline);
        r.set_mesh_textures(id, Some(set))?;
        assert!(r.set_static_biome_ground(id, true).is_err());
        r.set_mesh_textures(id, None)?;
        r.release_texture_set(set)?;
        r.set_static_surface_mode(id, StaticSurfaceMode::OpaqueWater)?;
        assert!(r.set_static_biome_ground(id, true).is_err());
        r.set_static_surface_mode(id, StaticSurfaceMode::Pbr)?;
        r.replace_mesh(id, &invalid)?;
        assert!(r.set_static_biome_ground(id, true).is_err());
        r.replace_mesh(id, &meadow)?;
        r.set_static_biome_ground(id, true)?;
        assert_eq!(render(&mut r, center, origin, id, moss, 1.)?, actual);
        r.release_mesh(id)?;
        assert!(r.set_static_biome_ground(id, true).is_err());
        let replacement = r.upload_mesh(&meadow)?;
        assert_eq!(
            render(&mut r, center, origin, replacement, moss, 1.)?,
            baseline
        );
        r.release_mesh(replacement)?;
        r.release_mesh(another)?;
        assert_eq!(r.resource_usage().meshes, 0);
        Ok(())
    }

    #[test]
    fn procedural_material_phase_is_stable_across_origin_rebase() -> EngineResult<()> {
        use crate::{
            MaterialAtlasId, MeshData, PbrVertex, RenderCamera, RenderSettings, SceneLightingParams,
        };
        let (w, h) = (127, 95);
        let mut renderer = GpuSceneRenderer::new_headless(w, h)?;
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        renderer.set_static_batching(true);
        let make_patch = |slope: f32| {
            let normal = Vec3::new(0.0, 1.0, -slope).normalize();
            let v = |x, z| {
                PbrVertex::new(
                    [x, z * slope, z],
                    normal.to_array(),
                    [0.45, 0.40, 0.31, 1.0],
                    [x, z, 0.78, 0.0],
                    [0.0; 3],
                    1.0,
                )
            };
            let mut m = MeshData::new();
            m.push_quad(v(-4.0, -6.0), v(-4.0, 6.0), v(4.0, 6.0), v(4.0, -6.0));
            m
        };
        let meshes = [
            renderer.upload_mesh(&make_patch(0.2))?,
            renderer.upload_mesh(&make_patch(0.8))?,
            renderer.upload_mesh(&make_patch(0.0))?,
        ];
        let center = Vec3::new(18.0, 0.0, -34.0);
        let camera = RenderCamera {
            position: center + Vec3::new(0.0, 14.0, 24.0),
            target: center,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            enable_ssao: false,
            enable_god_rays: false,
            bloom_intensity: 0.0,
            time_sec: 1.25,
            ..Default::default()
        };
        lighting.atmosphere.sun_intensity = 0.0;
        lighting.atmosphere.fog_density = 0.0;
        let source = SceneShader::PbrScene.builtin_source();
        let target = "return vec4<f32>(max(color, vec3<f32>(0.0)), in.color.a);";
        assert_eq!(source.matches(target).count(), 1);
        let mixed_normal = Vec3::new(-0.65, 1.0, 0.8).normalize();
        let mixed_v = |x, z| {
            PbrVertex::new(
                [x, x * 0.65 - z * 0.8, z],
                mixed_normal.to_array(),
                [0.45, 0.40, 0.31, 1.0],
                [x, z, 0.78, 0.0],
                [0.0; 3],
                1.0,
            )
        };
        let mut mixed = MeshData::new();
        mixed.push_quad(
            mixed_v(-4.0, -6.0),
            mixed_v(-4.0, 6.0),
            mixed_v(4.0, 6.0),
            mixed_v(4.0, -6.0),
        );
        let mixed_mesh = renderer.upload_mesh(&mixed)?;
        let captures = |r: &mut GpuSceneRenderer,
                        center: pp_base::DVec3,
                        origin: pp_base::DVec3,
                        broad: bool|
         -> EngineResult<Vec<[f32; 4]>> {
            r.set_procedural_material_origin(origin)?;
            let mut items = Vec::new();
            let selected = if broad {
                [meshes[0], mixed_mesh, meshes[2]]
            } else {
                meshes
            };
            let materials = if broad {
                [
                    MaterialAtlasId::MossEarth,
                    MaterialAtlasId::MossEarth,
                    MaterialAtlasId::WeatheredStone,
                ]
            } else {
                [
                    MaterialAtlasId::MossEarth,
                    MaterialAtlasId::SlateCliff,
                    MaterialAtlasId::WeatheredStone,
                ]
            };
            for (i, (mesh, material)) in selected.into_iter().zip(materials).enumerate() {
                let pos = center + pp_base::DVec3::X * (i as f64 - 1.0) * 9.0 - origin;
                let mut item = SceneDrawItem::new(mesh, Mat4::from_translation(pos.as_vec3()))
                    .with_material(material as u32);
                item.casts_shadow = false;
                items.push(item);
            }
            r.render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: (center + pp_base::DVec3::new(0.0, 14.0, 24.0) - origin).as_vec3(),
                    target: (center - origin).as_vec3(),
                    ..camera
                },
                lighting,
                draw_items: &items,
                ..Default::default()
            })?;
            read_water_color_depth(r)
        };
        let summarize = |a: &[[f32; 4]], b: &[[f32; 4]]| {
            let mut count = 0;
            let mut changed = 0;
            let mut sum = 0.0_f64;
            let mut max = 0.0_f32;
            let mut depth_max = 0.0_f32;
            let mut errors = Vec::new();
            for (a, b) in a.iter().zip(b) {
                if a[3] > 0.0 && b[3] > 0.0 {
                    count += 1;
                    changed += usize::from(a[..3] != b[..3]);
                    depth_max = depth_max.max((a[3] - b[3]).abs());
                    for c in 0..3 {
                        let d = (a[c] - b[c]).abs();
                        sum += f64::from(d);
                        max = max.max(d);
                        errors.push(d);
                    }
                }
            }
            assert!(count > 500);
            errors.sort_by(f32::total_cmp);
            (
                count,
                changed,
                max,
                sum / (count * 3) as f64,
                errors[(errors.len() - 1) * 95 / 100],
                depth_max,
            )
        };
        let center = center.as_dvec3();
        let zero = pp_base::DVec3::ZERO;
        let shift = pp_base::DVec3::new(512.0, 0.0, -512.0);
        let diagnostic = source.replace(target, "return vec4<f32>(albedo, 1.0);");
        renderer.reload_shader(SceneShader::PbrScene, &diagnostic)?;
        let base = captures(&mut renderer, center, zero, false)?;
        let shifted = captures(&mut renderer, center, shift, false)?;
        let (count, changed, max, mean, _, depth) = summarize(&base, &shifted);
        eprintln!(
            "canonical material RED/green albedo: common pixels={count}, changed={changed}, RGB max={max}, mean={mean}, depth max={depth}"
        );
        assert!(
            mean < 0.001,
            "procedural material phase shifted with render origin"
        );
        assert_eq!(captures(&mut renderer, center, shift, false)?, shifted);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        // Compare zero-origin anchored code against the legacy local-material
        // expression on the same actual GPU output, not assumed equivalence.
        let local_shader =
            diagnostic.replace("in.world_pos + frame.material_origin.xyz", "in.world_pos");
        renderer.reload_shader(SceneShader::PbrScene, &local_shader)?;
        assert_eq!(captures(&mut renderer, center, zero, false)?, base);
        let old_shift = captures(&mut renderer, center, shift, false)?;
        let old_metrics = summarize(&base, &old_shift);
        assert!(old_metrics.3 > 0.01);
        eprintln!("legacy local coordinate replay {old_metrics:?}");
        // A representable but numerically unusable origin falls back to the
        // local material coordinates with the same frame geometry.
        renderer.reload_shader(SceneShader::PbrScene, &diagnostic)?;
        captures(&mut renderer, center, zero, false)?;
        let extreme = pp_base::DVec3::splat(f64::from(f32::MAX));
        renderer.set_procedural_material_origin(extreme)?;
        // Reuse exactly the same local draw and camera, changing only
        // the appended material origin; draw/camera transforms do not need
        // to represent that intentionally invalid material coordinate.
        let extreme_items: Vec<_> = meshes
            .iter()
            .zip([
                MaterialAtlasId::MossEarth,
                MaterialAtlasId::SlateCliff,
                MaterialAtlasId::WeatheredStone,
            ])
            .enumerate()
            .map(|(i, (mesh, material))| {
                let mut item = SceneDrawItem::new(
                    *mesh,
                    Mat4::from_translation(center.as_vec3() + Vec3::X * (i as f32 - 1.0) * 9.0),
                )
                .with_material(material as u32);
                item.casts_shadow = false;
                item
            })
            .collect();
        renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting,
            draw_items: &extreme_items,
            ..Default::default()
        })?;
        assert_eq!(read_water_color_depth(&renderer)?, base);
        eprintln!(
            "extreme finite f32 packed origin: actual local material fallback, unchanged depth and albedo"
        );
        let moved = pp_base::DVec3::new(21.5, 0.0, 12.0);
        renderer.reload_shader(SceneShader::PbrScene, &diagnostic)?;
        let new_world = captures(&mut renderer, center + moved, moved, false)?;
        let different = summarize(&base, &new_world);
        assert!(different.3 > 0.01, "absolute material pattern must vary");
        eprintln!("different absolute position albedo {different:?}");
        // Directly expose the production material intermediates. The broad
        // moss patch has nonzero normal components on all axes and invokes
        // the slope-dependent cliff blend.
        let noise_source = source
            .replace(
                "var n = base_n;",
                "var n = base_n; var diagnostic_noise = 0.0;",
            )
            .replace(
                "let macro_n = noise3(material_pos * 0.31);",
                "let macro_n = noise3(material_pos * 0.31); diagnostic_noise = macro_n;",
            );
        let far_center = pp_base::DVec3::new(12003.25, 12.5, -12110.75);
        let far_origin = pp_base::DVec3::new(11776.0, 0.0, -12288.0);
        for (label, shader) in [
            ("albedo", diagnostic),
            (
                "normal",
                source.replace(target, "return vec4<f32>(n * 0.5 + vec3<f32>(0.5), 1.0);"),
            ),
            (
                "orm",
                source.replace(target, "return vec4<f32>(ao, rough, metal, 1.0);"),
            ),
            (
                "noise",
                noise_source.replace(
                    target,
                    "return vec4<f32>(vec3<f32>(diagnostic_noise), 1.0);",
                ),
            ),
        ] {
            renderer.reload_shader(SceneShader::PbrScene, &shader)?;
            for (site, site_center, origin) in
                [("local", center, zero), ("far", far_center, far_origin)]
            {
                let reference = captures(&mut renderer, site_center, origin, true)?;
                assert!(
                    reference.iter().filter(|pixel| pixel[3] > 0.0).count() > count,
                    "mixed steep moss/cliff fixture must actually cover additional pixels"
                );
                for (delta_label, delta) in [
                    ("+512/-512", shift),
                    ("-512/+512", -shift),
                    ("fractional", pp_base::DVec3::new(0.375, 0.25, -0.625)),
                ] {
                    let candidate = captures(&mut renderer, site_center, origin + delta, true)?;
                    let metrics = summarize(&reference, &candidate);
                    eprintln!(
                        "material {label} {site} {delta_label}: common/changed/max/mean/p95/depthmax={metrics:?}"
                    );
                    assert!(
                        metrics.3 < 0.001,
                        "canonical {label} {site} shift {delta_label}"
                    );
                }
            }
        }
        let previous = renderer.procedural_material_origin;
        for invalid in [
            pp_base::DVec3::new(f64::NAN, 0.0, 0.0),
            pp_base::DVec3::new(f64::MAX, 0.0, 0.0),
        ] {
            assert!(renderer.set_procedural_material_origin(invalid).is_err());
            assert_eq!(renderer.procedural_material_origin, previous);
        }
        renderer.release_mesh(mixed_mesh)?;
        for id in meshes {
            renderer.release_mesh(id)?;
        }
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn reverse_infinite_gpu_resolves_distant_surfaces_and_preserves_forward_switchback()
    -> EngineResult<()> {
        use super::super::{RenderCamera, RenderSettings, SceneLightingParams, SceneShader};
        use crate::{GpuResourceUsage, MeshData, PbrVertex};
        const W: usize = 97;
        const H: usize = 65;
        let mut renderer = GpuSceneRenderer::new_headless(W as u32, H as u32)?;
        assert_eq!(renderer.depth_mode(), SceneDepthMode::ForwardFinite);
        renderer.set_settings(RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..Default::default()
        });
        let vertex = |x, y| {
            PbrVertex::new(
                [x, y, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0; 3],
                1.0,
            )
        };
        let mut plane = MeshData::new();
        plane.push_quad(
            vertex(-1.0, -1.0),
            vertex(1.0, -1.0),
            vertex(1.0, 1.0),
            vertex(-1.0, 1.0),
        );
        let mesh = renderer.upload_mesh(&plane)?;
        let camera = RenderCamera {
            position: Vec3::ZERO,
            target: -Vec3::Z,
            near: 0.2,
            far: 18_500.0,
            ..Default::default()
        };
        let mut lighting = SceneLightingParams {
            bloom_intensity: 0.0,
            enable_ssao: false,
            enable_god_rays: false,
            color_grading: crate::ColorGradingPreset::Neutral,
            ..Default::default()
        };
        lighting.atmosphere.fog_density = 0.0;
        lighting.atmosphere.sun_intensity = 0.0;
        lighting.atmosphere.ambient_intensity = 0.0;
        let item = |distance: f32, emission| {
            let mut draw = SceneDrawItem::new(
                mesh,
                Mat4::from_scale_rotation_translation(
                    Vec3::new(distance * 0.15, distance * 0.15, 1.0),
                    pp_base::Quat::IDENTITY,
                    Vec3::new(0.0, 0.0, -distance),
                ),
            );
            draw.emissive_override = Some(emission);
            draw.casts_shadow = false;
            draw
        };
        let red = item(18_000.0, [0.8, 0.0, 0.0]);
        let green = item(18_000.5, [0.0, 0.8, 0.0]);
        let near = item(0.21, [3.0, 0.0, 0.0]);
        let mut beyond = item(20_000.0, [0.0, 0.0, 3.0]);
        beyond.model = Mat4::from_translation(Vec3::new(0.0, 0.0, -20_000.0));
        let ordered = [red, green, beyond];
        let swapped = [green, red, beyond];
        let base = SceneFrameInput {
            camera,
            lighting,
            ..Default::default()
        };
        let forward = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &ordered,
            ..base.clone()
        })?;
        let fd = read_depth_diagnostic(&renderer)?;
        let forward_swapped = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &swapped,
            ..base.clone()
        })?;
        let forward_swapped_depth = read_depth_diagnostic(&renderer)?;
        let center = |pixels: &[u8]| -> [u8; 4] {
            let i = ((H / 2) * W + W / 2) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        assert_eq!(fd[2], 1.0);
        assert_eq!(fd[3], 1.0);
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        let reverse = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &ordered,
            ..base.clone()
        })?;
        let rd = read_depth_diagnostic(&renderer)?;
        assert_eq!(rd[2], 0.0);
        assert_eq!(rd[3], 1.0);
        assert!((rd[0] - 0.2 / 18_000.0).abs() < 2e-11, "{rd:?}");
        assert!((rd[1] - 18_000.0).abs() < 0.05, "{rd:?}");
        assert_eq!(renderer.static_frame_receipt().scene.solid_instances, 2);
        let red_only = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &[red],
            ..base.clone()
        })?;
        assert_eq!(center(&reverse), center(&red_only));
        let reverse_swapped = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &swapped,
            ..base.clone()
        })?;
        assert_eq!(reverse, reverse_swapped);
        let farther = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &[green],
            ..base.clone()
        })?;
        let gd = read_depth_diagnostic(&renderer)?;
        assert!(rd[0] > gd[0], "{rd:?} vs {gd:?}");
        assert!((gd[1] - 18_000.5).abs() < 0.05, "{gd:?}");
        assert_ne!(center(&farther), center(&red_only));
        let _ = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &[near],
            ..base.clone()
        })?;
        let nd = read_depth_diagnostic(&renderer)?;
        assert!(
            (nd[0] - 0.2 / 0.21).abs() < 1e-5 && (nd[1] - 0.21).abs() < 1e-5,
            "{nd:?}"
        );
        renderer.set_static_batching(true);
        let batched = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &swapped,
            ..base.clone()
        })?;
        assert_eq!(reverse, batched);
        assert_eq!(renderer.static_frame_receipt().uploaded_items, 2);
        renderer.set_static_batching(false);
        let cache = renderer.pipeline_cache_stats();
        renderer.set_depth_mode(SceneDepthMode::ForwardFinite);
        assert_eq!(renderer.pipeline_cache_stats().misses, cache.misses);
        let back = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &ordered,
            ..base.clone()
        })?;
        assert_eq!(forward, back);
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        assert_eq!(renderer.pipeline_cache_stats().misses, cache.misses);
        renderer.set_depth_mode(SceneDepthMode::ForwardFinite);
        let incomplete_sky = SceneShader::Sky
            .builtin_source()
            .replace("fn vs_sky(", "fn missing_reverse_entry(");
        assert!(
            renderer
                .reload_shader(SceneShader::Sky, &incomplete_sky)
                .is_err()
        );
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        renderer.reload_shader(SceneShader::Sky, SceneShader::Sky.builtin_source())?;
        let after_reload = renderer.render_frame_to_rgba8(&SceneFrameInput {
            draw_items: &ordered,
            ..base
        })?;
        assert_eq!(reverse, after_reload);
        assert_ne!(center(&reverse), center(&farther));
        eprintln!(
            "depth GPU forward={fd:?} swapped={forward_swapped_depth:?} forward colors {:?}/{:?}, reverse={rd:?} farther={gd:?} near={nd:?}, reverse colors {:?}/{:?}; order stable, sky clear, finite culling both modes, forward switchback exact",
            center(&forward),
            center(&forward_swapped),
            center(&reverse),
            center(&farther)
        );
        renderer.release_mesh(mesh)?;
        assert_eq!(renderer.resource_usage(), GpuResourceUsage::default());
        Ok(())
    }

    #[test]
    fn cull_volume_keeps_casters_behind_near_plane_but_rejects_side_and_far() {
        let input = SceneFrameInput::default();
        let view_proj = input.camera.proj_matrix(1.5) * input.camera.view_matrix();
        let volume = CullVolume::new(&view_proj);
        assert!(volume.contains_sphere(input.camera.target, 0.5));
        assert!(volume.contains_sphere(input.camera.position, 1.0));
        assert!(!volume.contains_sphere(Vec3::new(400.0, 0.0, 0.0), 1.0));
        assert!(!volume.contains_sphere(Vec3::new(0.0, 0.0, -2000.0), 1.0));
    }

    #[test]
    fn affine_box_culling_is_conservative_against_eight_corner_oracle() {
        let lo = Vec3::new(-0.8, -0.4, -0.6);
        let hi = Vec3::new(1.1, 1.7, 0.9);
        let corners = [
            Vec3::new(lo.x, lo.y, lo.z),
            Vec3::new(lo.x, lo.y, hi.z),
            Vec3::new(lo.x, hi.y, lo.z),
            Vec3::new(lo.x, hi.y, hi.z),
            Vec3::new(hi.x, lo.y, lo.z),
            Vec3::new(hi.x, lo.y, hi.z),
            Vec3::new(hi.x, hi.y, lo.z),
            Vec3::new(hi.x, hi.y, hi.z),
        ];
        let mut seed = 0xA73D_931B_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / 16_777_215.0
        };
        let mut oracle_visible = 0;
        let mut rejected = 0;
        for index in 0..1000 {
            let camera = super::super::RenderCamera {
                position: Vec3::new(next() * 30.0 - 15.0, 5.0, 20.0),
                target: Vec3::new(next() * 4.0 - 2.0, 0.0, -10.0),
                ..Default::default()
            };
            let volume = CullVolume::new(&(camera.proj_matrix(16.0 / 9.0) * camera.view_matrix()));
            let sign = if index % 2 == 0 { -1.0 } else { 1.0 };
            let model = Mat4::from_cols(
                Vec4::new(sign * (0.1 + next() * 3.0), next() - 0.5, next() - 0.5, 0.0),
                Vec4::new(next() - 0.5, 0.1 + next() * 2.0, next() - 0.5, 0.0),
                Vec4::new(next() - 0.5, next() - 0.5, 0.1 + next() * 4.0, 0.0),
                Vec4::new(
                    (next() - 0.5) * 100.0,
                    (next() - 0.5) * 30.0,
                    (next() - 0.5) * 100.0,
                    1.0,
                ),
            );
            let oracle = volume.planes.iter().all(|plane| {
                corners
                    .iter()
                    .any(|corner| plane.dot(model * corner.extend(1.0)) >= 0.0)
            });
            let actual = volume.contains_affine_box(lo, hi, &model);
            if oracle {
                oracle_visible += 1;
                assert!(actual, "false negative at case {index}");
            }
            if !actual {
                rejected += 1;
            }
        }
        assert!(oracle_visible > 100 && rejected > 100);
        eprintln!(
            "affine frustum oracle: 1000 cases, {oracle_visible} oracle-visible, {rejected} rejected, zero false negatives"
        );
    }

    #[test]
    fn frame_view_fits_three_contiguous_cascades() {
        let frame = FrameView::new(
            &SceneFrameInput::default(),
            16.0 / 9.0,
            SceneDepthMode::ForwardFinite,
        )
        .expect("frame view");
        assert_eq!(frame.cascades.len(), CASCADE_COUNT);
        assert!((frame.cascades[2].far - SHADOW_DISTANCE).abs() < 1e-3);
        assert!(frame.cascades[0].far < 16.0);
    }
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn solid_batch_preserves_shadow_only_and_non_solid_order() -> EngineResult<()> {
        use crate::{GpuResourceUsage, MaterialTextures, build_sphere_mesh};
        use pp_assets::{TextureAssetChunk, TexturePixelFormat};
        let mut renderer = GpuSceneRenderer::new_headless(128, 96)?;
        let geometry = build_sphere_mesh(0.4, 12, 16, [0.8, 0.2, 0.3, 1.0], 0.8, 0.0, [0.0; 3]);
        let solid = renderer.upload_mesh(&geometry)?;
        let cutout = renderer.upload_mesh(&geometry)?;
        let blended = renderer.upload_mesh(&geometry)?;
        let pixel = |alpha| TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![120, 200, 180, alpha]],
        };
        let cut_set = renderer.upload_texture_set(&MaterialTextures {
            base_color: &pixel(255),
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: SurfaceCoverage::Cutout,
        })?;
        let blend_set = renderer.upload_texture_set(&MaterialTextures {
            base_color: &pixel(128),
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: SurfaceCoverage::Blended { two_sided: false },
        })?;
        renderer.set_mesh_textures(cutout, Some(cut_set))?;
        renderer.set_mesh_textures(blended, Some(blend_set))?;
        let base = SceneFrameInput::default();
        let frame = FrameView::new(&base, 128.0 / 96.0, SceneDepthMode::ForwardFinite)?;
        let camera = CullVolume::new(&frame.cull_view_proj);
        let cascades: Vec<_> = frame
            .cascades
            .iter()
            .map(|c| CullVolume::new(&(c.light_proj * c.light_view)))
            .collect();
        let mesh = renderer
            .meshes
            .get(solid.0)
            .ok_or_else(|| pp_base::EngineError::Internal("missing uploaded test mesh".into()))?;
        let mut shadow_only = None;
        'find: for z in (-90..=20).step_by(4) {
            for x in (-100..=100).step_by(2) {
                let model = Mat4::from_translation(Vec3::new(x as f32, 0.0, z as f32));
                if !camera.contains_affine_box(mesh.bounds_min, mesh.bounds_max, &model)
                    && !camera.contains_mesh(mesh, &model)
                    && cascades
                        .iter()
                        .any(|v| v.contains_affine_box(mesh.bounds_min, mesh.bounds_max, &model))
                {
                    shadow_only = Some(SceneDrawItem::new(solid, model));
                    break 'find;
                }
            }
        }
        let mut caster = shadow_only.ok_or_else(|| {
            pp_base::EngineError::Internal("no independent shadow fixture".into())
        })?;
        caster.casts_shadow = true;
        let item = |id, p: Vec3| {
            let mut draw = SceneDrawItem::new(id, Mat4::from_translation(p));
            draw.casts_shadow = false;
            draw
        };
        let one = item(solid, Vec3::new(-1.5, 1.5, 0.0));
        let two = item(solid, Vec3::new(1.5, 1.5, 0.0));
        let mut mirror = item(solid, Vec3::new(0.0, 0.6, 0.0));
        mirror.model.x_axis.x = -1.0;
        let distinct = item(solid, Vec3::new(0.0, 2.4, 0.0)).with_material(2);
        let alpha_a = item(blended, Vec3::new(-0.6, 1.6, 0.6));
        let mask_a = item(cutout, Vec3::new(0.6, 1.0, 0.8));
        let alpha_b = item(blended, Vec3::new(-0.6, 1.6, 1.1));
        let mask_b = item(cutout, Vec3::new(1.0, 1.0, 0.8));
        let items = [
            one, alpha_a, mirror, mask_a, caster, two, alpha_b, distinct, mask_b,
        ];
        let mut packing = StaticPacking::default();
        renderer.prepare_solid_batches(&items, &frame, &mut packing);
        let packed = packing.items;
        assert_eq!(&packed[..2], &[one, two]);
        assert!(packed.contains(&caster));
        assert!(packed.contains(&mirror));
        assert!(packed.contains(&distinct));
        assert_eq!(
            &packed[packed.len() - 4..],
            &[alpha_a, mask_a, alpha_b, mask_b]
        );
        let input = SceneFrameInput {
            draw_items: &items,
            ..base
        };
        let before = renderer.render_frame_to_rgba8(&input)?;
        renderer.set_static_batching(true);
        renderer.set_static_preparation_optimized(false);
        let reference = renderer.render_frame_to_rgba8(&input)?;
        let reference_receipt = renderer.static_frame_receipt();
        let reference_prep = renderer.static_preparation_receipt();
        renderer.set_static_preparation_optimized(true);
        let after = renderer.render_frame_to_rgba8(&input)?;
        let receipt = renderer.static_frame_receipt();
        assert_eq!(reference, after);
        assert_eq!(reference_receipt, receipt);
        assert!(reference_prep.draw_affine_tests > 0);
        assert_eq!(renderer.static_preparation_receipt().draw_affine_tests, 0);
        assert_eq!(renderer.render_frame_to_rgba8(&input)?, after);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        assert_eq!(receipt.scene.solid_instances, 4);
        assert_eq!(receipt.scene.solid_draws, 3);
        assert_eq!(receipt.scene.cutout_instances, 2);
        assert!(receipt.shadows.iter().any(|pass| pass.solid_instances == 1));
        assert_eq!(before, after);
        eprintln!("mixed batch preserves shadow-only caster and non-solid readback: {receipt:?}");
        // Exercise different camera and shadow masks, aspect ratio and depth mode.
        renderer.resize(97, 65);
        renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
        let moved = SceneFrameInput {
            camera: super::super::RenderCamera {
                position: input.camera.position + Vec3::new(2.0, 0.0, -1.0),
                ..input.camera
            },
            ..input.clone()
        };
        renderer.set_static_preparation_optimized(false);
        let reference = renderer.render_frame_to_rgba8(&moved)?;
        let counts = renderer.static_frame_receipt();
        renderer.set_static_preparation_optimized(true);
        assert_eq!(renderer.render_frame_to_rgba8(&moved)?, reference);
        assert_eq!(renderer.static_frame_receipt(), counts);
        assert_eq!(renderer.static_preparation_receipt().draw_affine_tests, 0);
        // Texture coverage/packed material flags can change without changing draw items.
        renderer.set_mesh_textures(solid, Some(cut_set))?;
        let material_update = renderer.render_frame_to_rgba8(&moved)?;
        let material_counts = renderer.static_frame_receipt();
        assert!(renderer.static_preparation_receipt().written_bytes > 0);
        renderer.set_static_preparation_optimized(false);
        assert_eq!(renderer.render_frame_to_rgba8(&moved)?, material_update);
        assert_eq!(renderer.static_frame_receipt(), material_counts);
        renderer.release_mesh(solid)?;
        renderer.release_mesh(cutout)?;
        renderer.release_mesh(blended)?;
        renderer.release_texture_set(cut_set)?;
        renderer.release_texture_set(blend_set)?;
        assert_eq!(renderer.resource_usage(), GpuResourceUsage::default());
        Ok(())
    }
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    #[test]
    fn static_instance_cache_writes_exact_rows_and_survives_reorder_growth() -> EngineResult<()> {
        let mut renderer = GpuSceneRenderer::new_headless(97, 65)?;
        let mesh_data = crate::build_sphere_mesh(0.12, 4, 6, [1.0; 4], 0.8, 0.0, [0.0; 3]);
        let mesh = renderer.upload_mesh(&mesh_data)?;
        let mut items: Vec<_> = (0..205)
            .map(|i| {
                let mut item = SceneDrawItem::new(
                    mesh,
                    Mat4::from_translation(Vec3::new(
                        (i % 16) as f32 * 0.35 - 2.5,
                        (i / 16) as f32 * 0.2,
                        0.0,
                    )),
                );
                item.casts_shadow = false;
                item
            })
            .collect();
        renderer.set_static_batching(true);
        let row = DRAW_INSTANCE_FLOATS * 4;
        let base = SceneFrameInput::default();
        let render = |r: &mut GpuSceneRenderer, items: &[SceneDrawItem]| {
            r.render_frame_to_rgba8(&SceneFrameInput {
                draw_items: items,
                ..base.clone()
            })
        };
        let first = render(&mut renderer, &items)?;
        let first_counts = renderer.static_frame_receipt();
        assert_eq!(
            renderer.static_preparation_receipt().written_bytes,
            first_counts.uploaded_bytes
        );
        assert_eq!(render(&mut renderer, &items)?, first);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        assert_eq!(renderer.static_preparation_receipt().write_calls, 0);
        // Direct exact-row upload deliberately bypasses GPU drawing of NaN.
        let direct = &mut items[..5];
        assert_eq!(renderer.upload_draw_instances(direct, true).0, 0);
        direct[1].tint[0] = -0.0;
        direct[2].tint[0] = f32::from_bits(0x7fc0_1234);
        assert_eq!(renderer.upload_draw_instances(direct, true), (2 * row, 1));
        assert_eq!(renderer.upload_draw_instances(direct, true), (0, 0));
        direct[2].tint[0] = f32::from_bits(0x7fc0_1235);
        assert_eq!(renderer.upload_draw_instances(direct, true), (row, 1));
        direct[1].tint[0] = 0.0;
        direct[2].tint[0] = 1.0;
        assert_eq!(renderer.upload_draw_instances(direct, true), (2 * row, 1));
        direct[1].tint[0] = 1.0;
        assert_eq!(renderer.upload_draw_instances(direct, true), (row, 1));
        assert_eq!(renderer.upload_draw_instances(&[], true), (0, 0));
        assert_eq!(renderer.upload_draw_instances(direct, true), (5 * row, 1));
        // Worst-case alternating changes intentionally remain exact row-only writes.
        let _ = renderer.upload_draw_instances(&items, true);
        for item in items.iter_mut().step_by(2) {
            item.tint[1] = 0.5;
        }
        let dirty = items.len().div_ceil(2);
        assert_eq!(
            renderer.upload_draw_instances(&items, true),
            (dirty * row, dirty)
        );
        assert_eq!(renderer.upload_draw_instances(&items, true), (0, 0));
        eprintln!(
            "alternating dirty rows={} written={}B calls={}",
            dirty,
            dirty * row,
            dirty
        );
        for item in items.iter_mut().step_by(2) {
            item.tint[1] = 1.0;
        }
        assert_eq!(
            renderer.upload_draw_instances(&items, true),
            (dirty * row, dirty)
        );
        // Compare actual rendered result using changed rows vs full upload.
        items[0].tint = [0.1, 0.2, 0.9, 1.0];
        let changed = render(&mut renderer, &items)?;
        let changed_counts = renderer.static_frame_receipt();
        assert_ne!(changed, first);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, row);
        assert_eq!(renderer.static_preparation_receipt().write_calls, 1);
        renderer.set_static_preparation_optimized(false);
        assert_eq!(render(&mut renderer, &items)?, changed);
        assert_eq!(renderer.static_frame_receipt(), changed_counts);
        renderer.set_static_preparation_optimized(true);
        assert_eq!(render(&mut renderer, &items)?, changed);
        assert_eq!(
            renderer.static_preparation_receipt().written_bytes,
            changed_counts.uploaded_bytes
        );
        items.swap(0, 1);
        let reordered = render(&mut renderer, &items)?;
        assert!(renderer.static_preparation_receipt().written_bytes > 0);
        renderer.set_static_preparation_optimized(false);
        assert_eq!(render(&mut renderer, &items)?, reordered);
        renderer.set_static_preparation_optimized(true);
        let _ = render(&mut renderer, &items)?;
        let small = render(&mut renderer, &items[..10])?;
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        assert_eq!(render(&mut renderer, &items)?, reordered);
        assert!(renderer.static_preparation_receipt().written_bytes > 0);
        assert_ne!(small, reordered);
        // Grow the actual instance buffer; retained-prefix equality cannot skip the new allocation.
        let mut large = items.clone();
        large.extend_from_slice(&items);
        large.extend_from_slice(&items);
        let grown = render(&mut renderer, &large)?;
        let grows = renderer.static_frame_receipt();
        assert_eq!(
            renderer.static_preparation_receipt().written_bytes,
            grows.uploaded_bytes
        );
        assert!(grows.buffer_capacity_bytes > first_counts.buffer_capacity_bytes);
        assert_eq!(renderer.static_preparation_receipt().write_calls, 1);
        assert_eq!(render(&mut renderer, &large)?, grown);
        assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
        // Replacing geometry and a material changes fresh culling/packed flags.
        renderer.replace_mesh(
            mesh,
            &crate::build_sphere_mesh(0.18, 4, 6, [0.3, 0.7, 0.2, 1.0], 0.8, 0.0, [0.0; 3]),
        )?;
        items[0] = items[0].with_material(3);
        let updated = render(&mut renderer, &items)?;
        let updated_counts = renderer.static_frame_receipt();
        renderer.set_static_preparation_optimized(false);
        assert_eq!(render(&mut renderer, &items)?, updated);
        assert_eq!(renderer.static_frame_receipt(), updated_counts);
        renderer.set_static_preparation_optimized(true);
        renderer.release_mesh(mesh)?;
        let replacement = renderer.upload_mesh(&mesh_data)?;
        let stale = render(&mut renderer, &items)?;
        assert_eq!(renderer.static_frame_receipt().uploaded_items, 0);
        for item in &mut items {
            item.mesh = replacement;
        }
        assert_ne!(render(&mut renderer, &items)?, stale);
        renderer.set_static_batching(false);
        let unbatched = render(&mut renderer, &items)?;
        assert!(renderer.static_preparation_receipt().written_bytes > 0);
        renderer.set_static_batching(true);
        assert_eq!(render(&mut renderer, &items)?, unbatched);
        assert!(renderer.static_preparation_receipt().written_bytes > 0);
        renderer.release_mesh(replacement)?;
        eprintln!(
            "static instance row cache: 112B rows, exact bitwise +0/-0 and distinct NaN payloads, contiguous spans, grow/reorder/shrink/empty and mesh/material mutation checked"
        );
        Ok(())
    }
}
