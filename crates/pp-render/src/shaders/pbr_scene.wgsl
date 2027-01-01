// Factors of one material. Row zero changes nothing and serves draws without a material.
struct MaterialFactors {
    // w: metalness.
    base_color: vec4<f32>,
    // w: roughness.
    emissive: vec4<f32>,
    // w: normal map strength.
    emissive_map: vec4<f32>,
};

@group(0) @binding(3)
var<storage, read> material_table: array<MaterialFactors>;

@group(1) @binding(0)
var<storage, read> bone_matrices: array<mat4x4<f32>>;
@group(1) @binding(2)
var normal_array: texture_2d_array<f32>;
@group(1) @binding(3)
var orm_array: texture_2d_array<f32>;
@group(1) @binding(5)
var ssao_tex: texture_2d<f32>;
@group(1) @binding(6)
var emissive_array: texture_2d_array<f32>;

const MAX_LAYER: f32 = 5.0;
const LAYER_STONE: u32 = 0u;
const LAYER_MOSS: u32 = 1u;
const LAYER_CLIFF: u32 = 2u;
const LAYER_CLOTH: u32 = 5u;

// Bits above the two lobe bits inside `VsOut.surface.y`, followed by the material table row.
const FLAG_TEXTURED: u32 = 4u;
const FLAG_SKINNED: u32 = 8u;
const MATERIAL_ROW_SHIFT: u32 = 4u;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(4) emissive_ao: vec4<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
    @location(9) tint: vec4<f32>,
    @location(10) emissive_override: vec4<f32>,
    // x: atlas layer, y: static surface mode, w: lobe/texture/material flags.
    @location(11) mat_params: vec4<f32>,
};

struct SkinnedVsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) rm_mat_ao: vec4<f32>,
    @location(6) emissive: vec3<f32>,
    @location(7) weights: vec4<f32>,
    @location(8) joints: vec4<u32>,
    @location(9) model_0: vec4<f32>,
    @location(10) model_1: vec4<f32>,
    @location(11) model_2: vec4<f32>,
    @location(12) model_3: vec4<f32>,
    @location(13) tint: vec4<f32>,
    @location(14) emissive_boost: vec4<f32>,
    // x: atlas layer override, y: bone offset, z: bone count, w: as in `VsIn`.
    @location(15) mat_params: vec4<f32>,
};

struct VsOut {
    @builtin(position) @invariant clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) rough_metal_ao: vec3<f32>,
    @location(4) emissive: vec3<f32>,
    @location(5) uv: vec2<f32>,
    // x: atlas layer, y: lobe, flags, and material row.
    @location(6) @interpolate(flat) surface: vec2<u32>,
    @location(7) @interpolate(flat) water: u32,
};

// Woven cloth always shades with the cloth lobe unless a lobe is requested explicitly.
fn resolve_surface(layer: f32, packed_flags: f32, extra: u32) -> vec2<u32> {
    let id = u32(round(clamp(layer, 0.0, MAX_LAYER)));
    var flags = u32(max(packed_flags, 0.0));
    if (id == LAYER_CLOTH && (flags & 3u) == LOBE_STANDARD) {
        flags = flags | LOBE_CLOTH;
    }
    return vec2<u32>(id, flags | extra);
}

// Turns a normal into world space so that it stays upright on unevenly scaled surfaces.
fn world_normal(model: mat4x4<f32>, n: vec3<f32>) -> vec3<f32> {
    let size = max(max(length(model[0].xyz), length(model[1].xyz)), length(model[2].xyz));
    let inv = 1.0 / max(size, 1e-20);
    let x = model[0].xyz * inv;
    let y = model[1].xyz * inv;
    let z = model[2].xyz * inv;
    // The cofactors equal the inverse transpose up to the determinant, whose sign mirrors them.
    let yz = cross(y, z);
    let turned = yz * n.x + cross(z, x) * n.y + cross(x, y) * n.z;
    return safe_normalize(select(turned, -turned, dot(x, yz) < 0.0), vec3<f32>(0.0, 1.0, 0.0));
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let world_p = model * vec4<f32>(in.pos, 1.0);

    var out: VsOut;
    out.clip_pos = frame.view_proj * world_p;
    out.world_pos = world_p.xyz;
    out.world_normal = world_normal(model, in.normal);
    out.color = in.color * in.tint;
    out.rough_metal_ao = vec3<f32>(in.uv_rm.zw, in.emissive_ao.w);
    out.emissive = select(in.emissive_ao.xyz, in.emissive_override.xyz, in.emissive_override.w > 0.5);
    out.uv = in.uv_rm.xy;
    out.surface = resolve_surface(in.mat_params.x, in.mat_params.w, 0u);
    // Static draw lanes: 1 = opaque water, 2 = explicit biome profile.
    out.water = select(select(0u, 2u, in.mat_params.z > 0.5), 1u, in.mat_params.y > 0.5);
    return out;
}

@vertex
fn vs_skinned(in: SkinnedVsIn) -> VsOut {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let skin = blended_skin_matrix(in.weights, in.joints, in.mat_params);
    let world_p = model * (skin * vec4<f32>(in.pos, 1.0));

    var out: VsOut;
    out.clip_pos = frame.view_proj * world_p;
    out.world_pos = world_p.xyz;
    out.world_normal = safe_normalize(
        (model * (skin * vec4<f32>(in.normal, 0.0))).xyz,
        vec3<f32>(0.0, 1.0, 0.0),
    );
    out.color = in.color * in.tint;
    out.rough_metal_ao = in.rm_mat_ao.xyw;
    out.emissive = in.emissive + in.emissive_boost.xyz;
    out.uv = in.uv;
    let layer = select(in.rm_mat_ao.z, in.mat_params.x, in.mat_params.x > 0.5);
    out.surface = resolve_surface(layer, in.mat_params.w, FLAG_SKINNED);
    out.water = 0u;
    return out;
}

fn hash31(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q = q + dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let e = vec2<f32>(0.0, 1.0);
    let x00 = mix(hash31(i), hash31(i + e.yxx), u.x);
    let x10 = mix(hash31(i + e.xyx), hash31(i + e.yyx), u.x);
    let x01 = mix(hash31(i + e.xxy), hash31(i + e.yxy), u.x);
    let x11 = mix(hash31(i + e.xyy), hash31(i + e.yyy), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

struct LayerSample {
    // Albedo relative to the layer average so vertex colors keep their authored brightness.
    tint: vec3<f32>,
    orm: vec3<f32>,
    height: f32,
    normal_ws: vec3<f32>,
};

fn decode_normal(enc: vec3<f32>, strength: f32) -> vec3<f32> {
    let t = enc * 2.0 - vec3<f32>(1.0);
    return vec3<f32>(t.xy * strength, t.z);
}

// World-space triplanar projection; planes with negligible weight are skipped.
fn sample_triplanar(
    world_pos: vec3<f32>,
    dpx: vec3<f32>,
    dpy: vec3<f32>,
    n: vec3<f32>,
    scale: f32,
    layer: u32,
    normal_strength: f32,
) -> LayerSample {
    var w = pow(abs(n), vec3<f32>(6.0));
    w = w / max(w.x + w.y + w.z, 1e-5);
    w = max(w - vec3<f32>(0.02), vec3<f32>(0.0));
    w = w / max(w.x + w.y + w.z, 1e-5);

    let p = world_pos * scale;
    let gx = dpx * scale;
    let gy = dpy * scale;
    var albedo = vec3<f32>(0.0);
    var orm = vec4<f32>(0.0);
    var normal = vec3<f32>(0.0);
    if (w.x > 0.0) {
        albedo = albedo + w.x * textureSampleGrad(albedo_array, material_sampler, p.zy, layer, gx.zy, gy.zy).rgb;
        orm = orm + w.x * textureSampleGrad(orm_array, material_sampler, p.zy, layer, gx.zy, gy.zy);
        let t = decode_normal(textureSampleGrad(normal_array, material_sampler, p.zy, layer, gx.zy, gy.zy).rgb, normal_strength);
        normal = normal + w.x * vec3<f32>(t.z * n.x, t.y + n.y, t.x + n.z);
    }
    if (w.y > 0.0) {
        albedo = albedo + w.y * textureSampleGrad(albedo_array, material_sampler, p.xz, layer, gx.xz, gy.xz).rgb;
        orm = orm + w.y * textureSampleGrad(orm_array, material_sampler, p.xz, layer, gx.xz, gy.xz);
        let t = decode_normal(textureSampleGrad(normal_array, material_sampler, p.xz, layer, gx.xz, gy.xz).rgb, normal_strength);
        normal = normal + w.y * vec3<f32>(t.x + n.x, t.z * n.y, t.y + n.z);
    }
    if (w.z > 0.0) {
        albedo = albedo + w.z * textureSampleGrad(albedo_array, material_sampler, p.xy, layer, gx.xy, gy.xy).rgb;
        orm = orm + w.z * textureSampleGrad(orm_array, material_sampler, p.xy, layer, gx.xy, gy.xy);
        let t = decode_normal(textureSampleGrad(normal_array, material_sampler, p.xy, layer, gx.xy, gy.xy).rgb, normal_strength);
        normal = normal + w.z * vec3<f32>(t.x + n.x, t.y + n.y, t.z * n.z);
    }

    var out: LayerSample;
    out.tint = albedo / layer_mean_albedo(layer);
    out.orm = orm.rgb;
    out.height = orm.a;
    out.normal_ws = safe_normalize(normal, n);
    return out;
}

// The last mip holds the average color of a layer.
fn layer_mean_albedo(layer: u32) -> vec3<f32> {
    return max(textureSampleLevel(albedo_array, material_sampler, vec2<f32>(0.5), layer, 16.0).rgb, vec3<f32>(0.02));
}

// Rotates a tangent-space normal using a cotangent frame built from screen derivatives.
fn perturb_normal(
    n: vec3<f32>,
    ts: vec3<f32>,
    dpx: vec3<f32>,
    dpy: vec3<f32>,
    duvx: vec2<f32>,
    duvy: vec2<f32>,
) -> vec3<f32> {
    let px = cross(dpy, n);
    let py = cross(n, dpx);
    // Screen-space Y points down, which flips the handedness of both axes.
    let t = -(px * duvx.x + py * duvy.x);
    let b = -(px * duvx.y + py * duvy.y);
    let len2 = max(dot(t, t), dot(b, b));
    if (len2 < 1e-20) {
        return n;
    }
    let inv = inverseSqrt(len2);
    return safe_normalize(t * (inv * ts.x) + b * (inv * ts.y) + n * ts.z, n);
}

// Joint bilateral upsample of the half-resolution ambient occlusion buffer.
fn upsample_ssao(frag_xy: vec2<f32>, view_depth: f32) -> f32 {
    let dims = vec2<i32>(textureDimensions(ssao_tex));
    let p = frag_xy * 0.5 - vec2<f32>(0.5);
    let base = floor(p);
    let f = p - base;
    var sum = 0.0;
    var weight = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        let off = vec2<i32>(i & 1, i >> 1u);
        let s = textureLoad(ssao_tex, clamp(vec2<i32>(base) + off, vec2<i32>(0), dims - vec2<i32>(1)), 0).rg;
        let bilinear = mix(1.0 - f.x, f.x, f32(off.x)) * mix(1.0 - f.y, f.y, f32(off.y));
        let w = (bilinear + 0.01) / (0.01 + abs(s.g - view_depth) / max(view_depth, 0.1));
        sum = sum + s.r * w;
        weight = weight + w;
    }
    return sum / max(weight, 1e-5);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return shade_surface(in, in.world_normal, 1.0);
}

// Two-sided surface that fades out where the color map is transparent.
@fragment
fn fs_cutout(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let color = shade_surface(in, select(-in.world_normal, in.world_normal, front), 1.0);
    let alpha = cutout_alpha(in.uv, dpdx(in.uv), dpdy(in.uv));
    return vec4<f32>(color.rgb, min(alpha / SOLID_ALPHA, 1.0));
}

// See-through surface, as opaque as the color map and the vertex color say.
@fragment
fn fs_blended(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // The occlusion buffer describes the solid surface behind this one.
    let color = shade_surface(in, select(-in.world_normal, in.world_normal, front), 0.0);
    let alpha = cutout_alpha(in.uv, dpdx(in.uv), dpdy(in.uv));
    return vec4<f32>(color.rgb, clamp(alpha * color.a, 0.0, 1.0));
}

// Analytic summed normal waves, not displaced geometry. UVs are canonical
// metre XZ; temporal frequencies are integral harmonics of a common 16s
// interval so phase reduction does not introduce a discontinuity.
fn water_slope(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, direction: vec2<f32>,
               wavelength: f32, amplitude: f32, harmonic: f32, clock: f32) -> vec2<f32> {
    let k = direction / wavelength;
    let footprint = max(abs(dot(dx, k)), abs(dot(dy, k)));
    // Attenuate unresolved slopes continuously before the Nyquist limit.
    if (!(footprint < 0.5)) {
        return vec2<f32>(0.0);
    }
    let visible = 1.0 - smoothstep(0.12, 0.5, footprint);
    let phase = 2.0 * PI * fract(dot(uv, k) - harmonic * clock);
    return direction * (amplitude * visible * cos(phase));
}

fn water_normal(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, base_n: vec3<f32>) -> vec3<f32> {
    // Keep the phase numerically useful for ordinary metre-scale scenes.
    // Much larger UVs or nonfinite time retain the geometric normal.
    if (!(max(abs(uv.x), abs(uv.y)) < 1e7) || !(abs(frame.camera_pos_time.w) < 1e9)) {
        return base_n;
    }
    let clock = fract(frame.camera_pos_time.w / 16.0);
    let slope = water_slope(uv, dx, dy, vec2<f32>(0.94, 0.341174), 30.0, 0.058, 3.0, clock)
              + water_slope(uv, dx, dy, vec2<f32>(-0.42, 0.907524), 19.0, 0.054, 7.0, clock)
              + water_slope(uv, dx, dy, vec2<f32>(0.64, -0.768375), 4.5, 0.025, 13.0, clock);
    return safe_normalize(base_n - vec3<f32>(slope.x, 0.0, slope.y), base_n);
}

fn shade_opaque_water(in: VsOut, base_n: vec3<f32>, v: vec3<f32>,
                      duvx: vec2<f32>, duvy: vec2<f32>) -> vec4<f32> {
    let n = water_normal(in.uv, duvx, duvy, base_n);
    let l = sun_direction();
    // IOR 1.333 gives normal-incidence dielectric reflectance ~0.0204.
    let f0 = vec3<f32>(0.0204);
    let nv = clamp(dot(n, v), 0.0, 1.0);
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - nv, 5.0);
    let rough = clamp(in.rough_metal_ao.x, 0.065, 0.35);
    var surface = make_surface(n, base_n, v, vec3<f32>(0.0), rough, 0.0, 0.0, LOBE_STANDARD);
    surface.f0 = f0;
    let single_scatter = max(surface.dfg.x + surface.dfg.y, 0.1);
    surface.energy = vec3<f32>(1.0) + f0 * (1.0 / single_scatter - 1.0);
    let sun = shade_light(surface, l, sun_radiance() * sun_visibility(in.world_pos, base_n, l));
    // Reflect the analytic environment background; the direct GGX term
    // represents the sun separately, avoiding its aureole being counted twice.
    let reflected = sky_gradient(reflect(-v, n), rough) * environment_scale();
    let body = max(in.color.rgb, vec3<f32>(0.0)) * environment_diffuse(base_n);
    let color = body * (vec3<f32>(1.0) - fresnel) + reflected * fresnel + sun;
    return vec4<f32>(max(apply_fog(color, in.world_pos), vec3<f32>(0.0)), 1.0);
}

// Irregular world-space short-leaf markings. Each cell has a different
// jittered center, direction, width and length. Neighbor evaluation keeps
// marks continuous across cell boundaries. This is surface detail, not
// rooted geometry or an ecological simulation.
fn biome_leaf_marks(world_xz: vec2<f32>, footprint: f32) -> f32 {
    let p = world_xz * 12.0;
    let cell = floor(p);
    let f = fract(p);
    let aa = clamp(footprint * 12.0, 0.015, 0.65);
    var leaf = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let off = vec2<f32>(f32(x), f32(y));
            let key = cell + off;
            let h0 = hash31(vec3<f32>(key, 13.7));
            let h1 = hash31(vec3<f32>(key, 29.1));
            let h2 = hash31(vec3<f32>(key, 71.3));
            let q = f - off - (vec2<f32>(h0,h1)*0.76 + vec2<f32>(0.12));
            let a = h2 * 6.2831853;
            let axis = vec2<f32>(cos(a), sin(a));
            let long = dot(q, axis);
            let across = dot(q, vec2<f32>(-axis.y, axis.x));
            let half_len = 0.42 + 0.28*h1;
            let half_width = 0.075 + 0.11*h0;
            let taper = max(0.08, 1.0 - abs(long)/half_len);
            let distance = max(abs(long)-half_len, abs(across)-half_width*taper);
            let mark = 1.0 - smoothstep(-aa, aa, distance);
            leaf = max(leaf, mark * (0.64 + 0.36*h2));
        }
    }
    return leaf;
}

// `ssao_weight` scales how much the screen-space occlusion buffer darkens the surface.
fn shade_surface(in: VsOut, world_normal: vec3<f32>, ssao_weight: f32) -> vec4<f32> {
    // Derivatives are taken once in uniform control flow, then passed to textureSampleGrad.
    let dpx = dpdx(in.world_pos);
    let dpy = dpdy(in.world_pos);
    let duvx = dpdx(in.uv);
    let duvy = dpdy(in.uv);
    let dnx = dpdx(world_normal);
    let dny = dpdy(world_normal);

    let base_n = safe_normalize(world_normal, vec3<f32>(0.0, 1.0, 0.0));
    let to_cam = frame.camera_pos_time.xyz - in.world_pos;
    let cam_dist = length(to_cam);
    let v = to_cam / max(cam_dist, 1e-5);
    let l_sun = sun_direction();
    let normal_maps = frame.feature_params.z > 0.5;

    // Only the solid static built-in lane packs the water marker. A tilted
    // surface is outside the horizontal metre-XZ contract and uses PBR.
    if (in.water == 1u && base_n.y > 0.9) {
        return shade_opaque_water(in, base_n, v, duvx, duvy);
    }

    let layer = in.surface.x;
    let lobe = in.surface.y & 3u;
    let is_textured = (in.surface.y & FLAG_TEXTURED) != 0u;
    let is_skinned = (in.surface.y & FLAG_SKINNED) != 0u;

    let factors = material_table[in.surface.y >> MATERIAL_ROW_SHIFT];

    var albedo = max(in.color.rgb, vec3<f32>(0.0)) * factors.base_color.rgb;
    var rough = clamp(in.rough_metal_ao.x * factors.emissive.w, 0.045, 1.0);
    var metal = clamp(in.rough_metal_ao.y * factors.base_color.w, 0.0, 1.0);
    var ao = clamp(in.rough_metal_ao.z, 0.0, 1.0);
    var n = base_n;
    var emissive = in.emissive + factors.emissive.rgb;

    if (is_textured) {
        // Authored texture set: single-layer arrays addressed by mesh UVs.
        albedo = albedo * textureSampleGrad(albedo_array, material_sampler, in.uv, 0u, duvx, duvy).rgb;
        let orm = textureSampleGrad(orm_array, material_sampler, in.uv, 0u, duvx, duvy).rgb;
        ao = ao * orm.r;
        rough = clamp(rough * orm.g, 0.045, 1.0);
        metal = metal * orm.b;
        if (normal_maps) {
            var ts = decode_normal(textureSampleGrad(normal_array, material_sampler, in.uv, 0u, duvx, duvy).rgb, factors.emissive_map.w);
            // Authored maps point green up the image while V grows downward.
            ts.y = -ts.y;
            n = perturb_normal(base_n, ts, dpx, dpy, duvx, duvy);
        }
        let glow = textureSampleGrad(emissive_array, material_sampler, in.uv, 0u, duvx, duvy).rgb;
        emissive = emissive + glow * factors.emissive_map.rgb;
    } else {
        // Emissive props and smooth props without an assigned layer keep their vertex material.
        let glow = smoothstep(0.05, 0.40, dot(in.emissive, in.emissive));
        let unassigned = !is_skinned && layer == LAYER_STONE;
        let stone_gate = (1.0 - smoothstep(0.45, 0.78, metal)) * smoothstep(0.48, 0.66, rough);
        let mask = (1.0 - glow) * select(1.0, stone_gate, unassigned);
        let fade = 1.0 - smoothstep(70.0, 190.0, cam_dist);
        let nrm_scale = select(0.0, 1.0, normal_maps);

        if (is_skinned && mask > 0.01) {
            let uv = in.uv * 1.6;
            let gx = duvx * 1.6;
            let gy = duvy * 1.6;
            let tint = textureSampleGrad(albedo_array, material_sampler, uv, layer, gx, gy).rgb / layer_mean_albedo(layer);
            let orm = textureSampleGrad(orm_array, material_sampler, uv, layer, gx, gy).rgb;
            let ts = decode_normal(textureSampleGrad(normal_array, material_sampler, uv, layer, gx, gy).rgb, 0.8 * nrm_scale * mask * fade);
            albedo = albedo * mix(vec3<f32>(1.0), tint, 0.55 * mask);
            rough = clamp(mix(rough, orm.g, 0.40 * mask), 0.06, 1.0);
            metal = clamp(mix(metal, orm.b, 0.26 * mask), 0.0, 1.0);
            ao = ao * mix(1.0, orm.r, 0.55 * mask);
            n = perturb_normal(base_n, ts, dpx, dpy, duvx, duvy);
        } else if (mask > 0.01) {
            // Reconstruct absolute material coordinates only here. The offset
            // is constant across a frame; derivatives stay render-local.
            var material_pos = in.world_pos + frame.material_origin.xyz;
            // Rebased material coordinates outside a practical f32 phase
            // domain are not reliable. Keep the legacy local lookup instead
            // of sampling nonfinite/overflowed coordinates. Zero-origin
            // callers retain their existing behavior without this opt-in guard.
            if (any(frame.material_origin.xyz != vec3<f32>(0.0)) &&
                !all(abs(material_pos) <= vec3<f32>(1e7))) {
                material_pos = in.world_pos;
            }
            let macro_n = noise3(material_pos * 0.31);
            let strength = nrm_scale * mask * fade;
            let scale = select(0.24, 0.19, layer == LAYER_MOSS || layer == LAYER_CLIFF);
            var s = sample_triplanar(material_pos, dpx, dpy, base_n, scale, layer, strength);

            if (layer == LAYER_MOSS) {
                // Height-aware splat: ledges poke through the moss before the slope fully turns to rock.
                let slope = 1.0 - clamp(base_n.y, 0.0, 1.0);
                let cover = smoothstep(0.10, 0.42, slope + (macro_n - 0.5) * 0.14);
                if (cover > 0.005) {
                    let cliff = sample_triplanar(material_pos, dpx, dpy, base_n, 0.13, LAYER_CLIFF, strength);
                    let rock_h = cliff.height + cover * 2.0 - 1.0;
                    let moss_h = s.height + 1.0 - cover * 2.0;
                    let t = clamp((rock_h - moss_h) / 0.36 + 0.5, 0.0, 1.0);
                    s.tint = mix(s.tint, cliff.tint, t);
                    s.orm = mix(s.orm, cliff.orm, t);
                    s.normal_ws = safe_normalize(mix(s.normal_ws, cliff.normal_ws, t), base_n);
                }
            }

            // Low-frequency tone drift hides texture repetition.
            let drift = 0.86 + 0.28 * macro_n;
            albedo = albedo * mix(vec3<f32>(1.0), s.tint * drift, 0.80 * mask * fade);
            rough = clamp(mix(rough, s.orm.g, 0.60 * mask), 0.06, 1.0);
            ao = ao * mix(1.0, s.orm.r, 0.75 * mask * fade);
            n = s.normal_ws;
        }
    }

    // Explicit generated-only cover/dry profiles. Zero cover is an exact
    // bypass; ordinary material, texture, skin and water paths never enter.
    if (in.water == 2u && in.uv.x > 0.0) {
        let canonical = in.world_pos + frame.material_origin.xyz;
        if (all(abs(canonical) <= vec3<f32>(1e7))) {
            let cover = clamp(in.uv.x, 0.0, 1.0);
            let dry = clamp(in.uv.y, 0.0, 1.0);
            let footprint = max(length(dpx.xz), length(dpy.xz));
            // Fade the fine signal to its area-average approximation when
            // the projected leaf scale becomes subpixel; broad patch remains.
            let fine = 1.0 - smoothstep(0.014, 0.073, footprint);
            let patch_fade = 1.0 - smoothstep(0.45, 1.9, footprint);
            let clump_fade = 1.0 - smoothstep(0.08, 0.34, footprint);
            var patch_noise = 0.5;
            var clump = 0.5;
            if (patch_fade > 0.0) {
                patch_noise = mix(0.5, noise3(vec3<f32>(canonical.xz*0.51, 1.7)), patch_fade);
            }
            if (clump_fade > 0.0) {
                clump = mix(0.5, noise3(vec3<f32>(canonical.xz*2.9, 4.2)), clump_fade);
            }
            let local_cover = clamp(cover + cover*(1.0-cover)*(patch_noise-0.5)*2.0, 0.0, 1.0);
            var leaf = 0.40;
            if (fine > 0.0) {
                leaf = mix(leaf, biome_leaf_marks(canonical.xz, footprint), fine);
            }
            let color_leaf = mix(vec3<f32>(0.105,0.225,0.043), vec3<f32>(0.245,0.173,0.071), dry);
            let leaf_tone = (0.54 + 1.30*leaf) * (0.78 + 0.44*clump);
            let floor_color = color_leaf * leaf_tone;
            let coverage = local_cover * (0.68 + 0.32*leaf);
            albedo = mix(albedo, floor_color, coverage);
            rough = mix(rough, 0.88 + 0.08*dry, coverage);
            n = safe_normalize(mix(n, base_n, coverage), base_n);
        }
    }

    let variance = dot(dnx, dnx) + dot(dny, dny);
    let surf = make_surface(n, base_n, v, albedo, rough, metal, variance, lobe);

    // Direct light is never darkened by ambient occlusion.
    let sun_vis = sun_visibility(in.world_pos, base_n, l_sun);
    var color = shade_light(surf, l_sun, sun_radiance() * sun_vis);

    let light_count = i32(clamp(frame.counts.x, 0.0, 16.0));
    for (var i = 0; i < light_count; i = i + 1) {
        let light = frame.point_lights[i];
        let delta = light.pos_radius.xyz - in.world_pos;
        let d2 = dot(delta, delta);
        let radius = max(light.pos_radius.w, 0.1);
        if (d2 < radius * radius) {
            let d = sqrt(max(d2, 1e-5));
            let window = 1.0 - d / radius;
            let atten = window * window / (1.0 + d2 * 0.20);
            color = color + shade_light(surf, delta / d, light.color_intensity.xyz * (light.color_intensity.w * atten));
        }
    }

    if (frame.feature_params.x > 0.5) {
        let view_depth = -(frame.view * vec4<f32>(in.world_pos, 1.0)).z;
        ao = ao * mix(1.0, upsample_ssao(in.clip_pos.xy, view_depth), clamp(frame.feature_params.w, 0.0, 1.0) * ssao_weight);
    }
    color = color + shade_environment(surf, ao) + emissive;
    color = apply_fog(color, in.world_pos);
    return vec4<f32>(max(color, vec3<f32>(0.0)), in.color.a);
}
