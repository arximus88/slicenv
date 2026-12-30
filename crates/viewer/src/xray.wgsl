// Рентген: додається до `shader.wgsl` (`xray::module`), де `vs_toolpath` стає звичайною
// функцією `toolpath_vertex`. Звичайний вигляд цього коду не бачить.
//
// Накопичення — сума двох чисел на піксель: x — щільність тіла, y — щільність контуру.
// Сума не залежить від порядку, тож сортувати нічого не треба й під час обертання ніщо не
// перескакує.

// `ToolpathInstance::INSIDE`: заповнення, підтримки, шви — те, заради чого дивляться крізь стінки.
const INSIDE: u32 = 0x40000000u;
// `ToolpathInstance::INFILL`.
const INFILL: u32 = 0x80000000u;
const DOT: u32 = 8u;

fn is_inside(vertex: u32) -> bool {
    return (segments[(vertex / 6u) * 11u + 10u] & (INSIDE | DOT)) != 0u;
}

// ---- моделі ----

// Кожна поверхня додає однаково, а та, що стоїть ребром до погляду, — більше: так видно контур
// кожної порожнини. Товщина за глибиною тут не годиться: незамкнена сітка дала б нескінченну.
@fragment
fn fs_xray_mesh(in: MeshOut) -> @location(0) vec2<f32> {
    if dot(globals.clip_plane, vec4<f32>(in.world, 1.0)) > 0.0 { discard; }
    let facing = abs(dot(normalize(in.normal), normalize(globals.eye.xyz - in.world)));
    return vec2<f32>(0.17, 0.75 * pow(1.0 - facing, 3.0));
}

// ---- траєкторія ----

// Внутрішні лінії — непрозорі, як у звичайному вигляді; решта вироджується в точку.
@vertex
fn vs_xray_inside(@builtin(vertex_index) vertex: u32) -> ToolpathOut {
    var out: ToolpathOut;
    out.clip = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if is_inside(vertex) {
        out = toolpath_vertex(vertex);
    }
    return out;
}

struct ShellOut {
    @builtin(position) clip: vec4<f32>,
    // Як `ToolpathOut.coord`.
    @location(0) @interpolate(perspective, centroid) coord: vec3<f32>,
    // Шлях погляду крізь середину валика, мм.
    @location(1) @interpolate(flat) chord: f32,
    // 1 — заповнення: окремий доданок зі своїм кольором.
    @location(2) @interpolate(flat) infill: f32,
}

@vertex
fn vs_xray_shell(@builtin(vertex_index) vertex: u32) -> ShellOut {
    var out: ShellOut;
    out.clip = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if is_inside(vertex) {
        return out;
    }
    let ribbon = toolpath_vertex(vertex);
    out.clip = ribbon.clip;
    out.coord = ribbon.coord;
    out.infill = select(0.0, 1.0, (segments[(vertex / 6u) * 11u + 10u] & INFILL) != 0u);

    let base = (vertex / 6u) * 11u;
    let from_pt = seg_v3(base, 0u);
    let along = seg_v3(base, 3u) - from_pt;
    let len = length(along);
    let half_size = max(unpack2x16float(segments[base + 7u]) * 0.5, vec2<f32>(0.01));
    let fwd = select(vec3<f32>(1.0, 0.0, 0.0), along / max(len, 1e-6), len > 1e-5);
    let flat_side = vec2<f32>(fwd.y, -fwd.x);
    let side = select(vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(normalize(flat_side), 0.0), dot(flat_side, flat_side) > 1e-8);
    let to_eye = normalize(globals.eye.xyz - (from_pt + along * 0.5));
    // Еліпс перерізу як одиничне коло: |v| — скільки радіусів проходить міліметр погляду.
    let v = vec2<f32>(dot(to_eye, side), dot(to_eye, normalize(cross(side, fwd)))) / half_size;
    out.chord = min(2.0 / max(length(v), 1e-3), (len + 2.0 * half_size.x) / max(abs(dot(to_eye, fwd)), 1e-3));
    return out;
}

// Товщина пластику вздовж погляду. Хорда еліпса спадає до нуля біля країв, тож сусідні лінії
// й шари складаються в суцільну товщину без смуг.
@fragment
fn fs_xray_shell(in: ShellOut) -> @location(0) vec2<f32> {
    // Заокруглений торець накладається на сусідню лінію: удвічі темніша цятка на кожному куті.
    if in.coord.y < 0.0 || in.coord.y > in.coord.z { discard; }
    let thickness = in.chord * sqrt(max(1.0 - in.coord.x * in.coord.x, 0.0));
    // Крізь деталь погляд проходить сантиметри заповнення й лише міліметри стінок.
    return thickness * mix(vec2<f32>(0.3, 0.0), vec2<f32>(0.0, 0.16), in.infill);
}
