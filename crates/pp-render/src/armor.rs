//! Raised helm details and articulated gauntlets of the procedural knight.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use pp_base::{Mat4, Quat, Vec3};

use crate::skinning::{SkinnedMeshData, SkinnedVertex};
use crate::sweep::Sweep;

/// Look of one armor part and the bone that moves it.
#[derive(Clone, Copy)]
pub(crate) struct Part {
    /// Linear RGBA base color.
    pub(crate) color: [f32; 4],
    /// Roughness, metalness, and texture layer.
    pub(crate) rough_metal_layer: [f32; 3],
    /// Emitted linear HDR radiance.
    pub(crate) emissive: [f32; 3],
    /// Index of the bone the part follows rigidly.
    pub(crate) bone: u32,
}

/// Inside of holes and slits.
const HOLLOW: [f32; 4] = [0.006, 0.006, 0.008, 1.0];

/// Appends the surface `at(u, v)` sampled on the grid `us` by `vs`.
///
/// `u` must turn counterclockwise toward `v` when seen from outside.
fn push_surface(
    mesh: &mut SkinnedMeshData,
    part: Part,
    scale: f32,
    us: &[f32],
    vs: &[f32],
    at: impl Fn(f32, f32) -> Vec3,
) {
    const STEP: f32 = 0.004;
    let base = mesh.vertices.len() as u32;
    let [rough, metal, layer] = part.rough_metal_layer;
    for &v in vs {
        for &u in us {
            // Measuring slightly inside keeps the normal defined where a surface closes.
            let (cu, cv) = (
                u.clamp(STEP, 1.0 - STEP),
                v.clamp(2.0 * STEP, 1.0 - 2.0 * STEP),
            );
            let along_u = at(cu + STEP, cv) - at(cu - STEP, cv);
            let along_v = at(cu, cv + STEP) - at(cu, cv - STEP);
            mesh.vertices.push(SkinnedVertex {
                pos: (at(u, v) * scale).to_array(),
                normal: along_u.cross(along_v).normalize_or(Vec3::Y).to_array(),
                tangent: along_u.normalize_or(Vec3::X).extend(1.0).to_array(),
                uv: [u, v],
                color: part.color,
                rough_metal_mat_ao: [rough, metal, layer, 1.0],
                emissive: part.emissive,
                joints: [part.bone, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            });
        }
    }
    let stride = us.len() as u32;
    for row in 0..vs.len() as u32 - 1 {
        for column in 0..stride - 1 {
            let a = base + row * stride + column;
            let (b, c, d) = (a + 1, a + stride + 1, a + stride);
            mesh.indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
}

/// `count` even steps from zero to one.
fn even(count: usize) -> Vec<f32> {
    (0..=count).map(|i| i as f32 / count as f32).collect()
}

/// Even steps with an extra one of `width` at both ends for a beveled edge.
fn beveled(count: usize, width: f32) -> Vec<f32> {
    let inner = even(count)
        .into_iter()
        .map(|t| width + t * (1.0 - 2.0 * width));
    std::iter::once(0.0).chain(inner).chain([1.0]).collect()
}

/// Helm surface as a function of the angle from the face, height, and distance above it.
pub(crate) trait HelmShell: Fn(f32, f32, f32) -> Vec3 {}
impl<F: Fn(f32, f32, f32) -> Vec3> HelmShell for F {}

/// Appends a beveled plate over `angles` and `heights` of the helm, raised by `lift`.
fn push_plate(
    mesh: &mut SkinnedMeshData,
    part: Part,
    scale: f32,
    helm: &impl HelmShell,
    (angles, heights): ([f32; 2], [f32; 2]),
    lift: f32,
) {
    const BEVEL: f32 = 0.003;
    let span = |range: [f32; 2]| range[1] - range[0];
    // The helm is about 0.13 m in radius where the plates sit.
    let (edge_u, edge_v) = (
        (BEVEL / (span(angles) * 0.13)).min(0.3),
        (BEVEL / span(heights)).min(0.3),
    );
    let columns = (span(angles) * 9.0).ceil() as usize;
    let rows = (span(heights) * 40.0).ceil() as usize;
    let ramp = |t: f32, edge: f32| (t.min(1.0 - t) / edge).clamp(0.0, 1.0);
    push_surface(
        mesh,
        part,
        scale,
        &beveled(columns, edge_u),
        &beveled(rows, edge_v),
        |u, v| {
            let rise = ramp(u, edge_u).min(ramp(v, edge_v));
            helm(
                angles[0] + span(angles) * u,
                heights[0] + span(heights) * v,
                lift * rise,
            )
        },
    );
}

/// Appends a round dome of `radius` on the helm, rising from `lift` by `bulge`.
fn push_dome(
    mesh: &mut SkinnedMeshData,
    part: Part,
    scale: f32,
    helm: &impl HelmShell,
    (angle, height): (f32, f32),
    radius: f32,
    (lift, bulge): (f32, f32),
) {
    let rows: &[f32] = if bulge > 0.0 {
        &[0.0, 0.3, 0.65, 1.0]
    } else {
        &[0.0, 1.0]
    };
    push_surface(mesh, part, scale, &even(10), rows, |u, v| {
        let (sin, cos) = (u * TAU).sin_cos();
        let (out, rise) = ((1.0 - v) * radius, (v * FRAC_PI_2).sin() * bulge);
        helm(angle + cos * out / 0.13, height + sin * out, lift + rise)
    });
}

/// Materials of the helm details.
pub(crate) struct HelmFinish {
    /// Visor plate.
    pub(crate) steel: Part,
    /// Brow, nose bar, pivots, and crest.
    pub(crate) trim: Part,
    /// Radiance seen through the eye slits.
    pub(crate) glow: [f32; 3],
}

/// Appends a pivoting visor with eye slits and breathing holes, and a crest over the skull.
pub(crate) fn push_helm_details(
    mesh: &mut SkinnedMeshData,
    finish: &HelmFinish,
    scale: f32,
    helm: &impl HelmShell,
) {
    let (steel, trim) = (finish.steel, finish.trim);
    let hollow = Part {
        color: HOLLOW,
        rough_metal_layer: [0.9, 0.0, steel.rough_metal_layer[2]],
        ..steel
    };
    let eye = Part {
        emissive: finish.glow,
        ..hollow
    };
    let mut plate = |part, angles, heights, lift| {
        push_plate(mesh, part, scale, helm, (angles, heights), lift);
    };
    plate(steel, [-1.20, 1.20], [1.515, 1.704], 0.007);
    plate(trim, [-1.16, 1.16], [1.684, 1.702], 0.014);
    plate(trim, [-1.16, 1.16], [1.518, 1.530], 0.011);
    plate(trim, [-0.055, 0.055], [1.524, 1.690], 0.014);
    for side in [[-0.86, -0.10], [0.10, 0.86]] {
        plate(eye, side, [1.643, 1.659], 0.0085);
        // Lids shade the slit so that it reads as an opening.
        plate(steel, side, [1.657, 1.671], 0.015);
        plate(steel, side, [1.631, 1.645], 0.013);
    }
    for side in [-1.0, 1.0] {
        for column in 0..4 {
            for row in 0..3 {
                let place = (
                    side * (0.20 + column as f32 * 0.13),
                    1.552 + row as f32 * 0.024 + column as f32 * 0.004,
                );
                push_dome(mesh, hollow, scale, helm, place, 0.0062, (0.0078, 0.0));
            }
        }
        push_dome(
            mesh,
            trim,
            scale,
            helm,
            (side * 1.22, 1.664),
            0.021,
            (0.004, 0.013),
        );
    }

    let crest = [
        (1.735, -0.128, 0.004),
        (1.795, -0.103, 0.009),
        (1.848, -0.045, 0.011),
        (1.858, 0.025, 0.011),
        (1.805, 0.092, 0.010),
        (1.720, 0.118, 0.008),
        (1.620, 0.120, 0.004),
    ];
    let crest = Sweep::new(
        crest
            .map(|(y, z, r)| (Vec3::new(0.0, y, z), r))
            .into_iter()
            .collect(),
        Vec3::X,
    );
    push_surface(mesh, trim, scale, &even(8), &even(18), |u, v| {
        crest.surface(u, v)
    });
}

/// Materials of a gauntlet.
pub(crate) struct GauntletFinish {
    /// Plates over the fingers and the back of the hand.
    pub(crate) steel: Part,
    /// Knuckles.
    pub(crate) trim: Part,
    /// Glove under the plates.
    pub(crate) glove: Part,
}

/// Which hand a gauntlet covers.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hand {
    /// Off hand, hanging along the forearm.
    Left,
    /// Weapon hand, closed around the grip that runs along local `+Y`.
    Right,
}

/// Appends a closed fist at `wrist`.
///
/// It is modeled as a right hand around a grip along `+Y`, the wrist toward `+Z`, and the
/// knuckles toward `-Z`.
pub(crate) fn push_gauntlet(
    mesh: &mut SkinnedMeshData,
    finish: &GauntletFinish,
    scale: f32,
    wrist: Vec3,
    hand: Hand,
) {
    let place = Mat4::from_translation(wrist)
        * match hand {
            Hand::Right => Mat4::IDENTITY,
            Hand::Left => Mat4::from_quat(Quat::from_rotation_x(-FRAC_PI_2)),
        };
    let mirrored = hand == Hand::Left;
    let mut shape = |part, us: &[f32], vs: &[f32], at: &dyn Fn(f32, f32) -> Vec3| {
        push_surface(mesh, part, scale, us, vs, |u, v| {
            // Mirroring reverses the winding, so the surface is walked the other way round.
            let point = at(if mirrored { 1.0 - u } else { u }, v);
            let point = if mirrored {
                point * Vec3::new(-1.0, 1.0, 1.0)
            } else {
                point
            };
            place.transform_point3(point)
        });
    };
    let ball = |center: Vec3, radii: Vec3| {
        move |u: f32, v: f32| {
            let ((sin, cos), (rise, out)) = ((u * TAU).sin_cos(), ((v - 0.5) * PI).sin_cos());
            center + Vec3::new(cos * out, rise, -sin * out) * radii
        }
    };

    let palm = ball(
        Vec3::new(0.002, -0.030, 0.012),
        Vec3::new(0.036, 0.056, 0.040),
    );
    shape(finish.glove, &even(12), &even(8), &palm);
    let back = ball(
        Vec3::new(0.037, -0.030, 0.010),
        Vec3::new(0.017, 0.058, 0.042),
    );
    shape(finish.steel, &even(14), &even(10), &back);

    for finger in 0..4 {
        let y = 0.012 - finger as f32 * 0.029;
        let size = [0.96, 1.0, 0.97, 0.86][finger];
        // Around the grip: over the knuckle, across the front, and back into the palm.
        let curl = (0..=6).map(|step| {
            let angle = 0.25 + step as f32 * 0.62;
            let (sin, cos) = angle.sin_cos();
            let reach = 0.041 - step as f32 * 0.0012;
            // Every other point is a joint, where the plate is widest.
            let radius = [0.0155, 0.0132][step % 2] * size;
            (Vec3::new(cos * reach, y, -sin * reach), radius)
        });
        let curl = Sweep::new(curl.collect(), Vec3::Y);
        let rounded = |u: f32, v: f32| {
            let (center, radius) = curl.center(v);
            let end = (v.min(1.0 - v) * 9.0).min(1.0).sqrt();
            center + curl.outward(u, v) * radius * end
        };
        shape(finish.steel, &even(8), &even(16), &rounded);
        let knuckle = ball(
            Vec3::new(0.043, y, -0.021),
            Vec3::new(0.0125, 0.0120, 0.0125) * size,
        );
        shape(finish.trim, &even(8), &even(5), &knuckle);
    }

    let thumb = Sweep::new(
        vec![
            (Vec3::new(0.012, 0.004, 0.046), 0.017),
            (Vec3::new(-0.022, 0.020, 0.046), 0.0165),
            (Vec3::new(-0.048, 0.030, 0.022), 0.0150),
            (Vec3::new(-0.052, 0.030, -0.010), 0.0140),
            (Vec3::new(-0.036, 0.026, -0.036), 0.0115),
        ],
        Vec3::Y,
    );
    shape(finish.steel, &even(8), &even(12), &|u, v| {
        let (center, radius) = thumb.center(v);
        let end = (v.min(1.0 - v) * 9.0).min(1.0).sqrt();
        center + thumb.outward(u, v) * radius * end
    });
}
