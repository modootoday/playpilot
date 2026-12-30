struct PostParams {
    bloom_threshold: f32,
    bloom_intensity: f32,
    vignette: f32,
    chromatic_aberration: f32,
    // 1 when the output format does not encode sRGB itself.
    encode_srgb: f32,
    antialias: f32,
    pad0: f32,
    pad1: f32,
};
