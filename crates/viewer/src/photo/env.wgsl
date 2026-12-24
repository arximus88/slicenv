// Процедурна студія «Фото»: градієнт фону + софтбокси. Вісь Z — вгору, як у сцені.
// Яскравість лінійна HDR (1.0 — «біле» після тонмапінгу). Один і той самий опис
// запікається в кубічну карту (ibl.wgsl) і малює фон (photo.wgsl, лише `backdrop`).

const PI: f32 = 3.14159265;

// Напрямок до ключового світла: ліворуч спереду, згори (азимут −150°, висота 35°; камера
// типово дивиться з азимута −100°), тож світлотінь окреслює форму, а не б’є в лоб, а сторона
// до камери освітлена не ковзно. Раніше (−157°, 40°) грань −Y отримувала лише 0.30 від
// ключового світла: у типовому ракурсі деталь виходила темною.
// Те саме число — `KEY_LIGHT` у photo.rs (тіньова карта, напрямок світла в шейдері).
const KEY_DIR: vec3<f32> = vec3<f32>(-0.7094065, -0.4095760, 0.5735764);

// Безшовний студійний фон: темний низ, світліший горизонт, м’який верх.
fn backdrop(d: vec3<f32>) -> vec3<f32> {
    let z = d.z;
    let top = vec3<f32>(0.30, 0.31, 0.33);
    let horizon = vec3<f32>(0.20, 0.205, 0.215);
    let ground = vec3<f32>(0.075, 0.074, 0.072);
    let up = mix(horizon, top, smoothstep(0.0, 0.9, z));
    let down = mix(horizon * 0.8, ground, smoothstep(0.0, -0.35, z));
    return select(down, up, z >= 0.0);
}

// Те, що видно за виробом (фон кадру й далека підлога). Окремо від `backdrop`, який світить
// на виріб: тут контрастніше — низ темніший, верх світліший, а за сценою, де стоїть
// контрове світло, м’яка світла пляма, — і без зміни освітлення матеріалів.
fn backdrop_view(d: vec3<f32>) -> vec3<f32> {
    let z = d.z;
    let top = vec3<f32>(0.40, 0.41, 0.43);
    let horizon = vec3<f32>(0.21, 0.215, 0.225);
    let ground = vec3<f32>(0.040, 0.040, 0.041);
    let up = mix(horizon, top, smoothstep(0.0, 0.8, z));
    let down = mix(horizon, ground, smoothstep(0.0, -0.4, z));
    let glow_dir = normalize(vec3<f32>(0.25, 0.9, 0.5));
    let glow = pow(max(dot(d, glow_dir), 0.0), 3.0) * smoothstep(-0.1, 0.25, z);
    return select(down, up, z >= 0.0) + vec3<f32>(0.20, 0.205, 0.215) * glow;
}

// Прямокутний софтбокс: центр `c` (одиничний), осі `t`, `b`, напіврозміри в тангенсах,
// м’який край `soft`. Гномонічна проєкція: прямокутник на площині, дотичній у центрі.
fn softbox(d: vec3<f32>, c: vec3<f32>, t: vec3<f32>, b: vec3<f32>, half_size: vec2<f32>, soft: f32) -> f32 {
    let k = dot(d, c);
    if k <= 0.05 {
        return 0.0;
    }
    let uv = vec2<f32>(dot(d, t), dot(d, b)) / k;
    let q = abs(uv) / half_size;
    let edge = max(q.x, q.y);
    // Трохи яскравіший центр, як у справжнього софтбокса з дифузором.
    let falloff = 1.0 - 0.25 * dot(q, q);
    return (1.0 - smoothstep(1.0 - soft, 1.0, edge)) * max(falloff, 0.0);
}

fn basis_t(c: vec3<f32>) -> vec3<f32> {
    return normalize(cross(vec3<f32>(0.0, 0.0, 1.0), c));
}

// Ключовий софтбокс: тангенси 0.72 × 0.60 (≈ 40 × 33°, ≈ 0.3 ср) з напрямку KEY_DIR. Він же — ключове
// світло з тінню в photo.wgsl (`globals.light`), тож його яскравість узгоджена з
// інтенсивністю ключового світла: опромінення від софтбокса на грані, повернутій до нього,
// дорівнює `KEY_INTENSITY` (photo.rs): 3.5 / π / 0.8 / 0.0831 (опромінення / π від
// софтбокса яскравості 1). Розмір — компроміс: менший і яскравіший давав на сатині Basic
// лише малу пляму, а широка м’яка смуга на кривих (фото чорного Basic) — це відбиття
// великого джерела; більший і тьмяніший гасив відблиск на світлих кольорах.
// У кубічній карті він лише для відблиску: дифузне опромінення
// запікається без нього (`cs_irradiance` віднімає `key_box`), бо дифуз від ключового світла
// рахується окремо, з тінню. Раніше софтбокс 5.5 був і в опроміненні — дифуз отримував
// ключове світло двічі, вдруге без тіні (затінені місця, повернуті до світла, світились
// майже як освітлені — пласкість), а точкове світло давало ще й свій пік відблиску поверх
// відбиття софтбокса (вибиті в біле плями).
const KEY_RADIANCE: f32 = 16.75;
// Біла студія каталогу (`Stage::Catalog`): вмикається заміною рядка при запіканні
// (`bake_ibl`), тож звичайне «Фото» не змінюється.
const WHITE_ROOM: bool = false;
const ROOM_KEY: f32 = 0.62;
// Софтбокс удвічі більший за звичайний, тож за тієї самої кількості світла вп’ятеро тьмяніший:
// на фото каталогу відблиск широкий і кольоровий, а не біла пляма.
const ROOM_BOX: vec2<f32> = vec2<f32>(0.80, 0.66);
const ROOM_KEY_DIR: vec3<f32> = vec3<f32>(-0.638274, -0.749969, 0.173648);

// Папір довкола виробу з розсіяним світлом: стіни й підлога світлі, з боку камери темніше —
// без цього чорний і сірий пластик втрачає об’єм.
fn white_room(d: vec3<f32>) -> vec3<f32> {
    let front = smoothstep(-0.3, 0.7, -d.y);
    let side = mix(0.95, 0.06, front);
    let up = mix(side, 1.0, smoothstep(0.1, 0.9, d.z));
    return 0.95 * vec3<f32>(1.0, 0.995, 0.985) * mix(up, 0.8, smoothstep(0.0, -0.5, d.z));
}

const KEY_TINT: vec3<f32> = vec3<f32>(1.0, 0.985, 0.96);

fn key_box(d: vec3<f32>) -> vec3<f32> {
    return key_panel(d, WHITE_ROOM);
}

fn key_panel(d: vec3<f32>, room: bool) -> vec3<f32> {
    let dir = select(KEY_DIR, ROOM_KEY_DIR, room);
    let kt = basis_t(dir);
    let kb = cross(dir, kt);
    return KEY_TINT * KEY_RADIANCE * select(1.0, ROOM_KEY * (0.36 * 0.3) / (ROOM_BOX.x * ROOM_BOX.y), room) * softbox(d, dir, kt, kb, select(vec2<f32>(0.36, 0.3), ROOM_BOX, room), 0.25);
}

// Уся студія каталогу — те, що бачить і ваза (кубічна карта), і папір під нею (trace.wgsl).
fn catalog_light(d: vec3<f32>) -> vec3<f32> {
    return white_room(d) + key_panel(d, true);
}

// Решта студії лише підсвічує тіні: разом із заповнювальним від камери (`cam_fill`,
// photo.wgsl) грань від ключового світла ≈ 0.22 від освітленої лінійно (≈ 2× темніша в sRGB,
// як на фото з жорстким світлом), низ ≈ 0.05. Фон у світлі — 0.7 від того, що видно позаду
// деталі (`backdrop`).
fn environment(d: vec3<f32>) -> vec3<f32> {
    if WHITE_ROOM {
        return catalog_light(d);
    }
    var color = backdrop(d) * 0.7 + key_box(d);
    // Заповнювальний праворуч: висока вузька смуга, холодніша й слабша.
    let fill = normalize(vec3<f32>(0.85, -0.35, 0.38));
    let ft = basis_t(fill);
    let fb = cross(fill, ft);
    color += vec3<f32>(0.85, 0.92, 1.0) * 0.5 * softbox(d, fill, ft, fb, vec2<f32>(0.14, 0.6), 0.3);
    // Контровий позаду: окреслює силует.
    let rim = normalize(vec3<f32>(0.25, 0.9, 0.42));
    let rt = basis_t(rim);
    let rb = cross(rim, rt);
    color += vec3<f32>(1.0) * 1.5 * softbox(d, rim, rt, rb, vec2<f32>(0.55, 0.1), 0.35);
    // Стельова панель.
    let top = vec3<f32>(0.0, 0.0, 1.0);
    color += vec3<f32>(1.0) * 0.7 * softbox(d, top, vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), vec2<f32>(0.7, 0.45), 0.5);
    return color;
}

// Напрямок у світі для текселя грані кубічної карти (порядок граней WebGPU: +X −X +Y −Y +Z −Z).
fn cube_dir(face: u32, uv: vec2<f32>) -> vec3<f32> {
    let u = uv.x * 2.0 - 1.0;
    let v = uv.y * 2.0 - 1.0;
    switch face {
        case 0u: { return normalize(vec3<f32>(1.0, -v, -u)); }
        case 1u: { return normalize(vec3<f32>(-1.0, -v, u)); }
        case 2u: { return normalize(vec3<f32>(u, 1.0, v)); }
        case 3u: { return normalize(vec3<f32>(u, -1.0, -v)); }
        case 4u: { return normalize(vec3<f32>(u, -v, 1.0)); }
        default: { return normalize(vec3<f32>(-u, -v, -1.0)); }
    }
}
