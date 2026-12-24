// Папір каталогу (`Stage::Catalog`) під непрозорою вазою — трасування шляхів, а не малювання тіні.
// З точки паперу променями збирається світло тієї самої студії, що освітлює вазу (env.wgsl,
// `catalog_light`): промінь або бачить студію, або влучає у вазу й відбивається далі, забарвлений
// її пластиком, або в папір. Тінь, її форма, різкість і колір — наслідок; підгінних чисел нема.
// Спереду дописуються env.wgsl, bead.wgsl, photo.wgsl і сталі форми (`specimen::shape_wgsl`).

const TRACE_PATHS: u32 = 64u;
const TRACE_BOUNCES: u32 = 5u;
const TRACE_STEPS: u32 = 96u;
// Відбивання білого паперу: яким його видно на знімку, таким він і світить на вазу.
const PAPER_ALBEDO: f32 = 0.8714;

fn vase_section(angle: f32) -> f32 {
    let sector = 2.0 * PI / VASE_CORNERS;
    let a = angle - sector * floor(angle / sector + 0.5);
    if abs(a) <= VASE_BAND {
        let flat_band = cos(VASE_BAND) / cos(a);
        return flat_band + (1.0 - flat_band) * VASE_BAND_BULGE;
    }
    let half = sector * 0.5 - VASE_BAND;
    let off = sector * 0.5 - abs(a);
    let flat_face = cos(half) / cos(off);
    let q = off / half;
    return flat_face + (1.0 - flat_face) * (VASE_BULGE + VASE_BULGE_EDGE * q * q);
}

// Відстань у плані від точки до стінки (від’ємна — всередині).
fn vase_gap(p: vec3<f32>) -> f32 {
    let t = clamp(p.z / VASE_HEIGHT, 0.0, 1.0);
    let r = VASE_RADIUS * (VASE_RIM + (1.0 - VASE_RIM) * pow(max(sin(PI * t), 0.0), VASE_BARREL));
    return length(p.xy) - r * vase_section(atan2(p.y, p.x) - VASE_PHASE + VASE_TWIST * (1.0 - t));
}

fn vase_normal(p: vec3<f32>) -> vec3<f32> {
    let e = vec2<f32>(0.05, 0.0);
    return normalize(vec3<f32>(
        vase_gap(p + e.xyy) - vase_gap(p - e.xyy),
        vase_gap(p + e.yxy) - vase_gap(p - e.yxy),
        vase_gap(p + e.yyx) - vase_gap(p - e.yyx),
    ));
}

// Відстань уздовж променя до вази або −1. Крок безпечний: стінка нахилена не більше ніж ~2.2 : 1.
fn hit_vase(o: vec3<f32>, d: vec3<f32>) -> f32 {
    let outer = VASE_RADIUS + 0.1;
    let a = max(dot(d.xy, d.xy), 1e-9);
    let b = dot(o.xy, d.xy);
    let disc = b * b - a * (dot(o.xy, o.xy) - outer * outer);
    if disc <= 0.0 {
        return -1.0;
    }
    var near = max((-b - sqrt(disc)) / a, 0.0);
    var far = (-b + sqrt(disc)) / a;
    if d.z > 1e-6 {
        far = min(far, (VASE_HEIGHT - o.z) / d.z);
    } else if d.z < -1e-6 {
        near = max(near, (VASE_HEIGHT - o.z) / d.z);
        far = min(far, -o.z / d.z);
    }
    var t = near;
    for (var i = 0u; i < TRACE_STEPS && t < far; i++) {
        let gap = vase_gap(o + d * t);
        if gap < 0.01 {
            return t;
        }
        t += max(gap * 0.45, 0.02);
    }
    return -1.0;
}

// Косинусний напрямок довкола нормалі.
fn cosine_dir(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let z = 1.0 - 2.0 * u.x;
    let s = sqrt(max(1.0 - z * z, 0.0));
    return normalize(n * 1.0001 + vec3<f32>(s * cos(2.0 * PI * u.y), s * sin(2.0 * PI * u.y), z));
}

struct PaperOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    // Освітленість відкритого паперу (/ π): та сама для всієї сцени.
    @location(1) @interpolate(flat) open: vec3<f32>,
}

@vertex
fn vs_paper(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>) -> PaperOut {
    var out: PaperOut;
    out.clip = globals.view_proj * vec4<f32>(pos, 1.0);
    out.world = pos;
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < 4096u; i++) {
        let u = fract(vec2<f32>(f32(i) * 0.7548777, f32(i) * 0.5698403) + 0.5);
        sum += catalog_light(cosine_dir(normal, u));
    }
    out.open = sum / 4096.0;
    return out;
}

@fragment
fn fs_paper(in: PaperOut) -> @location(0) vec4<f32> {
    if globals.clear.x != 0u {
        return vec4<f32>(clear_paper(in.world), 1.0);
    }
    let base = min(materials[0].base.rgb, vec3<f32>(1.0));
    let start = vec3<f32>(in.world.xy, 0.0);
    let up = vec3<f32>(0.0, 0.0, 1.0);
    let seed = vec3<f32>(in.clip.xy, globals.params2.w);
    let turn = hash33(vec3<f32>(in.clip.xy, 7.0)).xy;
    // Рахується лише різниця з відкритим папером: де ваза нічого не закриває, тло рівно #F0F0F0.
    var lost = vec3<f32>(0.0);
    for (var i = 0u; i < TRACE_PATHS; i++) {
        let k = f32(i) + globals.params2.w * f32(TRACE_PATHS);
        var d = cosine_dir(up, fract(turn + vec2<f32>(k * 0.7548777, k * 0.5698403)));
        var t = hit_vase(start, d);
        if t < 0.0 {
            continue;
        }
        lost += catalog_light(d);
        var p = start;
        var carry = vec3<f32>(1.0);
        for (var b = 1u; b <= TRACE_BOUNCES; b++) {
            var n = up;
            if t >= 0.0 {
                p += d * t;
                n = vase_normal(p);
                carry *= base;
            } else if d.z < 0.0 {
                p += d * (p.z / -d.z);
                p.z = 0.0;
                carry *= PAPER_ALBEDO;
            } else {
                lost -= carry * catalog_light(d);
                break;
            }
            p += n * 0.03;
            d = cosine_dir(n, hash33(seed + vec3<f32>(f32(i) * 1.37, f32(b) * 5.11, f32(i * 8u + b) * 0.73)).xy);
            t = hit_vase(p, d);
        }
    }
    return vec4<f32>(PAPER * max(1.0 - lost / f32(TRACE_PATHS) / in.open, vec3<f32>(0.0)), 1.0);
}
