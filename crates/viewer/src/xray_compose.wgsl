// Рентген: сума щільностей → напівпрозорий шар поверх уже намальованої сцени.

struct Look {
    // Лінійний колір моделі; w = 0 — лінії, оболонка тоді нейтральна (`LIGHT_SHELL`, `DARK_SHELL`).
    body: vec4<f32>,
    // Колір заповнення; у моделей другий доданок — контур, і цей колір не потрібен.
    infill: vec4<f32>,
    // x — найбільша непрозорість: крізь будь-яку товщу внутрішнє лишається видним;
    // y — сила контурів на перепадах щільності; z = 1 — світла тема.
    params: vec4<f32>,
}

@group(0) @binding(0) var density: texture_2d<f32>;
@group(0) @binding(1) var<uniform> look: Look;
// Непрозоре, що вже намальовано: стіл, тло, внутрішні лінії.
@group(0) @binding(2) var behind: texture_2d<f32>;

const LIGHT_SHELL: vec3<f32> = vec3<f32>(0.34, 0.43, 0.57);
const DARK_SHELL: vec3<f32> = vec3<f32>(0.11, 0.15, 0.21);
const LIGHT_INK: vec3<f32> = vec3<f32>(0.75, 0.85, 1.0);
const DARK_INK: vec3<f32> = vec3<f32>(0.010, 0.013, 0.021);

@vertex
fn vs_compose(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn at(p: vec2<i32>) -> vec2<f32> {
    let edge = vec2<i32>(textureDimensions(density)) - 1;
    return textureLoad(density, clamp(p, vec2<i32>(0), edge), 0).xy;
}

@fragment
fn fs_compose(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let here = at(p);
    var ink = here.y;
    if look.params.y > 0.0 {
        // Кожна поверхня додає сталу щільність, тож перепад — це силует чи ребро, зокрема
        // тих, що всередині.
        let right = at(p + vec2<i32>(1, 0));
        let left = at(p - vec2<i32>(1, 0));
        let down = at(p + vec2<i32>(0, 1));
        let up = at(p - vec2<i32>(0, 1));
        let jump = length(vec2<f32>(right.x + right.y - left.x - left.y, down.x + down.y - up.x - up.y));
        ink += look.params.y * smoothstep(0.05, 0.4, jump);
    }
    let sum = here.x + ink;
    if sum <= 0.0 { discard; }
    // Контур і оболонка протилежні тому, що за ним: у світлій темі темний стіл сусідить зі світлим тлом,
    // тож один колір на весь кадр десь губився б.
    let luma = dot(textureLoad(behind, p, 0).rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let bright = look.params.z * smoothstep(0.2, 0.4, luma);
    let ink_color = mix(LIGHT_INK, DARK_INK, bright);
    let body = mix(mix(LIGHT_SHELL, DARK_SHELL, bright), look.body.rgb, look.body.w);
    let contour = select(look.infill.rgb, ink_color, look.params.y > 0.0);
    let color = mix(body, contour, ink / sum);
    return vec4<f32>(color, look.params.x * (1.0 - exp(-sum)));
}
