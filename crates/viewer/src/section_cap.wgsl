struct Globals {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    light_top: vec4<f32>,
    light_front: vec4<f32>,
    model_color: vec4<f32>,
    // w — крок штриховки в пікселях кадру (біти f32); 0 — без неї.
    toolpath_view: vec4<u32>,
    clip_plane: vec4<f32>,
}
@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var winding: texture_multisampled_2d<f32>;

@vertex
fn vs(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return globals.view_proj * vec4<f32>(position, 1.0);
}

@fragment
fn fs_count(@builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return vec4<f32>(select(-1.0, 1.0, front));
}

struct Covered {
    @builtin(position) pos: vec4<f32>,
    // Координата поперек штриховки, мм: рух площини вздовж її нормалі лінії не зсуває.
    @location(0) across: f32,
}

@vertex
fn vs_cap(@location(0) position: vec3<f32>) -> Covered {
    let n = normalize(globals.clip_plane.xyz);
    let up = select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.z) > 0.9);
    let u = normalize(cross(up, n));
    let diagonal = (u + cross(n, u)) * 0.70710678;
    return Covered(globals.view_proj * vec4<f32>(position, 1.0), dot(position, diagonal));
}

// Штриховка під 45°, 0…1. Крок у мм — степінь двійки, тож лінії нерухомі в площині; коли на
// екрані вони зближуються, кожна друга плавно згасає, і видимий крок лишається близьким до
// заданого без стрибків під час наближення й обертання.
fn hatch(across: f32) -> f32 {
    let wanted = bitcast<f32>(globals.toolpath_view.w);
    // Міліметрів на піксель упоперек ліній.
    let pixel = max(length(vec2<f32>(dpdx(across), dpdy(across))), 1e-6);
    if wanted <= 0.0 { return 0.0; }
    let target_mm = wanted * pixel;
    let step_mm = exp2(floor(log2(target_mm)));
    let line = round(across / step_mm);
    let odd = abs(line - 2.0 * round(line * 0.5)) > 0.5;
    let weight = select(1.0, 2.0 - target_mm / step_mm, odd);
    let width = wanted * 0.12;
    let away = abs(across - line * step_mm) / pixel;
    return weight * clamp(width * 0.5 + 0.5 - away, 0.0, 1.0);
}

// Які семпли пікселя всередині матеріалу.
fn inside(pos: vec4<f32>) -> u32 {
    var mask = 0u;
    for (var i = 0u; i < 4u; i++) {
        if abs(textureLoad(winding, vec2<i32>(pos.xy), i32(i)).r) > 0.5 { mask |= 1u << i; }
    }
    return mask;
}

struct Out {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) mask: u32,
}

// Рівний колір без світла: зріз читається як площина. Темна деталь темнішою не стане, тож
// найтемніші кольори трохи світлішають.
@fragment
fn fs_cap(in: Covered) -> Out {
    let pos = in.pos;
    let base = globals.model_color.rgb * 0.6 + 0.05;
    // На світлому зрізі лінії темніші, на темному — світліші.
    let dark = dot(base, vec3<f32>(0.2126, 0.7152, 0.0722)) < 0.3;
    let c = mix(base, select(base * 0.72, base + 0.13, dark), hatch(in.across));
    let linear = select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
    return Out(vec4<f32>(linear, 1.0), inside(pos));
}

// Рентген: ще одна напівпрозора поверхня, трохи щільніша за стінку (`fs_xray_mesh`).
@fragment
fn fs_density(@builtin(position) pos: vec4<f32>) -> Out {
    return Out(vec4<f32>(0.3, 0.0, 0.0, 0.0), inside(pos));
}
