//! Armor surfacing for meshes without texture coordinates: a metric unwrap, brass trim and
//! grime painted into the vertices, and generated steel plate and chain mail textures.

use std::collections::{BTreeMap, HashMap};
use std::f32::consts::TAU;

use pp_assets::{TextureAssetChunk, TexturePixelFormat, generate_rgba8_mipmaps};
use pp_base::{EngineResult, Vec3};
use pp_render::{
    GpuSceneRenderer, GpuTextureSetId, MaterialTextures, SkinnedMeshData, SurfaceCoverage,
};

const TEXTURE_SIZE: usize = 1024;
/// Meters covered by one repeat of the steel texture.
const PLATE_TILE: f32 = 0.30;
/// Meters covered by one repeat of the mail texture.
const MAIL_TILE: f32 = 0.12;
/// Mail rings across one repeat; even, so that the staggered rows tile.
const MAIL_RINGS: i32 = 16;
const SCRATCHES: u32 = 260;

/// Width of the brass edge of a plate in meters.
const TRIM_WIDTH: f32 = 0.009;
const BRASS: Vec3 = Vec3::new(0.78, 0.55, 0.24);

/// Armor surface with its own textures.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Armor {
    /// Polished steel with dents and scratches, edged with brass.
    Plate,
    /// Interlinked rings.
    Mail,
}

impl Armor {
    fn tile(self) -> f32 {
        match self {
            Self::Plate => PLATE_TILE,
            Self::Mail => MAIL_TILE,
        }
    }

    /// Generates and uploads the textures of this surface.
    pub(crate) fn textures(self, renderer: &mut GpuSceneRenderer) -> EngineResult<GpuTextureSetId> {
        let texels = match self {
            Self::Plate => plate_texels(),
            Self::Mail => mail_texels(),
        };
        let texel_size = self.tile() / TEXTURE_SIZE as f32;
        let chunk = |format, pixels: Vec<u8>| -> EngineResult<_> {
            let size = TEXTURE_SIZE as u32;
            Ok(TextureAssetChunk {
                width: size,
                height: size,
                format,
                mips: generate_rgba8_mipmaps(size, size, &pixels)?,
            })
        };
        let byte = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
        let color = |t: &Texel| [byte(t.tone[0]), byte(t.tone[1]), byte(t.tone[2]), 255];
        let orm = |t: &Texel| [byte(t.occlusion), byte(t.roughness), byte(t.metal), 255];
        let at = |x: usize, y: usize| {
            texels[(y % TEXTURE_SIZE) * TEXTURE_SIZE + x % TEXTURE_SIZE].height
        };
        let normals = (0..TEXTURE_SIZE * TEXTURE_SIZE).flat_map(|index| {
            let (x, y) = (index % TEXTURE_SIZE, index / TEXTURE_SIZE);
            let before = TEXTURE_SIZE - 1;
            let across = at(x + 1, y) - at(x + before, y);
            let down = at(x, y + 1) - at(x, y + before);
            // Green points up the image while rows run downward.
            let n = Vec3::new(-across, down, 2.0 * texel_size).normalize_or(Vec3::Z) * 0.5;
            [byte(n.x + 0.5), byte(n.y + 0.5), byte(n.z + 0.5), 255]
        });
        renderer.upload_texture_set(&MaterialTextures {
            base_color: &chunk(
                TexturePixelFormat::Rgba8UnormSrgb,
                texels.iter().flat_map(color).collect(),
            )?,
            normal: Some(&chunk(TexturePixelFormat::Rgba8Unorm, normals.collect())?),
            occlusion_roughness_metallic: Some(&chunk(
                TexturePixelFormat::Rgba8Unorm,
                texels.iter().flat_map(orm).collect(),
            )?),
            emissive: None,
            coverage: SurfaceCoverage::Solid,
        })
    }

    /// Gives `mesh` texture coordinates in the bind pose and grime in its folds.
    pub(crate) fn dress(self, mesh: &mut SkinnedMeshData) {
        paint_folds(mesh);
        if self == Self::Plate {
            paint_stains(mesh);
        }
        unwrap(mesh, self.tile());
    }
}

/// Position key shared by every vertex at one point.
fn point(position: [f32; 3]) -> [u32; 3] {
    // Adding zero turns negative zero into positive zero.
    position.map(|x| (x + 0.0).to_bits())
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Projects every triangle along the axis it faces most, splitting vertices between axes.
fn unwrap(mesh: &mut SkinnedMeshData, tile: f32) {
    let mut split = HashMap::new();
    let mut vertices = Vec::with_capacity(mesh.vertices.len());
    for triangle in mesh.indices.as_chunks_mut::<3>().0 {
        let [a, b, c] = triangle.map(|i| Vec3::from_array(mesh.vertices[i as usize].pos));
        let facing = (b - a).cross(c - a).abs();
        let axis = if facing.x >= facing.y && facing.x >= facing.z {
            0
        } else if facing.y >= facing.z {
            1
        } else {
            2
        };
        for index in triangle {
            *index = *split.entry((*index, axis)).or_insert_with(|| {
                let mut vertex = mesh.vertices[*index as usize];
                let [x, y, z] = vertex.pos.map(|x| x / tile);
                vertex.uv = [[z, -y], [x, z], [x, -y]][axis];
                vertices.push(vertex);
                vertices.len() as u32 - 1
            });
        }
    }
    mesh.vertices = vertices;
}

/// Darkens and roughens concave areas, where polish does not reach.
fn paint_folds(mesh: &mut SkinnedMeshData) {
    // Sum of neighbor directions weighted by how far they rise above the surface.
    let mut rise = vec![(0.0_f32, 0.0_f32); mesh.vertices.len()];
    for &[a, b, c] in mesh.indices.as_chunks::<3>().0 {
        for (from, to) in [(a, b), (b, c), (c, a), (b, a), (c, b), (a, c)] {
            let vertex = &mesh.vertices[from as usize];
            let edge =
                Vec3::from_array(mesh.vertices[to as usize].pos) - Vec3::from_array(vertex.pos);
            let sum = &mut rise[from as usize];
            sum.0 += Vec3::from_array(vertex.normal).dot(edge.normalize_or_zero());
            sum.1 += 1.0;
        }
    }
    for (vertex, (sum, count)) in mesh.vertices.iter_mut().zip(rise) {
        let fold = smoothstep(0.02, 0.30, sum / f32::max(count, 1.0));
        for channel in &mut vertex.color[..3] {
            *channel *= 1.0 - 0.55 * fold;
        }
        let [roughness, _, _, occlusion] = &mut vertex.rough_metal_mat_ao;
        *roughness = (*roughness * (1.0 + 0.6 * fold)).min(1.0);
        *occlusion *= 1.0 - 0.5 * fold;
    }
}

/// Dulls patches of the surface. The noise is solid, so it has no seams between projections.
fn paint_stains(mesh: &mut SkinnedMeshData) {
    for vertex in &mut mesh.vertices {
        let position = Vec3::from_array(vertex.pos);
        let patches = solid_noise(position / 0.085, 31) * 0.55
            + solid_noise(position / 0.036, 32) * 0.30
            + solid_noise(position / 0.016, 33) * 0.15;
        let stain = smoothstep(0.50, 0.74, patches);
        let [r, g, b, alpha] = vertex.color;
        // Stains lean brown, bare metal stays neutral.
        let tint = Vec3::ONE.lerp(Vec3::new(0.64, 0.58, 0.50), stain);
        vertex.color = (Vec3::new(r, g, b) * tint).extend(alpha).to_array();
        let [roughness, metal, _, _] = &mut vertex.rough_metal_mat_ao;
        *roughness = (*roughness * (1.0 + 0.65 * stain)).min(1.0);
        *metal *= 1.0 - 0.2 * stain;
    }
}

/// Points on the open borders of `mesh`, where only one triangle uses an edge.
fn border(mesh: &SkinnedMeshData) -> Vec<Vec3> {
    let mut uses = BTreeMap::new();
    for &[a, b, c] in mesh.indices.as_chunks::<3>().0 {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            let ends = [from, to].map(|i| mesh.vertices[i as usize].pos);
            let mut key = ends.map(point);
            key.sort_unstable();
            uses.entry(key).or_insert((0, ends)).0 += 1;
        }
    }
    uses.into_values()
        .filter(|(count, _)| *count == 1)
        .flat_map(|(_, [from, to])| {
            let (from, to) = (Vec3::from_array(from), Vec3::from_array(to));
            [from, from.midpoint(to)]
        })
        .collect()
}

/// Edges the open borders of `mesh` with brass.
pub(crate) fn paint_trim(mesh: &mut SkinnedMeshData) {
    let border = border(mesh);
    for vertex in &mut mesh.vertices {
        let position = Vec3::from_array(vertex.pos);
        let nearest = border
            .iter()
            .map(|p| p.distance_squared(position))
            .fold(f32::MAX, f32::min);
        let trim = 1.0 - smoothstep(TRIM_WIDTH * 0.7, TRIM_WIDTH * 1.3, nearest.sqrt());
        let [r, g, b, alpha] = vertex.color;
        vertex.color = Vec3::new(r, g, b)
            .lerp(BRASS, trim)
            .extend(alpha)
            .to_array();
    }
}

/// One texel in linear material terms; heights are in meters.
#[derive(Copy, Clone, Debug)]
struct Texel {
    height: f32,
    tone: [f32; 3],
    roughness: f32,
    metal: f32,
    occlusion: f32,
}

fn texels(sample: impl Fn(usize, f32, f32) -> Texel) -> Vec<Texel> {
    (0..TEXTURE_SIZE * TEXTURE_SIZE)
        .map(|index| {
            let u = (index % TEXTURE_SIZE) as f32 / TEXTURE_SIZE as f32;
            let v = (index / TEXTURE_SIZE) as f32 / TEXTURE_SIZE as f32;
            sample(index, u, v)
        })
        .collect()
}

/// Uniform pseudo-random number in `0..1` for a lattice point.
fn random(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ seed.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32
}

/// Smooth noise in `0..1` that repeats after `period` cells.
fn noise(u: f32, v: f32, period: (i32, i32), seed: u32) -> f32 {
    let (x, y) = (u * period.0 as f32, v * period.1 as f32);
    let (cell_x, cell_y) = (x.floor(), y.floor());
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy) = (ease(x - cell_x), ease(y - cell_y));
    let corner = |dx: i32, dy: i32| {
        let wrap = |cell: f32, step: i32, period: i32| (cell as i32 + step).rem_euclid(period);
        random(wrap(cell_x, dx, period.0), wrap(cell_y, dy, period.1), seed)
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    mix(
        mix(corner(0, 0), corner(1, 0), fx),
        mix(corner(0, 1), corner(1, 1), fx),
        fy,
    )
}

/// Smooth noise in `0..1` with one cell per unit.
fn solid_noise(position: Vec3, seed: u32) -> f32 {
    let cell = position.floor();
    let t = position - cell;
    let t = t * t * (Vec3::splat(3.0) - 2.0 * t);
    let corner = |dx: i32, dy: i32, dz: i32| {
        let layer = (cell.z as i32 + dz) as u32;
        let salt = seed.wrapping_add(layer.wrapping_mul(0x27D4_EB2F));
        random(cell.x as i32 + dx, cell.y as i32 + dy, salt)
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let face = |dz| {
        mix(
            mix(corner(0, 0, dz), corner(1, 0, dz), t.x),
            mix(corner(0, 1, dz), corner(1, 1, dz), t.x),
            t.y,
        )
    };
    mix(face(0), face(1), t.z)
}

/// Depth in `0..1` of thin scratches scattered over the texture.
fn scratches() -> Vec<f32> {
    let size = TEXTURE_SIZE as f32;
    let mut depth = vec![0.0_f32; TEXTURE_SIZE * TEXTURE_SIZE];
    for id in 0..SCRATCHES {
        let pick = |salt| random(id as i32, salt, 71);
        let heading = pick(2) * TAU;
        let length = 20.0 + 170.0 * pick(3) * pick(3);
        let strength = 0.25 + 0.75 * pick(4);
        let bend = (pick(5) - 0.5) * 0.004;
        let (mut x, mut y) = (pick(0) * size, pick(1) * size);
        for step in 0..length as u32 {
            let along = step as f32 / length;
            let angle = heading + bend * step as f32;
            x += angle.cos();
            y += angle.sin();
            let wrap = |x: f32| x.rem_euclid(size) as usize % TEXTURE_SIZE;
            let texel = &mut depth[wrap(y) * TEXTURE_SIZE + wrap(x)];
            *texel = texel.max(strength * (along * (1.0 - along) * 4.0));
        }
    }
    depth
}

fn plate_texels() -> Vec<Texel> {
    let scratches = scratches();
    texels(|index, u, v| {
        let dents = noise(u, v, (9, 9), 1) * 0.65 + noise(u, v, (19, 19), 2) * 0.35;
        let brushed = noise(u, v, (24, 420), 3) * 0.6 + noise(u, v, (40, 700), 4) * 0.4;
        let speckle = noise(u, v, (23, 23), 5) * 0.6 + noise(u, v, (61, 61), 6) * 0.4;
        let pit =
            smoothstep(0.84, 0.95, noise(u, v, (150, 150), 8)) * smoothstep(0.45, 0.70, speckle);
        let scratch = scratches[index];
        let tone = 0.92 - 0.10 * speckle - 0.35 * pit + 0.10 * scratch;
        Texel {
            height: 0.0011 * dents + 0.000_012 * brushed - 0.000_12 * scratch - 0.000_15 * pit,
            tone: [tone; 3],
            roughness: 0.38 + 0.10 * brushed + 0.16 * speckle + 0.18 * scratch + 0.2 * pit,
            metal: 1.0 - 0.4 * pit,
            occlusion: 1.0 - 0.3 * pit,
        }
    })
}

fn mail_texels() -> Vec<Texel> {
    // Distances are measured in ring spacings. Rows overlap, so rings interlock.
    const RADIUS: f32 = 0.56;
    const WIRE: f32 = 0.15;
    const ROW: f32 = 0.5;
    let spacing = MAIL_TILE / MAIL_RINGS as f32;
    texels(|_, u, v| {
        let (x, y) = (u * MAIL_RINGS as f32, v * MAIL_RINGS as f32);
        let mut top = -1.0_f32;
        let row = (y / ROW).floor() as i32;
        for near in row - 2..=row + 3 {
            let lean = if near.rem_euclid(2) == 0 { 0.32 } else { -0.32 };
            let offset = if near.rem_euclid(2) == 0 { 0.0 } else { 0.5 };
            let dy = y - near as f32 * ROW;
            let column = (x - offset).round();
            for side in [-1.0, 0.0, 1.0] {
                let dx = x - offset - column - side;
                let from_wire = (dx.hypot(dy) - RADIUS).abs();
                if from_wire < WIRE {
                    let round = (WIRE * WIRE - from_wire * from_wire).sqrt();
                    top = top.max(round + lean * dx);
                }
            }
        }
        let covered = smoothstep(-0.25, 0.10, top);
        let wear = noise(u, v, (11, 11), 21);
        let tone = 0.10 + covered * (0.72 + 0.18 * wear);
        Texel {
            height: spacing * 0.8 * top.max(-0.3),
            tone: [tone, tone * 0.98, tone * 0.95],
            roughness: 0.95 - covered * (0.42 + 0.12 * wear),
            metal: 0.2 + 0.8 * covered,
            occlusion: 0.35 + 0.65 * covered,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_base::Mat4;
    use pp_render::{HUMANOID_BONE_COUNT, SkinnedVertex};

    /// Flat square of `cells` by `cells` quads, half a meter wide.
    fn sheet(cells: u32) -> SkinnedMeshData {
        let vertices = (0..=cells).flat_map(|y| (0..=cells).map(move |x| (x, y)));
        let quads = (0..cells).flat_map(|y| (0..cells).map(move |x| y * (cells + 1) + x));
        SkinnedMeshData {
            vertices: vertices
                .map(|(x, y)| SkinnedVertex {
                    pos: [x, y, 0].map(|i| i as f32 * 0.5 / cells as f32),
                    normal: [0.0, 0.0, 1.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0; 2],
                    color: [0.4, 0.4, 0.4, 1.0],
                    rough_metal_mat_ao: [0.5, 1.0, 0.0, 1.0],
                    emissive: [0.0; 3],
                    joints: [0; 4],
                    weights: [1.0, 0.0, 0.0, 0.0],
                })
                .collect(),
            indices: quads
                .flat_map(|i| [i, i + 1, i + cells + 2, i, i + cells + 2, i + cells + 1])
                .collect(),
            bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
        }
    }

    #[test]
    fn plates_get_metric_coordinates_and_brass_only_at_their_border() {
        let mut mesh = sheet(20);
        paint_trim(&mut mesh);
        let brass: Vec<_> = mesh.vertices.iter().map(|v| (v.pos, v.color[0])).collect();
        Armor::Plate.dress(&mut mesh);
        assert!(mesh.is_valid());
        for vertex in &mesh.vertices {
            let [x, y, _] = vertex.pos;
            assert!((vertex.uv[0] * PLATE_TILE - x).abs() < 1e-5);
            assert!((vertex.uv[1] * PLATE_TILE + y).abs() < 1e-5);
        }
        for ([x, y, _], red) in brass {
            let edge = x.min(y).min(0.5 - x).min(0.5 - y);
            assert_eq!(red > 0.7, edge < 1e-4, "at {x}, {y}");
        }
    }

    #[test]
    fn textures_repeat_without_a_seam() {
        for texels in [plate_texels(), mail_texels()] {
            let height = |x: usize, y: usize| texels[y * TEXTURE_SIZE + x].height;
            let last = TEXTURE_SIZE - 1;
            let step = |across: &dyn Fn(usize) -> f32| {
                (0..TEXTURE_SIZE).map(across).sum::<f32>() / TEXTURE_SIZE as f32
            };
            let seam = step(&|y| (height(last, y) - height(0, y)).abs());
            let inside = step(&|y| (height(300, y) - height(301, y)).abs());
            assert!(seam < inside * 3.0 + 1e-7, "{seam} against {inside}");
            let seam = step(&|x| (height(x, last) - height(x, 0)).abs());
            let inside = step(&|x| (height(x, 300) - height(x, 301)).abs());
            assert!(seam < inside * 3.0 + 1e-7, "{seam} against {inside}");
        }
    }
}
