// Energy-conserving GGX with multi-scatter compensation, plus clearcoat, cloth,
// and subsurface lobes.

const LOBE_STANDARD: u32 = 0u;
const LOBE_SUBSURFACE: u32 = 1u;
const LOBE_CLEARCOAT: u32 = 2u;
const LOBE_CLOTH: u32 = 3u;

const CLEARCOAT_ALPHA: f32 = 0.012;
const CLEARCOAT_ROUGHNESS: f32 = 0.11;

struct Surface {
    n: vec3<f32>,
    // Smooth geometric normal used by the clearcoat layer.
    coat_n: vec3<f32>,
    v: vec3<f32>,
    ndv: f32,
    diffuse: vec3<f32>,
    f0: vec3<f32>,
    // Squared perceptual roughness.
    alpha: f32,
    roughness: f32,
    // Split-sum environment BRDF scale and bias.
    dfg: vec2<f32>,
    energy: vec3<f32>,
    lobe: u32,
};

fn fresnel_schlick(cos_t: f32, f0: vec3<f32>) -> vec3<f32> {
    let f = pow(clamp(1.0 - cos_t, 0.0, 1.0), 5.0);
    // Reflectance below 2% is treated as cavity occlusion rather than a real material.
    let f90 = clamp(dot(f0, vec3<f32>(16.5)), 0.0, 1.0);
    return f0 + (vec3<f32>(f90) - f0) * f;
}

fn distribution_ggx(ndh: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = (ndh * a2 - ndh) * ndh + 1.0;
    return a2 / max(PI * d * d, 1e-7);
}

// Height-correlated Smith visibility (includes the 1 / (4 NdL NdV) denominator).
fn visibility_smith(ndv: f32, ndl: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = ndl * sqrt((ndv - ndv * a2) * ndv + a2);
    let gl = ndv * sqrt((ndl - ndl * a2) * ndl + a2);
    return 0.5 / max(gv + gl, 1e-5);
}

fn distribution_charlie(ndh: f32, roughness: f32) -> f32 {
    let inv_alpha = 1.0 / max(roughness * roughness, 0.05);
    let sin2 = max(1.0 - ndh * ndh, 0.0078125);
    return (2.0 + inv_alpha) * pow(sin2, inv_alpha * 0.5) / (2.0 * PI);
}

// Analytic fit of the split-sum GGX environment BRDF.
fn environment_brdf(ndv: f32, roughness: f32) -> vec2<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * ndv)) * r.x + r.y;
    return max(vec2<f32>(-1.04, 1.04) * a004 + r.zw, vec2<f32>(0.0));
}

fn make_surface(
    n: vec3<f32>,
    coat_n: vec3<f32>,
    v: vec3<f32>,
    albedo: vec3<f32>,
    roughness: f32,
    metal: f32,
    normal_variance: f32,
    lobe: u32,
) -> Surface {
    var s: Surface;
    s.n = n;
    s.coat_n = coat_n;
    s.v = v;
    s.ndv = clamp(dot(n, v), 1e-3, 1.0);
    // Widen the lobe by screen-space normal variance to suppress specular aliasing.
    let base_alpha = roughness * roughness;
    s.alpha = sqrt(clamp(base_alpha * base_alpha + min(normal_variance * 0.5, 0.18), 0.0004, 1.0));
    s.roughness = sqrt(s.alpha);
    s.diffuse = albedo * (1.0 - metal);
    s.f0 = mix(vec3<f32>(0.04), albedo, metal);
    s.dfg = environment_brdf(s.ndv, s.roughness);
    let single_scatter = max(s.dfg.x + s.dfg.y, 0.1);
    s.energy = vec3<f32>(1.0) + s.f0 * (1.0 / single_scatter - 1.0);
    s.lobe = lobe;
    return s;
}

// Outgoing radiance for one analytic light, already multiplied by the cosine term.
fn shade_light(s: Surface, l: vec3<f32>, radiance: vec3<f32>) -> vec3<f32> {
    let h = safe_normalize(s.v + l, s.n);
    let raw_ndl = dot(s.n, l);
    let ndl = clamp(raw_ndl, 0.0, 1.0);
    let ndh = clamp(dot(s.n, h), 0.0, 1.0);
    let ldh = clamp(dot(l, h), 0.0, 1.0);
    let f = fresnel_schlick(ldh, s.f0);

    var diffuse = s.diffuse * (vec3<f32>(1.0) - f) * (ndl / PI);
    var specular = f * s.energy * (distribution_ggx(ndh, s.alpha) * visibility_smith(s.ndv, ndl, s.alpha) * ndl);

    if (s.lobe == LOBE_SUBSURFACE) {
        // Wrapped diffusion bleeds the albedo tint past the terminator, plus thin back-transmission.
        let wrap = clamp((raw_ndl + 0.45) / 2.1025, 0.0, 1.0);
        let scatter_tint = mix(s.diffuse, sqrt(max(s.diffuse, vec3<f32>(0.0))) * s.diffuse, clamp(1.0 - ndl, 0.0, 1.0));
        let through = pow(clamp(dot(s.v, -safe_normalize(l + s.n * 0.35, l)), 0.0, 1.0), 4.0);
        diffuse = scatter_tint * (wrap / PI) + s.diffuse * through * 0.18;
    } else if (s.lobe == LOBE_CLOTH) {
        // Charlie sheen with Neubelt visibility over a softly wrapped base.
        let sheen_color = mix(vec3<f32>(0.04), sqrt(max(s.diffuse, vec3<f32>(0.0))), 0.45);
        let sheen_vis = 1.0 / (4.0 * max(ndl + s.ndv - ndl * s.ndv, 1e-3));
        specular = sheen_color * (distribution_charlie(ndh, s.roughness) * sheen_vis * ndl);
        diffuse = s.diffuse * (clamp((raw_ndl + 0.25) / 1.5625, 0.0, 1.0) / PI);
    } else if (s.lobe == LOBE_CLEARCOAT) {
        let coat_ndl = clamp(dot(s.coat_n, l), 0.0, 1.0);
        let coat_ndv = clamp(dot(s.coat_n, s.v), 1e-3, 1.0);
        let coat_ndh = clamp(dot(s.coat_n, h), 0.0, 1.0);
        let coat_f = 0.04 + 0.96 * pow(1.0 - ldh, 5.0);
        let coat = coat_f * distribution_ggx(coat_ndh, CLEARCOAT_ALPHA)
            * visibility_smith(coat_ndv, coat_ndl, CLEARCOAT_ALPHA) * coat_ndl;
        return ((diffuse + specular) * (1.0 - coat_f) + vec3<f32>(coat)) * radiance;
    }
    return (diffuse + specular) * radiance;
}

// Specular occlusion derived from ambient occlusion and roughness.
fn specular_occlusion(ndv: f32, ao: f32, roughness: f32) -> f32 {
    return clamp(pow(ndv + ao, exp2(-16.0 * roughness - 1.0)) - 1.0 + ao, 0.0, 1.0);
}

// Colored multi-bounce ambient occlusion: bright surfaces re-emit trapped light.
fn multi_bounce_ao(ao: f32, albedo: vec3<f32>) -> vec3<f32> {
    let a = 2.0404 * albedo - vec3<f32>(0.3324);
    let b = -4.7951 * albedo + vec3<f32>(0.6417);
    let c = 2.7552 * albedo + vec3<f32>(0.6903);
    return max(vec3<f32>(ao), ((ao * a + b) * ao + c) * ao);
}

// Image-based lighting with single- and multi-scatter energy accounted for.
fn shade_environment(s: Surface, ao: f32) -> vec3<f32> {
    let r = reflect(-s.v, s.n);
    // Bend rough reflections back toward the normal to follow the off-specular peak.
    let r_dir = safe_normalize(mix(r, s.n, s.alpha * s.alpha), s.n);
    let radiance = environment_specular(r_dir, s.roughness);
    let irradiance = environment_diffuse(s.n);
    let spec_ao = specular_occlusion(s.ndv, ao, s.roughness);
    let diff_ao = multi_bounce_ao(ao, s.diffuse);

    if (s.lobe == LOBE_CLOTH) {
        let sheen = sqrt(max(s.diffuse, vec3<f32>(0.0))) * pow(1.0 - s.ndv, 3.0) * 0.30;
        return (s.diffuse * diff_ao + sheen * spec_ao) * irradiance;
    }

    let single = s.f0 * s.dfg.x + vec3<f32>(s.dfg.y);
    let ess = s.dfg.x + s.dfg.y;
    let ems = 1.0 - ess;
    let f_avg = s.f0 + (vec3<f32>(1.0) - s.f0) / 21.0;
    let multi = single * f_avg / (vec3<f32>(1.0) - ems * f_avg) * ems;
    let k_diffuse = s.diffuse * (vec3<f32>(1.0) - single - multi);
    var out = single * radiance * spec_ao + (multi * spec_ao + k_diffuse * diff_ao) * irradiance;

    if (s.lobe == LOBE_SUBSURFACE) {
        out = out + s.diffuse * environment_diffuse(-s.v) * diff_ao * 0.12;
    } else if (s.lobe == LOBE_CLEARCOAT) {
        let coat_ndv = clamp(dot(s.coat_n, s.v), 1e-3, 1.0);
        let coat_f = 0.04 + 0.96 * pow(1.0 - coat_ndv, 5.0);
        let coat_r = reflect(-s.v, s.coat_n);
        out = out * (1.0 - coat_f) + environment_specular(coat_r, CLEARCOAT_ROUGHNESS) * coat_f * spec_ao;
    }
    return out;
}
