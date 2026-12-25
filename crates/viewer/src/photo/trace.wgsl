// Папір каталогу (`Stage::Catalog`) під вазою — трасування шляхів, а не малювання тіні.
// З точки паперу променями збирається світло тієї самої студії, що освітлює вазу (env.wgsl,
// `catalog_light`): промінь або бачить студію, або влучає у вазу й відбивається далі, забарвлений
// її пластиком, або в папір. Крізь прозору стінку промінь проходить (`cross_wall`). Тінь, її форма, різкість і колір — наслідок; підгінних чисел нема.
// Спереду дописуються env.wgsl, bead.wgsl, photo.wgsl і сталі форми (`specimen::shape_wgsl`).

const TRACE_PATHS: u32 = 64u;
const TRACE_BOUNCES: u32 = 5u;
const TRACE_STEPS: u32 = 96u;
// Прозора ваза порожниста: до студії промінь зустрічає стінку кілька разів.
const CLEAR_BOUNCES: u32 = 12u;
// Показник заломлення PETG / PLA.
const PLASTIC_IOR: f32 = 1.5;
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

// Відстань уздовж променя до стінки або −1; `side` — звідки він іде: 1 — зовні, −1 — зсередини.
// Крок безпечний: стінка нахилена не більше ніж ~2.2 : 1.
fn hit_vase(o: vec3<f32>, d: vec3<f32>, side: f32) -> f32 {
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
        let gap = vase_gap(o + d * t) * side;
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

// Грань шару, на яку потрапив промінь: край кожного валика заокруглений угору й униз, тож стінка —
// стос лінз. Розмах нахилу — частка, якої бракує пластику до скла (`clarity` пресета). `n` — до променя.
fn layer_facet(n: vec3<f32>, d: vec3<f32>, u: f32) -> vec3<f32> {
    let rise = normalize(vec3<f32>(0.0, 0.0, 1.0) - n * n.z);
    let h = (u * 2.0 - 1.0) * (1.0 - clamp(materials[0].p5.x, 0.0, 1.0));
    let m = n * sqrt(1.0 - h * h) + rise * h;
    return select(n, m, dot(m, d) < -0.02);
}

// Відбиття Френеля без поляризації; `c` — косинус у повітрі.
fn plastic_fresnel(c: f32) -> f32 {
    let f0 = pow((PLASTIC_IOR - 1.0) / (PLASTIC_IOR + 1.0), 2.0);
    return f0 + (1.0 - f0) * pow(1.0 - clamp(c, 0.0, 1.0), 5.0);
}

struct Crossed {
    dir: vec3<f32>,
    // Шлях у пластику, мм.
    path: f32,
}

// Стінка прозорої вази: заломлення на грані шару, шлях у пластику, заломлення на виході. На кожній
// межі промінь або проходить, або відбивається — з імовірністю Френеля. `n` — до променя.
fn cross_wall(d: vec3<f32>, n: vec3<f32>, u: vec4<f32>) -> Crossed {
    let m = layer_facet(n, d, u.x);
    if u.y < plastic_fresnel(-dot(d, m)) {
        let r = reflect(d, m);
        return Crossed(select(reflect(d, n), r, dot(r, n) > 0.0), 0.0);
    }
    let inner = refract(d, m, 1.0 / PLASTIC_IOR);
    let path = VASE_WALL / max(-dot(inner, n), 0.3);
    let k = layer_facet(n, inner, u.z);
    let out = refract(inner, k, PLASTIC_IOR);
    if dot(out, out) > 0.5 && u.w >= plastic_fresnel(-dot(out, k)) {
        return Crossed(select(reflect(out, n), out, dot(out, n) < 0.0), path);
    }
    // Відбився від дальньої межі й вийшов туди, звідки прийшов.
    let back = refract(reflect(inner, n), -n, PLASTIC_IOR);
    return Crossed(select(reflect(d, n), back, dot(back, back) > 0.5), 2.0 * path);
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

// Скільки світла студії забирає прозора ваза (/ π, як `open`).
fn clear_lost(in: PaperOut) -> vec3<f32> {
    let m = materials[0];
    let base = min(m.base.rgb, vec3<f32>(1.0));
    let start = vec3<f32>(in.world.xy, 0.0);
    let up = vec3<f32>(0.0, 0.0, 1.0);
    let seed = vec3<f32>(in.clip.xy, globals.params2.w);
    let turn = hash33(vec3<f32>(in.clip.xy, 7.0)).xy;
    // Папір видно й усередині вази, крізь стінку.
    let inside = select(-1.0, 1.0, vase_gap(start) > 0.0);
    var lost = vec3<f32>(0.0);
    for (var i = 0u; i < TRACE_PATHS; i++) {
        let k = f32(i) + globals.params2.w * f32(TRACE_PATHS);
        var d = cosine_dir(up, fract(turn + vec2<f32>(k * 0.7548777, k * 0.5698403)));
        var side = inside;
        var t = hit_vase(start, d, side);
        if t < 0.0 {
            continue;
        }
        lost += catalog_light(d);
        var p = start;
        var carry = vec3<f32>(1.0);
        // Шлях у пластику — разом за всі стінки: колір густішає за `effective_path`, як у самої вази.
        var path = 0.0;
        for (var b = 1u; b <= CLEAR_BOUNCES; b++) {
            let u = hash33(seed + vec3<f32>(f32(i) * 1.37, f32(b) * 5.11, f32(i * 16u + b) * 0.73));
            if t >= 0.0 {
                p += d * t;
                let n = vase_normal(p) * side;
                let w = hash33(seed + vec3<f32>(f32(b) * 3.17, f32(i) * 2.03, f32(i * 16u + b) * 0.41));
                if w.z > m.p2.w {
                    // Непрозора частка пластику — матова.
                    carry *= base;
                    d = cosine_dir(n, u.xy);
                } else {
                    let c = cross_wall(d, n, vec4<f32>(u, w.x));
                    d = c.dir;
                    path += c.path;
                }
                if dot(d, n) < 0.0 {
                    side = -side;
                    p -= n * 0.03;
                } else {
                    p += n * 0.03;
                }
            } else if d.z < 0.0 {
                p += d * (p.z / -d.z);
                p.z = 0.03;
                carry *= PAPER_ALBEDO;
                d = cosine_dir(up, u.xy);
                side = select(-1.0, 1.0, vase_gap(p) > 0.0);
            } else {
                break;
            }
            t = hit_vase(p, d, side);
        }
        // Не вийшов за стільки зустрічей (одиниці з тисячі) — світить студія в його напрямку.
        lost -= carry * exp(-m.p4.rgb * effective_path(path)) * catalog_light(d);
    }
    return lost / f32(TRACE_PATHS);
}

@fragment
fn fs_paper(in: PaperOut) -> @location(0) vec4<f32> {
    if globals.clear.x != 0u {
        return vec4<f32>(PAPER * max(1.0 - clear_lost(in) / in.open, vec3<f32>(0.0)), 1.0);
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
        var t = hit_vase(start, d, 1.0);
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
            t = hit_vase(p, d, 1.0);
        }
    }
    return vec4<f32>(PAPER * max(1.0 - lost / f32(TRACE_PATHS) / in.open, vec3<f32>(0.0)), 1.0);
}
