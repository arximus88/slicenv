// Накопичення кадрів «Фото» (photo/accum.rs): повноекранний трикутник копіює текстуру
// піксель у піксель. Змішування задає пайплайн: у буфер накопичення — з вагою кадру
// (сталий колір змішування), назад у ціль кадру — без змішування.

@group(0) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs_full(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_copy(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(textureLoad(src, vec2<i32>(pos.xy), 0).rgb, 1.0);
}
