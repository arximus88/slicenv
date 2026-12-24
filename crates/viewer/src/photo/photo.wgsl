// Режим «Фото»: валики з матеріалом (спрощений principled BSDF), IBL зі студії, ключове
// світло-софтбокс із тінню, контактна тінь на підлозі, тонмапінг Khronos PBR Neutral із
// м’яким носком.
// Спереду дописуються env.wgsl і bead.wgsl (див. photo.rs).
//
// Тонмапінг — у кожному фрагменті, до розв’язання MSAA: ціль та сама sRGB, що й у
// звичайного Preview, без окремого HDR-буфера (менше VRAM, без зайвого проходу), і краї
// яскравих відблисків згладжуються вже після стиснення діапазону.

struct Globals {
    view_proj: mat4x4<f32>,
    // w = 0: перспективна камера (див. `bead_vertex`).
    eye: vec4<f32>,
    inv_view_proj: mat4x4<f32>,
    // Світ → тіньова карта ключового світла: xy — UV, z — глибина.
    shadow: mat4x4<f32>,
    // Світ → карта висот згори (контактна тінь): xy — UV, z — глибина.
    occupancy: mat4x4<f32>,
    // xyz — напрямок до світла, w — інтенсивність.
    light: vec4<f32>,
    // rgb — колір світла, w — інтенсивність оточення.
    light_color: vec4<f32>,
    // x — підтримки (0 як модель, 1 приглушено, 2 сховано), y/z — межі видимих інстансів,
    // w — сцена (0 — нейтральна підлога, 1 — стіл).
    view: vec4<u32>,
    // xy — центр підлоги, z — висота, w — радіус, де підлога зливається з фоном.
    floor: vec4<f32>,
    // x — експозиція, y — розмір текселя тіні (UV), z — тексель тіні у мм, w — висота верху
    // карти висот (мм).
    params: vec4<f32>,
    // x — глибина карти висот (мм), yz — мм на UV карти висот, w — номер кадру накопичення.
    params2: vec4<f32>,
    // rgb — колір столу (лінійний), w — шорсткість.
    bed_color: vec4<f32>,
    // x — маска прозорих слотів (0 — прозорих немає: кадр точно як без них), yzw — запас.
    clear: vec4<u32>,
    // xy — 1 / розмір кадру в пікселях (UV карти товщини), z — пікселі кадру на мм на
    // відстані 1 мм, w — радіус розмиття товщини прозорих, мм (0 — без розмиття).
    screen: vec4<f32>,
}

const SPEC_MIPS: f32 = 5.0;

// Двоколірна нитка: вісь у плані, вздовж якої стінка має другий колір (нормаль площини,
// що ділить нитку на половини; на кубі стенда в ракурсі «три чверті» — різні грані), і
// півширина переходу в косинусі азимуту. Вісь — компроміс між типовою камерою (азимут
// −100°, `Camera::default`) і ключовим світлом (−150°, `KEY_DIR`): межа половин проходить
// посередині освітленої зони (азимут −125°), тож на типовому ракурсі другий колір — на
// гранях, повернутих до світла, основний — на фронтальних, і обидва читаються (числа —
// docs/PHOTO-MODE.md, «Двоколірний Silk»). Межа через напрям на камеру лишала б одну
// половину в тіні (медіана основного 17/255), через напрям на світло — розмила б обидва
// кольори на найяскравіших гранях. Вісь стала: справжня залежить від того, як нитка
// лягла в котушку.
const DUAL_AXIS: vec2<f32> = vec2<f32>(-0.81915204, 0.57357644);
const DUAL_BLEND: f32 = 0.3;
// Гілка двоколірної нитки — лише в окремому модулі валиків (photo.rs, `ensure_variant`), коли
// в кадрі є другий колір: у спільному модулі вона коштувала +3.5 % кадру всім пресетам на 780M
// (регістри), хоча виконувалась рідко. Рядок нижче photo.rs замінює дослівно.
const DUAL: bool = false;

const PATTERN_MARBLE: u32 = 1u;
const PATTERN_SPARKLE: u32 = 2u;
const PATTERN_CARBON: u32 = 3u;
const PATTERN_WOOD: u32 = 4u;

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<uniform> materials: array<Material, MAX_MATERIALS>;
@group(0) @binding(2) var spec_cube: texture_cube<f32>;
@group(0) @binding(3) var irr_cube: texture_cube<f32>;
@group(0) @binding(4) var cube_sampler: sampler;
@group(0) @binding(5) var shadow_map: texture_depth_2d;
@group(0) @binding(6) var shadow_sampler: sampler_comparison;
@group(0) @binding(7) var occupancy_map: texture_depth_2d;
// Пропускання прозорих від ключового світла (shadow.wgsl, `fs_transmit`): rgb — оптична
// густина, a — найдальша глибина; друга — найближча глибина.
@group(0) @binding(8) var transmit_map: texture_2d<f32>;
@group(0) @binding(9) var transmit_near: texture_2d<f32>;

// ---- шум ----

fn hash31(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

fn hash33(p: vec3<f32>) -> vec3<f32> {
    var q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yxz + 33.33);
    return fract((q.xxy + q.yxx) * q.zyx);
}

fn vnoise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(hash31(i), hash31(i + vec3<f32>(1.0, 0.0, 0.0)), u.x),
        mix(hash31(i + vec3<f32>(0.0, 1.0, 0.0)), hash31(i + vec3<f32>(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(hash31(i + vec3<f32>(0.0, 0.0, 1.0)), hash31(i + vec3<f32>(1.0, 0.0, 1.0)), u.x),
        mix(hash31(i + vec3<f32>(0.0, 1.0, 1.0)), hash31(i + vec3<f32>(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

fn fbm(p: vec3<f32>) -> f32 {
    var sum = 0.0;
    var amp = 0.5;
    var q = p;
    for (var i = 0; i < 4; i++) {
        sum += amp * vnoise(q);
        q = q * 2.03 + vec3<f32>(17.1, 3.7, 9.2);
        amp *= 0.5;
    }
    return sum;
}

// Вкраплення: у кожній комірці з імовірністю `density` — куля радіуса r_lo…r_hi (частки
// комірки), зміщена так, щоб не виходити за комірку (сусідів перевіряти не треба). Край
// м’який (розмитий на 60 % радіуса — пляма «під поверхнею»); `fw` — розмір пікселя в комірках:
// дрібні плями плавно стають середнім покриттям (частка площі зрізу кулі,
// ∫π(r²−z²)dz = 4πr³/3 на комірку).
fn speckle(q: vec3<f32>, density: f32, r_lo: f32, r_hi: f32, fw: f32) -> f32 {
    let cell = floor(q);
    let h = hash33(cell);
    let center = vec3<f32>(0.5) + (h - 0.5) * (1.0 - 2.0 * r_hi);
    let r = mix(r_lo, r_hi, hash31(cell + vec3<f32>(11.0, 3.0, 7.0)));
    let on = select(0.0, 1.0, hash31(cell + vec3<f32>(5.0, 19.0, 2.0)) < density);
    let d = length(fract(q) - center);
    let edge = max(r * 0.6, fw);
    let cover = on * (1.0 - smoothstep(r - edge * 0.5, r + edge * 0.5, d));
    let r_mid = 0.5 * (r_lo + r_hi);
    let mean = density * 4.18879 * r_mid * r_mid * r_mid;
    return mix(cover, mean, smoothstep(0.2, 0.55, fw));
}

// Плями в нитці (мармур, дерево): кулі `speckle` у просторі валика, витягнуті вздовж лінії
// в `stretch` раз (довжина / ширина) за тієї самої площі: комірка й радіус поперек менші в
// √stretch, уздовж — більші в √stretch. `cell` — комірка в мм (для stretch = 1), `fw` —
// піксель у мм: поперек плями він порівнюється з її шириною.
fn fiber_specks(along: f32, local: vec3<f32>, layer: vec3<f32>, cell: f32, stretch: f32, density: f32, fw: f32) -> f32 {
    let k = sqrt(max(stretch, 1.0));
    let c = cell / k;
    let q = vec3<f32>(along / (c * k * k), local.y / c, local.z / c) + layer;
    return speckle(q, density, 0.08, 0.26, fw / c);
}

// Довжина нитки в точці (мм; байти B і A кольору інстансу, неперервна через стики) і зерно
// шару — простір плям у нитці (`fiber_specks`).
fn thread_along(in: BeadOut, pos: vec3<f32>, fwd: vec3<f32>) -> f32 {
    return f32(in.material.z) * (ALONG_PERIOD / 65536.0) + dot(pos - in.a, fwd);
}

fn thread_seed(in: BeadOut) -> vec3<f32> {
    return hash33(vec3<f32>(floor(in.a.z * 37.0 + 0.5), 3.1, 7.7)) * 97.0;
}

// Мармур і дерево: комірка плям (мм) за pattern_scale 1.
const MARBLE_CELL: f32 = 0.6;
const WOOD_CELL: f32 = 0.6;
// Кінчики волокон CF / GF: комірка, мм, і лінійна яскравість світлого кінчика (на фото
// PAHT-CF і ABS-GF — світло-сірі ворсинки `#8A8A8A`…`#A0A0A0` на графіті).
const FIBER_CELL: f32 = 0.3;
const FIBER_GRAY: f32 = 0.25;
// Блискітки: діаметр лусочки (мм) за pattern_scale 1, шорсткість її відблиску, F0 і
// світлота пігменту (множник кольору лусочки).
const FLAKE_SIZE: f32 = 0.13;
const FLAKE_ROUGH: f32 = 0.25;
const FLAKE_F0: f32 = 0.6;
const FLAKE_ALBEDO: f32 = 0.85;
// Іскри блискіток здалеку (гілка `PATTERN_SPARKLE`): крок їхньої сітки в пікселях і
// яскравість. `GLINTS = true` — лише в окремому модулі валиків (photo.rs, `ensure_glints`),
// коли в кадрі є Sparkle чи Galaxy; рядок нижче photo.rs замінює дослівно.
const GLINT_PX: f32 = 3.0;
const GLINT_GAIN: f32 = 6.0;
const GLINTS: bool = false;
// Поворот сітки лусочок (≈ 41° довкола осі (1, 2, 3)): жодна вісь сітки не лежить у площині
// друку.
const FLAKE_GRID: mat3x3<f32> = mat3x3<f32>(
    vec3<f32>(0.7884, 0.4917, -0.3695),
    vec3<f32>(-0.3809, 0.8601, 0.3393),
    vec3<f32>(0.4847, -0.1356, 0.8643),
);

// ---- BRDF ----

fn f_schlick(f0: vec3<f32>, c: f32) -> vec3<f32> {
    let k = pow(1.0 - c, 5.0);
    return f0 + (vec3<f32>(1.0) - f0) * k;
}

fn f_schlick1(f0: f32, c: f32) -> f32 {
    return f0 + (1.0 - f0) * pow(1.0 - c, 5.0);
}

// Тканинний відблиск Charlie (Estevez, Kulla) з видимістю Neubelt.
fn d_charlie(roughness: f32, nh: f32) -> f32 {
    let inv = 1.0 / max(roughness, 0.07);
    let sin2 = max(1.0 - nh * nh, 0.0078125);
    return (2.0 + inv) * pow(sin2, inv * 0.5) / (2.0 * PI);
}

fn v_neubelt(nv: f32, nl: f32) -> f32 {
    return 1.0 / max(4.0 * (nl + nv - nl * nv), 1e-4);
}

// Наближення інтегралу split-sum (Karis, «Mobile» EnvBRDF) — без LUT-текстури.
fn env_brdf(f0: vec3<f32>, nv: f32, roughness: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + vec3<f32>(ab.y);
}

// Плече Khronos PBR Neutral (2024): до 0.76 колір не змінюється — альбедо під білим
// світлом показується як є, — вище стискається лише найбільший канал (відтінок той самий) і
// трохи білішає дуже яскраве. Без «носка» Neutral (−0.04 у темних): він гасив утричі
// м’який відблиск чорного пластику (0.07 → 0.03), і чорний Basic ставав ямою без форми.
// Натомість — м’який носок, як у тональної кривої фотокамери: x³ / (x² + TOE). Вище ~0.06
// лінійно (sRGB 70) — майже тотожність (0.07 → 0.066), нижче темне густішає: відбиття
// студії (F0 0.04) і чорна підлога кольору (`printed_color`) не сірять тіні й темні
// насичені кольори. Без носка чорний зразок Basic був 51 (фото 25–37), синя ваза — сіра
// (насиченість медіани 0.57, фото 0.84).
// ACES тут не годився: він зсуває відтінок і знебарвлює вже помірно яскраве (освітлений
// насичений синій ставав пастельно-блакитним), а плече кривої стискало різницю між гранями,
// освітленими по-різному, — пластик виглядав пласким, а відблиск переходив у біле.
const STAGE_CATALOG: u32 = 2u;
// Предметне фото каталогу знято з поляризатором: біле відбиття світлої кімнати на пластику
// майже погашене, колір густий (помаранчевий PETG `#F95116`, без цього — `#ED6A3A`). Відбиття
// металу й перламутру поляризатор не гасить.
const CATALOG_GLARE: f32 = 0.35;
const TOE: f32 = 0.0003;

fn tonemap(c_in: vec3<f32>) -> vec3<f32> {
    let start = 0.76;
    let desaturation = 0.15;
    var c = max(c_in * globals.params.x, vec3<f32>(0.0));
    c = c * c * c / (c * c + vec3<f32>(TOE));
    let peak = max(c.r, max(c.g, c.b));
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}

// ---- тіні ----

const POISSON: array<vec2<f32>, 12> = array<vec2<f32>, 12>(
    vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457),
    vec2<f32>(-0.203, 0.621), vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480),
    vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893), vec2<f32>(0.507, 0.064),
    vec2<f32>(0.896, 0.412), vec2<f32>(-0.322, -0.933), vec2<f32>(-0.792, -0.598),
);

fn shadow_at(world: vec3<f32>, n: vec3<f32>) -> f32 {
    // Зсув уздовж нормалі й до світла на тексель-півтора: імпостор валика з боку світла
    // лежить трохи інакше, ніж з боку камери.
    let texel_mm = globals.params.z;
    let p = globals.shadow * vec4<f32>(world + n * texel_mm * 1.5 + globals.light.xyz * texel_mm * 2.0, 1.0);
    if any(p.xy < vec2<f32>(0.0)) || any(p.xy > vec2<f32>(1.0)) || p.z > 1.0 {
        return 1.0;
    }
    // Диск без випадкового повороту: поворот на піксель давав зерно, яке MSAA не розмиває
    // (затінення — раз на піксель); 12 точок поверх апаратного 2×2 дають рівний півтінь.
    let rot = mat2x2<f32>(1.0, 0.0, 0.0, 1.0);
    let radius = globals.params.y * 2.5;
    var lit = 0.0;
    for (var i = 0; i < 12; i++) {
        lit += textureSampleCompareLevel(shadow_map, shadow_sampler, p.xy + rot * POISSON[i] * radius, p.z);
    }
    return lit / 12.0;
}

// Світіння тонкого проти світла: глибина суцільного пластику за поверхнею — атрибут
// валика з CPU (`wall_depth`, `photo::bead::wall_depths`: сітка зайнятості шару в площині
// XY, промінь від осі вбік до першої порожнини + пів ширини лінії; згладжений середнім
// вздовж полілінії й між шарами з брамою — стрибок на справжній межі лишається). Одинарна
// стінка — ≈ 0.45 мм (одна лінія), кілька периметрів чи суцільне тіло — міліметри й
// більше. Напрямок світла не бере участі в самому вимірі (раніше шлях брався з тіньової
// карти: на скрученій вазі він перетинав порожнину всередині й залежав від силуету —
// світлі плями-розводи). Кут до світла — лінійна пелюстка `back = max(0, −dot(n, l))`:
// на освітленому боці світіння нема, а на боці від світла воно росте до силуету проти
// світла і слідує формі (ребра читаються) — плато smoothstep на всьому боці від світла
// сплющувало форму, а видовження шляху `depth/back` гасило тонкий край клина (back ≈ 0.4).
const THIN_PATH_MM: f32 = 0.6;

fn thin_glow_through(depth_mm: f32) -> f32 {
    return exp(-depth_mm / THIN_PATH_MM);
}

// Кольорова тінь від прозорих: частка світла, що дійшла крізь пластик до точки `world`.
// Частина оптичної густини, що лежить між світлом і точкою, оцінюється за положенням точки
// між найближчою й найдальшою глибиною прозорого вздовж променя світла (пластик між ними
// вважається рівномірним): освітлений бік деталі — майже без тіні, дальній і стіл — уся.
const TRANSMIT_SOFT: f32 = 1.5;

fn transmit_at(world: vec3<f32>) -> vec3<f32> {
    let p = globals.shadow * vec4<f32>(world, 1.0);
    if any(p.xy < vec2<f32>(0.0)) || any(p.xy > vec2<f32>(1.0)) {
        return vec3<f32>(1.0);
    }
    // Густина — середнє чотирьох вибірок на TRANSMIT_SOFT мм: світло крізь стінки й
    // заповнення розсіюється вперед і заломлюється, тож тінь прозорого на фото м’яка, а одна
    // вибірка давала на столі різку ґратку заповнення (крок заповнення — кілька мм, тож
    // кілька текселів карти нічого не змінювали). params.y / params.z — UV тіні на мм.
    let o = TRANSMIT_SOFT * globals.params.y / max(globals.params.z, 1e-4);
    let density = 0.25 * (textureSampleLevel(transmit_map, cube_sampler, p.xy + vec2<f32>(o, o * 0.4), 0.0)
        + textureSampleLevel(transmit_map, cube_sampler, p.xy - vec2<f32>(o, o * 0.4), 0.0)
        + textureSampleLevel(transmit_map, cube_sampler, p.xy + vec2<f32>(-o * 0.4, o), 0.0)
        + textureSampleLevel(transmit_map, cube_sampler, p.xy + vec2<f32>(o * 0.4, -o), 0.0));
    let near = textureSampleLevel(transmit_near, cube_sampler, p.xy, 0.0).r;
    let bias = globals.params.y * 4.0;
    let part = clamp((p.z - near - bias) / max(density.a - near, 1e-4), 0.0, 1.0);
    return exp(-density.rgb * part);
}

// Контактна тінь: частка неба, яку закриває модель, з карти висот згори.
fn contact_ao(world: vec3<f32>) -> f32 {
    let p = globals.occupancy * vec4<f32>(world, 1.0);
    if any(p.xy < vec2<f32>(0.0)) || any(p.xy > vec2<f32>(1.0)) {
        return 1.0;
    }
    let size = vec2<f32>(textureDimensions(occupancy_map));
    let mm_per_uv = globals.params2.yz;
    let top = globals.params.w;
    let depth = globals.params2.x;
    var occluded = 0.0;
    var total = 0.0;
    for (var ring = 0; ring < 4; ring++) {
        let r = 1.2 * pow(2.2, f32(ring));
        for (var k = 0; k < 6; k++) {
            let a = (f32(k) + f32(ring) * 0.5) * 1.0471976;
            let offset = vec2<f32>(cos(a), sin(a)) * r;
            let uv = p.xy + offset / mm_per_uv;
            let texel = vec2<i32>(clamp(uv, vec2<f32>(0.0), vec2<f32>(0.9999)) * size);
            let d = textureLoad(occupancy_map, texel, 0);
            let h = max(top - d * depth - world.z, 0.0);
            // Синус кута підйому закриття: високе й близьке закриває більше неба.
            occluded += h / sqrt(h * h + r * r);
            total += 1.0;
        }
    }
    return clamp(1.0 - 0.9 * occluded / total, 0.0, 1.0);
}

// Затінення від форми для розсіяного світла: складки, місце під підборіддям і тулубом, між
// лапами, ніші. Точка на 0.6–5 мм від поверхні вздовж нормалі: якщо над такою точкою є
// модель (карта висот згори вища за неї), небо й верхні софтбокси звідти закриті. Опукла
// поверхня (верх, зовнішня стінка) так не затінюється: точка вздовж нормалі — над моделлю чи
// поза її рамкою. Ключове світло затінює тіньова карта, тут — лише оточення. Без цього в
// розсіяному світлі складки світилися так само, як відкриті місця, і форма читалась лише з
// боку ключового світла.
fn shape_ao(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let size = vec2<f32>(textureDimensions(occupancy_map));
    // Одна точка вздовж нормалі; її відстань (0.6–5.1 мм, частіше ближче — дрібні ніші)
    // змінюється від кадру до кадру накопичення (номер кадру — params2.w), тож готове
    // зображення усереднює весь діапазон, а кадр руху (номер 0) бере 2.2 мм. Зі сталими
    // відстанями межа затінення на кулі ставала смугою; три точки на кадр коштували ~1 мс
    // на 780M.
    let t = fract(globals.params2.w * 0.618034 + 0.6);
    let d = 0.6 + 4.5 * t * t;
    let q = world + n * d;
    let p = globals.occupancy * vec4<f32>(q, 1.0);
    if any(p.xy < vec2<f32>(0.0)) || any(p.xy >= vec2<f32>(1.0)) {
        return 1.0;
    }
    let h = globals.params.w - textureLoad(occupancy_map, vec2<i32>(p.xy * size), 0) * globals.params2.x;
    // У білій студії каталогу під нависання світить папір: затінення немає, а його край по
    // вертикалі стінки (вище — небо, нижче — навіс) читався на вазі прямою рискою.
    return 1.0 - select(0.7, 0.0, globals.view.w == STAGE_CATALOG) * smoothstep(0.2, 2.0, h - q.z);
}

// Нормаль огинальної поверхні стінки з карти висот згори. Здалеку шари дрібніші за піксель,
// і стінка — це сходинки (вертикальні боки валиків і заокруглені верхи), середня нормаль яких
// — нахил самої поверхні: на кулі, спині фігурки, похилій стінці 30–60° до столу. Профіль
// валика знає лише свій бік (±19° від вертикалі), тож без цього крива поверхня здалеку
// затінювалась як вертикальна стінка: ні градієнта світлоти від нахилу, ні смуги відблиску
// вздовж вигину — пласка пляма кольору. Карта висот бачить верхню огинальну (те, що видно
// згори), тож нормаль надійна лише там, де точка на ній (`w`): не під нависанням і не на
// вертикальній стінці, над якою вища частина моделі.
struct Envelope {
    n: vec3<f32>,
    w: f32,
}

fn envelope_height(texel: vec2<i32>, size: vec2<i32>) -> f32 {
    let t = clamp(texel, vec2<i32>(0), size - 1);
    return globals.params.w - textureLoad(occupancy_map, t, 0) * globals.params2.x;
}

fn envelope(world: vec3<f32>, layer: f32) -> Envelope {
    var out: Envelope;
    out.n = vec3<f32>(0.0, 0.0, 1.0);
    out.w = 0.0;
    let p = globals.occupancy * vec4<f32>(world, 1.0);
    if any(p.xy < vec2<f32>(0.0)) || any(p.xy >= vec2<f32>(1.0)) {
        return out;
    }
    let size = vec2<i32>(textureDimensions(occupancy_map));
    // Тексель карти (≈ 0.2 мм) зсувається на субтексель від кадру до кадру накопичення: без
    // цього межа, де точка сходить з огинальної, ставала драбинкою текселів.
    let f = globals.params2.w;
    let jitter = fract(vec2<f32>(f * 0.754877, f * 0.569840) + 0.5) - 0.5;
    let c = vec2<i32>(floor(p.xy * vec2<f32>(size) + jitter));
    // Модель над точкою не вища за кілька шарів — точка на верхній огинальній. Допуск із
    // запасом на неглибокі борозни рельєфу (хутро фігурки, ~0.3–0.5 мм): там вага плавно
    // спадає, а не обривається чорнильною рискою.
    let above = envelope_height(c, size) - world.z;
    out.w = 1.0 - smoothstep(3.0 * layer + 0.25, 6.0 * layer + 1.0, above);
    if out.w <= 0.0 {
        return out;
    }
    // Центральні різниці через ±2 текселі (≈ 0.4 мм на фігурці 60 мм): сходинки шарів
    // згладжуються, форма лишається. Рядки текстури йдуть від +Y світу до −Y.
    let mm = globals.params2.yz / vec2<f32>(size);
    let r = 2;
    let gx = (envelope_height(c + vec2<i32>(r, 0), size) - envelope_height(c - vec2<i32>(r, 0), size)) / (2.0 * f32(r) * mm.x);
    let gy = -(envelope_height(c + vec2<i32>(0, r), size) - envelope_height(c - vec2<i32>(0, r), size)) / (2.0 * f32(r) * mm.y);
    let g = vec2<f32>(gx, gy);
    // Сусід за краєм моделі (згори видно підлогу) дає стрибок, а не нахил: понад ~80° —
    // стінка, її затінює профіль валика.
    out.w *= 1.0 - smoothstep(3.0, 6.0, length(g));
    out.n = normalize(vec3<f32>(-g, 1.0));
    return out;
}

// ---- освітлення поверхні ----

// Ключове світло — софтбокс (env.wgsl, `key_box`): дифуз від нього рахується тут, з тінню,
// а відблиск — відбиття того самого софтбокса в кубічній карті (обмежене його яскравістю,
// розмите шорсткістю, анізотропне для Silk). Точкового піку відблиску немає: з α 0.09
// (Basic) він був ~6× яскравіший за відбиття самого софтбокса й переходив у біле.
// Синус кутового піврозміру софтбокса: термінатор м’який на ±17°.
const KEY_HORIZON: f32 = 0.3;

// Заповнювальне світло від камери (E/π на поверхні, повернутій до нього): велика м’яка
// панель біля об’єктива, трохи вище (`CAM_FILL_LIFT`). Ключове світло нерухоме відносно
// столу (тіньова карта не перемальовується при обертанні), тож без цього сторона, на яку
// дивиться камера, могла бути освітлена лише ковзно — червона вежа чи синя ваза в типовому
// ракурсі виходили глухими й темними, хоча на справжніх фото виробу освітлена сторона —
// каталожний колір. Тінь такого світла завжди за деталлю (воно з боку ока), тож тіньова
// карта не потрібна. Лише дифуз: його відбиття на гранях, повернутих до камери, — рівна
// «засвітка», якої на фото немає (там об’єктив, а не джерело).
const CAM_FILL: f32 = 0.2;
// Розкид мікронормалей уздовж лінії при anisotropy = 1, рад (див. `shade`).
const ANISO_SPREAD: f32 = 0.4;
// Найменший F0 металізованого відблиску (лінійно, див. `shade`).
const METAL_F0_FLOOR: f32 = 0.18;
// Яку частку дифузу забирає `metallic` (див. `shade`).
const METAL_DIFFUSE_LOSS: f32 = 0.5;
const CAM_FILL_LIFT: f32 = 0.35;
// Пелюстка ключового світла (`bead_shading`): сила; перламутр — ширина поперек лінії
// (× шорсткість), додаток уздовж (× anisotropy) і частка дифузу (глибший колір поза відблиском).
const LOBE_GAIN: f32 = 0.9;
// Ширина пелюстки сатину (діелектрики) поперек лінії, × шорсткість.
const LOBE_ACROSS: f32 = 1.0;
// Перламутр: лусочки слюди лежать уздовж потоку рівно, а довкола валика — за його круглим
// боком, тож пелюстка широка ПОПЕРЕК лінії (`PEARL_ACROSS`, рад понад шорсткість) і вузька
// ВЗДОВЖ (`PEARL_ALONG` × шорсткість). Смуга відблиску йде там, де азимут стінки — посередині
// між оком і світлом: на скрученій вазі — поперек грані вздовж шарів, на циліндрі — вертикально.
const PEARL_ACROSS: f32 = 0.6;
const PEARL_ALONG: f32 = 0.9;
// Колір відблиску: (основа / max)^PEARL_TINT — світліший і жовтіший (Gold) за пластик.
const PEARL_TINT: f32 = 0.45;
// Слабкий ореол довкола смуги: сила й ширина вздовж лінії.
const PEARL_HALO: f32 = 0.22;
const PEARL_HALO_ALONG: f32 = 0.13;
// Silk у білій студії каталогу. Ключове світло там вужче, тож смуга тонша (на фото Gold — 9 px
// з 325, ±3° азимуту) і яскравіша, майже світло-жовта; решта — каталожний колір без
// поглиблення: світлий папір підсвічує з усіх боків (тінь на фото лише трохи помаранчевіша —
// `FILL`). `METAL` — частка metallic: дзеркальне F0 0.9 забирало в дифузу червоний, і золото
// ставало оливковим. `FLOOR` — найтемніший перламутр (чорний Silk — темно-сірий).
const CATALOG_PEARL_ALONG: f32 = 0.18;
const CATALOG_PEARL_BASE: f32 = 0.9;
const CATALOG_PEARL_FLOOR: f32 = 0.08;
const CATALOG_PEARL_GAIN: f32 = 3.0;
const CATALOG_PEARL_TINT: f32 = 0.40;
const CATALOG_PEARL_FILL: f32 = 0.4;
// Ореол у каталозі ширший: на фото золото переливається від жовтого біля смуги до
// помаранчевого далі від неї, а не рівне.
const CATALOG_PEARL_HALO: f32 = 0.20;
const CATALOG_PEARL_HALO_ALONG: f32 = 0.30;
const CATALOG_PEARL_METAL: f32 = 0.25;
// Частка власної тіні, яку бачить смуга в каталозі: лампа велика, і край грані за стрічкою
// затінений від неї лише частково — на фото смуга йде через усю грань.
const CATALOG_PEARL_SHADE: f32 = 0.3;
// М’яка смуга решти пластиків у каталозі (ABS, PETG, матові): та сама геометрія. Приріст на фото —
// ≈ √основи: чорний PETG Matte +0.02, білий Matte +0.11, ABS +0.19 (лінійно).
const CATALOG_BAND: f32 = 0.42;
const CATALOG_BAND_ALONG: f32 = 0.06;
// Найяскравіше в студії, крім ключового софтбокса (контровий 1.5): стеля відбиття перламутру.
const PEARL_ENV_MAX: f32 = 1.5;

// Опромінення / π від заповнювального світла камери на нормалі `n` (`v` — до ока).
fn cam_fill(n: vec3<f32>, v: vec3<f32>) -> f32 {
    return CAM_FILL * clamp(dot(n, normalize(v + vec3<f32>(0.0, 0.0, CAM_FILL_LIFT))), 0.0, 1.0);
}

// Косинус для дифузу від джерела кутового радіуса asin(KEY_HORIZON): біля термінатора
// опромінення спадає плавно (сферичне джерело, наближення горизонту), далі — як у точки.
fn area_nl(nl: f32) -> f32 {
    let k = KEY_HORIZON;
    if nl >= k {
        return nl;
    }
    let t = max(nl + k, 0.0);
    return t * t / (4.0 * k);
}

struct Surface {
    base: vec3<f32>,
    roughness: f32,
    metallic: f32,
    specular: f32,
    clearcoat: f32,
    clearcoat_roughness: f32,
    sheen: f32,
    anisotropy: f32,
    translucency: f32,
    emission: f32,
    // Пелюстка ключового світла (`lobe` пресета): див. `bead_shading`.
    lobe: f32,
    tangent: vec3<f32>,
    ao: f32,
    shadow: f32,
    // Колір світла, що пройшло крізь прозорий пластик (кольорова тінь); 1 — без нього.
    tint: vec3<f32>,
}

fn default_surface(base: vec3<f32>, roughness: f32) -> Surface {
    var s: Surface;
    s.base = base;
    s.roughness = roughness;
    s.metallic = 0.0;
    s.specular = 0.5;
    s.clearcoat = 0.0;
    s.clearcoat_roughness = 0.1;
    s.sheen = 0.0;
    s.anisotropy = 0.0;
    s.translucency = 0.0;
    s.emission = 0.0;
    s.lobe = 0.0;
    s.tangent = vec3<f32>(1.0, 0.0, 0.0);
    s.ao = 1.0;
    s.shadow = 1.0;
    s.tint = vec3<f32>(1.0);
    return s;
}

fn shade(n_in: vec3<f32>, v: vec3<f32>, s: Surface) -> vec3<f32> {
    var n = n_in;
    if dot(n, v) < 0.0 {
        // Імпостор на силуеті може дати нормаль від ока — дзеркалимо в бік камери.
        n = normalize(n - v * dot(n, v) * 1.01);
    }
    let l = globals.light.xyz;
    let h = normalize(l + v);
    let nv = clamp(dot(n, v), 1e-4, 1.0);
    let nl_raw = dot(n, l);
    let nl = clamp(nl_raw, 0.0, 1.0);
    let nh = clamp(dot(n, h), 0.0, 1.0);
    let rough = clamp(s.roughness, 0.03, 1.0);
    let a = rough * rough;
    // Відблиск металізованих — колір філаменту, але не темніший за METAL_F0_FLOOR: перламутр і
    // лусочки відбивають і там, де пігмент темний (чорний Silk на приладі — L* 48, сріблясто-
    // сірий).
    // Відтінок той самий: колір лише масштабується вгору до METAL_F0_FLOOR у найбільшому каналі
    // (мідь лишається мідною, а не сірою; чорний — сірий, як на приладі).
    // Поріг росте з metallic: перламутровий Silk (0.6) — повний, слабко металевий Metal
    // (0.35) — третина: Iron Gray на фото темний, «майже без металевого ефекту».
    let floor_k = METAL_F0_FLOOR * min(s.metallic / 0.6, 1.0) * min(s.metallic / 0.6, 1.0);
    let base_peak = max(max(s.base.r, s.base.g), max(s.base.b, 1e-4));
    let metal_f0 = max(s.base * (floor_k / base_peak), s.base);
    let f0 = mix(vec3<f32>(0.08 * s.specular), max(metal_f0, vec3<f32>(floor_k * 0.25)), s.metallic);
    // Металізовані PLA (Silk, Metal) — не метал, а пластик із лусочками пігменту: відблиск
    // кольору філаменту, але й дифуз лишається (освітлена сторона на фото — каталожний колір
    // або світліша). Повний метал (дифуз × (1 − metallic)) робив Silk і Metal темними.
    let diffuse_color = s.base * (1.0 - s.metallic * METAL_DIFFUSE_LOSS);
    let light = globals.light_color.rgb * globals.light.w;

    // Анізотропія: дотична — уздовж валика. Відблиск Silk тягнеться ВЗДОВЖ ліній — тонкі
    // яскраві смуги по гребенях шарів і контурах (фото дракона, візора, фенікса), а не
    // «колона» поперек шарів: зігнута нормаль нижче повертається довкола осі поперек валика.
    let t = normalize(s.tangent - n * dot(n, s.tangent));
    let across_t = normalize(cross(n, t) + vec3<f32>(0.0, 0.0, 1e-6));

    // Відбиття студії й гілка анізотропії (перламутр — лише в ній).
    let r = reflect(-v, n);
    var prefiltered = textureSampleLevel(spec_cube, cube_sampler, r, rough * SPEC_MIPS).rgb;
    var r_key = r;
    if s.anisotropy > 0.01 {
        if s.lobe > 0.0 {
            // Перламутр: ключове світло — пелюстка (`bead_shading`, у `sparkle`); з оточення —
            // лише решта студії: відбиття малого софтбокса (16.75 × F0 0.5) вибілювало пік.
            prefiltered = min(prefiltered, vec3<f32>(PEARL_ENV_MAX));
            if globals.view.w == STAGE_CATALOG {
                // Розсіяне світло кімнати без софтбокса: інакше його відбиття — квадратна пляма.
                prefiltered = textureSampleLevel(irr_cube, cube_sampler, r, 0.0).rgb;
            }
        } else {
            // Витягнутий уздовж лінії відблиск (Metal, ABS): мікронормалі валика розкидані
            // вздовж лінії (кут ψ довкола осі поперек валика) з розкидом σ = ANISO_SPREAD ·
            // anisotropy, поперек — лише шорсткість і профіль валика. Найяскравіше в такій
            // смузі — ключовий софтбокс, тож беремо нормаль родини, що найкраще наводить
            // відбиття на нього (ψ до піввектора h), з вагою гаусіана від ψ: де лінії треба
            // нахилитись менше за σ, відблиск тягнеться смугою вздовж шару. Решта студії — як
            // завжди, через n. Одна вибірка карти. (Зігнута нормаль Filament тут не годилась:
            // вона повертає відбиття до ока, тобто на фон за камерою.)
            // Нормаль родини — проєкція піввектора на площину (n, уздовж лінії); ψ² ≈ 2(1 − cos ψ).
            let side_n = cross(across_t, n);
            let hn = dot(h, n);
            let n_psi = normalize(n * hn + side_n * dot(h, side_n));
            let cos_psi = select(-1.0, dot(n_psi, n), hn > 0.0);
            let sigma = ANISO_SPREAD * s.anisotropy;
            let w = exp(-2.0 * (1.0 - cos_psi) / (sigma * sigma));
            r_key = reflect(-v, n_psi);
            let stretched = textureSampleLevel(spec_cube, cube_sampler, r_key, rough * SPEC_MIPS).rgb;
            prefiltered = mix(prefiltered, max(prefiltered, stretched), w);
        }
    }

    // --- пряме ключове світло: лише дифуз (м’який термінатор софтбокса) і тканинний
    // відблиск; дзеркальний відблиск — відбиття софтбокса з оточення нижче ---
    let f = f_schlick(f0, nl);
    // Напівпрозорість: обгорнутий дифуз (світло заходить за термінатор) і просвіт ззаду.
    let wrap = s.translucency * 0.5;
    let nl_wrap = max(area_nl(nl_raw), clamp((nl_raw + wrap) / ((1.0 + wrap) * (1.0 + wrap)), 0.0, 1.0));
    var direct = (diffuse_color * (vec3<f32>(1.0) - f) / PI) * nl_wrap;
    let back = pow(clamp(dot(v, -l), 0.0, 1.0), 4.0) * s.translucency * 0.35;
    direct += diffuse_color * back;
    // Тканинний відблиск (матові, TPU).
    let sheen_color = mix(vec3<f32>(1.0), s.base, 0.5) * s.sheen;
    direct += sheen_color * d_charlie(rough, nh) * v_neubelt(nv, nl) * nl;
    // Лак пропускає до основи те, що не відбив (його відблиск — з оточення).
    direct *= (1.0 - f_schlick1(0.04, nl) * s.clearcoat) * light * s.shadow * s.tint;

    // --- оточення ---
    let env = globals.light_color.w;
    var irr = textureSampleLevel(irr_cube, cube_sampler, n, 0.0).rgb;
    if s.translucency > 0.0 {
        irr = mix(irr, textureSampleLevel(irr_cube, cube_sampler, -n, 0.0).rgb, s.translucency * 0.3);
    }
    let fr = env_brdf(f0, nv, rough);
    // Закривання відблиску (Lagarde): у западинах між шарами відблиск теж гасне.
    let spec_ao = clamp(pow(nv + s.ao, exp2(-16.0 * a - 1.0)) - 1.0 + s.ao, 0.0, 1.0);
    // Тінь ключового світла гасить його відбиття — там, де відбитий промінь дивиться на
    // софтбокс (≈ 15–25° навколо), — а відбиття решти студії лише трохи (тінь — ще й ознака
    // закритого місця). Шорстке відбиття ширше, тож і зона тіні ширша.
    let lit = s.shadow * (s.tint.r + s.tint.g + s.tint.b) / 3.0;
    let key_align = smoothstep(0.9 - 0.5 * a, 0.97 - 0.3 * a, dot(r_key, l));
    let env_shadow = mix(mix(0.8, 1.0, lit), lit, key_align);
    let glare = select(1.0, mix(CATALOG_GLARE, 1.0, min(s.metallic * 1.7, 1.0)), globals.view.w == STAGE_CATALOG);
    var ambient = diffuse_color * irr * s.ao + prefiltered * fr * (glare * spec_ao * env_shadow);
    ambient += sheen_color * irr * (0.25 * glare * s.ao);
    let fc_env = f_schlick1(0.04, nv) * s.clearcoat * glare;
    let coat_env = textureSampleLevel(spec_cube, cube_sampler, reflect(-v, n), s.clearcoat_roughness * SPEC_MIPS).rgb;
    ambient = ambient * (1.0 - fc_env) + coat_env * fc_env * spec_ao * env_shadow;
    ambient *= env;
    // Заповнювальне від камери: (1 − F) — як у дифузу ключового світла.
    let fill = diffuse_color * (vec3<f32>(1.0) - f_schlick(f0, nv)) * cam_fill(n, v) * s.ao * globals.light_color.rgb;

    return direct + ambient + fill + s.base * s.emission * 2.0;
}

// ---- валики ----

struct BeadOut {
    @builtin(position) @invariant clip: vec4<f32>,
    // Точка прямокутника перед валиком (промінь ока йде крізь неї).
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) a: vec3<f32>,
    @location(2) @interpolate(flat) b: vec3<f32>,
    @location(3) @interpolate(flat) side: vec3<f32>,
    @location(4) @interpolate(flat) up: vec3<f32>,
    @location(5) @interpolate(flat) dims: vec3<f32>,
    @location(8) @interpolate(flat) cut_a: vec4<f32>,
    @location(9) @interpolate(flat) cut_b: vec4<f32>,
    @location(6) @interpolate(flat) material: vec3<u32>,
    // Шлях променя крізь цей валик, мм (clear.wgsl).
    @location(7) @interpolate(flat) chord: f32,
    // Спільний заокруглений стик (`Bead::joint`), для товщини прозорих.
    @location(10) @interpolate(flat) joint: vec4<f32>,
    // Товщина стінки за нормаллю, мм — атрибут валика з CPU (`photo::bead::wall_depths`):
    // глибина суцільного пластику за видимою поверхнею в площині шару. Світіння тонкого
    // (`thin_glow`) — з неї; тіньова карта для цього не читається.
    // yz — нахил поверхні стінки на початку й у кінці сегмента (`Bead::wall_depth`).
    @location(11) @interpolate(flat) wall_depth: vec3<f32>,
}

fn bead_out(vertex: u32, pick: u32) -> BeadOut {
    let b = bead_vertex(vertex, globals.view_proj, vec4<f32>(globals.eye.xyz, 0.0), globals.view, vec2<u32>(pick, globals.clear.x));
    var out: BeadOut;
    out.clip = b.clip;
    out.world = b.world;
    out.a = b.a;
    out.b = b.b;
    out.side = b.side;
    out.up = b.up;
    out.dims = b.dims;
    out.cut_a = b.cut_a;
    out.cut_b = b.cut_b;
    out.material = b.material;
    out.chord = b.chord;
    out.joint = b.joint;
    out.wall_depth = b.wall_depth;
    return out;
}

// Глибина найближчих непрозорих валиків з попереднього проходу (`fs_bead_prepass`), на
// півроздільності (один зразок на 2×2 пікселі кадру). Основний прохід за нею відкидає
// закриті валики до затінення.
@group(2) @binding(1) var prepass_depth: texture_depth_2d;
// Те саме для найближчих прозорих валиків (з прозорими; інакше заглушка 1×1).
@group(2) @binding(2) var clear_prepass_depth: texture_depth_2d;

// Чи закритий валик з глибиною `own` у пікселі `px` (обернена глибина: більша — ближча).
// Порівняння з найдальшою глибиною хреста 3×3 текселів: на краю переднього валика сусідні
// текселі бачать задній, і він не відкидається — інакше в непокритих вибірках MSAA
// проступив би фон. Промені двох проходів різні (центр текселя й пікселя), тож на похилій
// поверхні глибини різняться в межах сусідніх текселів — хрест це покриває. `tol` —
// відносний допуск (див. `bead_shading`).
fn hidden_in(depth: texture_depth_2d, px: vec2<f32>, own: f32, tol: f32) -> bool {
    let size = vec2<i32>(textureDimensions(depth)) - 1;
    let c = clamp(vec2<i32>(px * 0.5), vec2<i32>(0), size);
    var far = textureLoad(depth, c, 0);
    // Видимий валик (майже всі затінені фрагменти) — один тексель.
    if own >= far * (1.0 - tol) {
        return false;
    }
    far = min(far, textureLoad(depth, clamp(c + vec2<i32>(1, 0), vec2<i32>(0), size), 0));
    far = min(far, textureLoad(depth, clamp(c - vec2<i32>(1, 0), vec2<i32>(0), size), 0));
    far = min(far, textureLoad(depth, clamp(c + vec2<i32>(0, 1), vec2<i32>(0), size), 0));
    far = min(far, textureLoad(depth, clamp(c - vec2<i32>(0, 1), vec2<i32>(0), size), 0));
    return own < far * (1.0 - tol);
}

// Попередні проходи: `pick` — непрозорі (`BEADS_OPAQUE`) чи прозорі (`BEADS_CLEAR`).
// Приглушені підтримки напівпрозорі — за ними видно валики, тож у попередні проходи не
// йдуть (режим «сховати» для них).
fn prepass_out(vertex: u32, pick: u32) -> BeadOut {
    var view = globals.view;
    if view.x == 1u {
        view.x = 2u;
    }
    let b = bead_vertex(vertex, globals.view_proj, vec4<f32>(globals.eye.xyz, 0.0), view, vec2<u32>(pick, globals.clear.x));
    var out: BeadOut;
    out.clip = b.clip;
    out.world = b.world;
    out.a = b.a;
    out.b = b.b;
    out.side = b.side;
    out.up = b.up;
    out.dims = b.dims;
    out.cut_a = b.cut_a;
    out.cut_b = b.cut_b;
    out.material = b.material;
    out.chord = b.chord;
    out.joint = b.joint;
    out.wall_depth = b.wall_depth;
    return out;
}

@vertex
fn vs_bead_prepass(@builtin(vertex_index) vertex: u32) -> BeadOut {
    return prepass_out(vertex, BEADS_OPAQUE);
}

@vertex
fn vs_bead_clear_prepass(@builtin(vertex_index) vertex: u32) -> BeadOut {
    var out = prepass_out(vertex, BEADS_CLEAR);
    // Горбик шва на прозорому — лише відблиск поверх стінки (`clear_shade`): найближча
    // прозора поверхня тут — стінка, інакше її відкидав би допуск.
    if (out.material.y & FLAG_SEAM) != 0u {
        out.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    }
    return out;
}

// Попередній прохід: лише трасована глибина в центрі пікселя.
//@early_depth_test(less_equal)
@fragment
fn fs_bead_prepass(in: BeadOut) -> @builtin(frag_depth) f32 {
    let rd = normalize(in.world - globals.eye.xyz);
    let hit = bead_trace(in.world, rd, in.a, in.b, in.side, in.up, in.dims, in.cut_a, in.cut_b, 1e-4);
    if hit.coverage < 0.5 {
        discard;
    }
    return bead_depth(globals.view_proj, hit.pos);
}

// Промінь ока крізь піксель і валик.
fn bead_hit(in: BeadOut) -> BeadHit {
    let px = 0.5 * length(fwidth(in.world));
    let rd = normalize(in.world - globals.eye.xyz);
    return bead_trace(in.world, rd, in.a, in.b, in.side, in.up, in.dims, in.cut_a, in.cut_b, px);
}

@vertex
fn vs_bead(@builtin(vertex_index) vertex: u32) -> BeadOut {
    return bead_out(vertex, BEADS_ALL);
}

// Непрозорі слоти, коли в кадрі є й прозорі (ті малює clear.wgsl).
@vertex
fn vs_bead_opaque(@builtin(vertex_index) vertex: u32) -> BeadOut {
    return bead_out(vertex, BEADS_OPAQUE);
}

// ---- профіль валика ----
//
// Переріз валика — сплющений stadium (Slic3r: прямокутник із півколами по краях), а сусідні
// шари й лінії зливаються: від «трубки» на поверхні лишається пологий горб, і між валиками —
// мілка канавка із заокругленим дном. Профіль задано кутом нормалі в площині перерізу
// як функцією положення `u` поперек валика (−1…1, ±1 — стик із сусіднім):
//   дуга кола з глибиною канавки `depth` (частка півшару): кут = asin(u / R),
//   R = (1 + depth²) / (2·depth); біля стику (|u| > PROFILE_FILLET) кут плавно повертається
//   до 0 — дно канавки заокруглене, нормаль на стику однакова з обох боків.
// CPU-дзеркало й тести — `photo/bead.rs::profile_angle`.

// Глибина канавки між шарами стінки (частка піввисоти шару): ≈ 0.022 мм на шарі 0.2 мм,
// порядку Rz бічної стінки FDM; нахил нормалі на схилі до ~19°.
const WALL_GROOVE: f32 = 0.22;
// Глибина канавки між лініями верхньої поверхні (частка півширини): лінії розплющені соплом.
const TOP_GROOVE: f32 = 0.12;
const PROFILE_FILLET: f32 = 0.78;

fn profile_angle(u: f32, depth: f32) -> f32 {
    let r = (1.0 + depth * depth) / (2.0 * depth);
    let a = abs(clamp(u, -1.0, 1.0));
    let arc = asin(min(a, PROFILE_FILLET) / r);
    let fillet = 1.0 - smoothstep(PROFILE_FILLET, 1.0, a);
    return sign(u) * arc * fillet;
}

// Скільки рельєфу лишити за розміром шару на екрані (пікселів на висоту/ширину валика):
// дрібніше за ~2 px рельєф не відтворити без муару — поверхня стає суцільною.
fn relief_lod(bead_px: f32) -> f32 {
    return smoothstep(1.6, 7.0, bead_px);
}

// Полиця сходинки шару на пологому схилі, пікселів: від скількох огинальна нормаль
// (`envelope`) поступається справжнім сходинкам (див. `bead_shading`).
const LEDGE_LO: f32 = 1.5;
const LEDGE_HI: f32 = 4.0;

// Поверхня валика в пікселі: нормаль, матеріал, візерунок, тінь. Спільне для непрозорого
// (`fs_bead`) і прозорого (`fs_clear`) проходів.
struct BeadShading {
    n: vec3<f32>,
    v: vec3<f32>,
    s: Surface,
    sparkle: vec3<f32>,
    // Покриття пікселя силуетом × напівпрозорість підтримок (alpha-to-coverage).
    alpha: f32,
    // Точка поверхні й її глибина (`frag_depth`).
    pos: vec3<f32>,
    depth: f32,
    // Поворот згладженого боку в точці (`bead_smooth_turn`), для товщини прозорих.
    turn: vec2<f32>,
}

// `clear` — прохід прозорих: лише найближчий прозорий валик у пікселі.
fn bead_shading(in: BeadOut, clear: bool) -> BeadShading {
    // Потрібне ще для профілю — одне число матеріалу: `p5.y` = relief, знак «−» —
    // анізотропний (Silk). Два окремі завантаження з масиву матеріалів тут коштували ~5 %
    // кадру на 780M (+1.3 мс після простою), одне — у межах шуму.
    let relief_signed = materials[min(in.material.x, MAX_MATERIALS - 1u)].p5.y;
    let relief = abs(relief_signed);
    let aniso_far = relief_signed < 0.0;
    // Прямокутник стоїть перед капсулою: якщо навіть він позаду ближчого валика, трасувати
    // нема чого (на 4K це більшість перекритих фрагментів).
    // Допуск — відстань, а не частка глибини: канавка між шарами ввігнута, і всі тексели
    // попереднього проходу довкола її дна ближчі за нього (на ~⅓ ширини валика). Глибина
    // зворотна (≈ near/z), тож відстань dz — це відносна поправка dz/z. Сусідня лінія того
    // самого шару лежить далі (≈ 2 ширини) і так само відкидається.
    let tol = (in.dims.x + 3.0 * length(fwidth(in.world))) / distance(globals.eye.xyz, in.world);
    if hidden_in(prepass_depth, in.clip.xy, in.clip.z, tol) || (clear && hidden_in(clear_prepass_depth, in.clip.xy, in.clip.z, tol)) {
        discard;
    }
    let hit = bead_hit(in);
    let own_depth = bead_depth(globals.view_proj, hit.pos);
    // Прозорі змішуються без тесту глибини між собою, тож тут допуск вужчий: на скільки
    // власна глибина змінюється за 2–3 пікселі (тексель попереднього проходу й сусід).
    // Великий лише на дні канавки, де поверхня різко йде вглиб, — інакше два валики
    // змішались би в одному пікселі двічі. Не більший за глибину канавки (~0.45 ширини):
    // верх еліпса, видний по дотичній на рівні ока, має величезний нахил, і без межі валик
    // за сусіднім проступав би світлою рискою.
    let tol_clear = min(3e-5 + 3.0 * fwidth(own_depth) / max(own_depth, 1e-9), tol * 0.45);
    // Промах або валик за ближчим — одразу, до дорогого затінення.
    if hit.coverage <= 0.0 || hidden_in(prepass_depth, in.clip.xy, own_depth, tol)
        || (clear && hidden_in(clear_prepass_depth, in.clip.xy, own_depth, tol_clear)) {
        discard;
    }
    // Прозорі змішуються, тож смугу допуску біля площини косого стику (її не відкидає
    // жоден із сусідів, `bead_trace`) малює лише наступний валик — інакше колір у ній
    // змішувався двічі й на кожному стику світилась тонка насичена лінія.
    if clear && in.cut_b.w > 0.5 && dot(hit.pos - in.b, in.cut_b.xyz) > -in.dims.x * 0.02 {
        discard;
    }
    // Розмір пікселя біля валика: прямокутник — площина, тож похідні гладкі й на краях.
    let world_fw = length(fwidth(in.world));
    let v = normalize(globals.eye.xyz - hit.pos);
    let wall = (in.material.y & FLAG_WALL) != 0u;
    let hw = in.dims.x;
    let hh_layer = in.dims.z;
    // Еліптичний переріз: справжня форма вільного валика.
    let n_ellipse = hit.normal;

    // Базис перерізу: o — нормаль поверхні, яку валики утворюють разом (стінка — убік,
    // заповнення — угору), across — поперек валика в площині перерізу, fwd — уздовж.
    let fwd = normalize(in.b - in.a + vec3<f32>(1e-6, 0.0, 0.0));
    var o = in.up * select(-1.0, 1.0, hit.local.z >= 0.0);
    if wall {
        // Бік стінки — той, з якого піксель (зовнішня чи внутрішня половина валика).
        o = in.side * select(-1.0, 1.0, hit.local.y >= 0.0);
    }
    var across = normalize(cross(o, fwd));
    // Стінка з горизонтальною віссю — і на заокругленому кінці: бік `o` — горизонтальна
    // частина нормалі еліпса (на циліндрі це ±side, як вище; на кінці вона плавно
    // обертається довкола торця), поперек — вертикаль, тож профіль шару той самий, що на
    // стінці поруч. Раніше кінець брав справжню нормаль еліпса: її низ у смузі шару
    // дивиться вниз круто (переріз у 1.35 раза вищий за шар), а стінка поруч — лише до
    // ~19°, і на кожному гострому куті ребра (там і шов) під торцем лягала чорна риска.
    let seam = (in.material.y & FLAG_SEAM) != 0u;
    let level = vec3<f32>(n_ellipse.xy, 0.0);
    let ring = wall && in.up.z > 0.9 && dot(level, level) > 1e-6;
    if ring {
        o = level * inverseSqrt(dot(level, level));
        across = vec3<f32>(0.0, 0.0, 1.0);
    }
    // Положення поперек валика: −1…1 від стику до стику (стінка — у півшарах від осі).
    let extent = select(hw, hh_layer, wall);
    let u = clamp(dot(hit.pos - hit.axis, across) / extent, -1.0, 1.0);
    // Глибина канавки — стала (компілятор згортає профіль; змінна глибина коштувала +1.2 мс
    // кадру на 780M після простою); `relief` пресета (Silk — «пухкі» округлі валики) множить
    // готовий кут профілю й затінення канавки — те саме для малих кутів.
    let depth = select(TOP_GROOVE, WALL_GROOVE, wall);
    // Шар чи лінія на екрані, пікселів: `world_fw` — піксель на прямокутнику, повернутому до
    // камери, а шар під ковзним кутом стиснутий ракурсом (|across × v|) — інакше рельєф
    // лишався там, де шар уже менший за піксель, і давав муар.
    let foreshort = sqrt(max(1.0 - dot(across, v) * dot(across, v), 0.0));
    let lod = relief_lod(2.0 * extent * foreshort / max(world_fw, 1e-5));
    let phi = profile_angle(u, depth) * relief * lod;
    // Заокруглений кінець валика (обрив лінії) — теж рельєф: здалеку зливається з поверхнею.
    let a_f = select(clamp(dot(n_ellipse, fwd), -1.0, 1.0) * lod, 0.0, ring);
    var n = normalize(fwd * a_f + (o * cos(phi) + across * sin(phi)) * sqrt(1.0 - a_f * a_f));
    // Стінка поза смугою свого шару (верх чи низ еліпса, видно на сходинках похилої стінки й
    // на силуеті): профіль злитих валиків тут не діє, бік `o` перекидається через верх
    // валика. Тут — справжня нормаль еліпса, з плавним переходом.
    // Так само на заокругленому кінці лінії, що не стінка (заповнення, верх): бік `o` за
    // знаком зміщення перекидався посередині півкулі — жорстка межа світлого й темного.
    // Стінка тут обходиться без цього (`ring` вище).
    let cap = smoothstep(0.0, 0.35, abs(hit.local.x) / hw);
    var exact = select(cap, 0.0, ring);
    // Горбик шва (еліпсоїд без осі, `photo::bead`) — наплив, вплавлений у стінку: лише
    // профіль. Його низ звисає в канавку шару нижче, і справжній еліпс там чорнів.
    if wall && !seam {
        // Лише за межею шару: дно видимої канавки (≤ 1.0) лишається на профілі, інакше
        // смуга еліпса, вужча за піксель, спалахувала б рискою на окремих шарах.
        // Анізотропні (Silk): здалеку (шар — 1–2 px) верх і низ еліпса, що потрапляють у
        // центр пікселя через раз, з вузьким яскравим відблиском давали дуги муару на кулі й
        // циліндрі — там їх гасить LOD, як і профіль. Решта пресетів — як були.
        let far = select(1.0, lod, aniso_far);
        exact = max(exact, smoothstep(1.0, 1.3, abs(hit.local.z) / hh_layer) * far);
    }
    n = normalize(mix(n, n_ellipse, exact));
    // Верх стінки без шару над нею (останній шар, сходинки похилої поверхні, межа повзунка)
    // видно лише згори — там справжній еліптичний верх; збоку цю зону закриває валик вище,
    // тож профіль не страждає. Здалеку (lod → 0) зона верху менша за піксель і мерехтіла б,
    // тож замість неї — стала для валика нормаль, нахилена вгору на ~65°, з вагою 0.8:
    // приблизно середнє того, що від валика видно згори.
    let up_sign = select(-1.0, 1.0, across.z >= 0.0);
    let from_above = smoothstep(0.45, 0.85, abs(dot(v, across)));
    let cap_near = smoothstep(0.72, 0.95, u * up_sign);
    // Огинальна з карти висот (`envelope`) — замість сталого нахилу, де вона відома.
    // Лише з боку, куди дивиться огинальна (зовнішній бік периметра): протилежний бік борозни
    // лишається на сталому нахилі, інакше він чорнів рискою.
    // Потрібна лише здалеку (lod < 1) і лише стінці: зблизька й на заповненні не читається.
    var env: Envelope;
    env.n = vec3<f32>(0.0, 0.0, 1.0);
    env.w = 0.0;
    let seg_len = length(in.b - in.a);
    let seg_t = dot(hit.axis - in.a, fwd) / max(seg_len, 1e-6);
    // Поворот огинальної разом зі стінкою (`turn` нижче): нахил відомий відносно боку валика,
    // нормаль з карти висот — уже у світі.
    let tilted = in.wall_depth.y < TILT_UNKNOWN;
    if lod < 1.0 && wall && !seam {
        if tilted {
            // Нахил відомий із сусідніх шарів (`photo::bead::surface_tilts`): і на верхній, і
            // на нижній (нависання), і на закритій з обох боків поверхні, без зерна карти.
            let a = mix(in.wall_depth.y, in.wall_depth.z, clamp(seg_t, 0.0, 1.0)) * sign(dot(o, in.side));
            env.n = o * cos(a) - vec3<f32>(0.0, 0.0, sin(a));
            // Полиця сходинки видна і з внутрішнього боку лінії — там `o` дивиться всередину,
            // а поверхня та сама: нормаль — у бік ока, а на силуеті, де око вирішує навмання, —
            // у бік видимої частини валика.
            if dot(env.n, v + 0.25 * n_ellipse) < 0.0 {
                env.n = -env.n;
            }
            env.w = 1.0;
        } else {
            env = envelope(hit.pos, 2.0 * hh_layer);
        }
    }
    // Сходинки шарів на пологому схилі: полиця кожного шару завширшки шар / tg(нахилу), тож
    // на спині фігурки вона в рази ширша за сам шар. Поки полиця на екрані — кілька пікселів,
    // сходинки видно (полиця — верх еліпса, `exact`; підступ — бік валика), і огинальна їх
    // не згладжує: здалеку читаються тонкі горизонталі шарів. Раніше огинальна вмикалась за
    // висотою шару й на загальному плані стирала всі сходинки — «гладкий пластилін».
    // Ракурс згори майже не стискає полицю, збоку — стискає (|v.z|).
    let rise = sqrt(max(1.0 - env.n.z * env.n.z, 1e-4));
    let ledge_px = 2.0 * hh_layer * abs(env.n.z) / rise * max(abs(v.z), 0.15) / max(world_fw, 1e-5);
    let env_w = env.w * select(smoothstep(-0.1, 0.3, dot(o, env.n)), 1.0, tilted) * (1.0 - smoothstep(LEDGE_LO, LEDGE_HI, ledge_px));
    let top_cap = mix(0.8 * (1.0 - env_w), cap_near, lod) * from_above * select(0.0, 1.0, wall && !seam);
    let cap_n = normalize(mix(normalize(o * 0.45 + across * up_sign), n_ellipse, lod));
    n = normalize(mix(n, cap_n, top_cap));
    // Неперервна нормаль уздовж полілінії (`bead_smooth_turn`): усе затінення нижче — відблиск,
    // тінь, прозорість — бачить уже повернуту нормаль; геометрія й візерунки не змінюються.
    let turn = bead_smooth_turn(in.side, in.cut_a, in.cut_b, seg_t);
    n = turn_z(n, turn);
    // Здалеку (шари дрібніші за кілька пікселів) стінка на верхній огинальній — нахил
    // поверхні, а не бік валика.
    n = normalize(mix(n, turn_z(env.n, select(vec2<f32>(1.0, 0.0), turn, tilted)), (1.0 - lod) * env_w));
    // Спекулярне згладжування (Tokuyoshi–Kaplanyan): дисперсія нормалі в пікселі → шорсткість.
    let dndx = dpdx(n);
    let dndy = dpdy(n);
    let kernel = min(0.25 * (dot(dndx, dndx) + dot(dndy, dndy)), 0.18);
    // Рельєф, який LOD прибрав, теж розсіює відблиск (як карта нормалей із mip-рівнями).
    let removed = profile_angle(0.6, depth) * relief * (1.0 - lod);
    let relief_var = 0.5 * removed * removed;
    let m = materials[min(in.material.x, MAX_MATERIALS - 1u)];
    var s = default_surface(m.base.rgb, m.p0.x);
    s.metallic = m.p0.y;
    s.specular = m.p0.z;
    s.clearcoat = m.p0.w;
    s.clearcoat_roughness = m.p1.x;
    s.sheen = m.p1.y;
    // Верх і заповнення (не стінка): розтягнення вдвічі слабше — на зразках Silk згори верх
    // рівно кольоровий, а повне розтягнення ловило софтбокс на всій площі й вибілювало її.
    s.anisotropy = m.p1.z * select(0.5, 1.0, wall);
    s.emission = m.p1.w;
    // p3.a у прозорих — розсіяння σs, у непрозорих — пелюстка ключового світла (`lobe`).
    s.lobe = select(0.0, m.p3.w, m.p2.w <= 0.0);
    s.translucency = m.base.a;
    s.tangent = turn_z(fwd, turn);
    // Двоколірна нитка (Dual / Multi-Color Silk): дві половини видавлені поруч, нитка в соплі
    // не обертається, тож назовні дивиться то одна, то друга — колір залежить від азимуту
    // зовнішньої нормалі стінки в плані. Бік — неперервний уздовж полілінії й поперек валика
    // (на верху посередині лінії — суміш, як і злиті половини). Верх і заповнення здалеку
    // (лінія — кілька пікселів) — середнє половин, інакше смуги ліній давали б муар.
    if DUAL && m.p6.x >= 0.0 {
        let out_dir = turn_z(in.side, turn).xy * clamp(hit.local.y / hw, -1.0, 1.0) * select(lod, 1.0, wall);
        s.base = mix(s.base, m.p6.rgb, smoothstep(-DUAL_BLEND, DUAL_BLEND, dot(out_dir, DUAL_AXIS)));
    }

    s.roughness = sqrt(min(s.roughness * s.roughness + kernel + relief_var, 1.0));
    // Аналітичне затінення канавки: лише біля стику й пропорційно її глибині.
    let groove = 1.0 - 0.9 * depth * relief * lod * smoothstep(0.55, 1.0, abs(u)) * (1.0 - top_cap);
    let near_floor = mix(0.7, 1.0, clamp((hit.pos.z - globals.floor.z) / 4.0, 0.0, 1.0));
    s.ao = groove * near_floor * shape_ao(hit.pos, n);

    let shadow = shadow_at(hit.pos, n);
    s.shadow = shadow;
    var sparkle = vec3<f32>(0.0);
    let pattern = u32(m.p2.x + 0.5);
    let scale = m.p2.y;
    let strength = m.p2.z;
    // Стінка: точка на огинальній поверхні шарів (бічне зміщення від осі — рівно ±hw), тож
    // візерунки поверхні (блискітки, волокна, смуги) не розрізаються межами шарів — інакше
    // біля борозенки поверхня глибша, і зріз там інший. Marble — навпаки, у нитці (нижче).
    var p = hit.pos;
    if wall {
        p = hit.pos + in.side * (select(-1.0, 1.0, hit.local.y >= 0.0) * hw - hit.local.y);
    }
    // Мармур і дерево — плями в нитці: уздовж — довжина нитки, поперек — зміщення від осі
    // вбік і вгору, зерно — висота шару; кожен шар і лінія мають свій малюнок, а пляму
    // обрізає край її валика. Те саме — кінчики волокон CF / GF. Один виклик на всі три
    // візерунки: окремий у гілці волокон збільшував тиск на регістри всього шейдера валика
    // (+2–9 % кадру на 780M, і в пресетів без візерунка, і в прозорих).
    var specks = 0.0;
    if pattern == PATTERN_MARBLE || pattern == PATTERN_WOOD || pattern == PATTERN_CARBON {
        let cell = select(select(FIBER_CELL, WOOD_CELL, pattern == PATTERN_WOOD), MARBLE_CELL, pattern == PATTERN_MARBLE);
        // Волокна стирчать переважно по контуру: на верху вдвічі рідші.
        let density = m.p5.z * select(1.0, select(0.5, 1.0, wall), pattern == PATTERN_CARBON);
        specks = fiber_specks(thread_along(in, hit.pos, fwd), hit.local, thread_seed(in), cell / scale, m.p5.w, density, world_fw);
    }
    if pattern == PATTERN_MARBLE {
        // Bambu PLA Marble — однотонний матовий пластик із рідкими вкрапленнями по всій
        // площі, без прожилок. Фото зразків (30 px/мм): White — тонкі сіро-фіолетові штрихи
        // вздовж ліній (довжина / ширина ≈ 3.5–4), Red Granite — темно-сині зерна, майже
        // круглі (≈ 1.7); обидва ≈ 0.45 плями на мм², 2–3 % площі, рівновеликий діаметр
        // ≈ 0.2 мм. Видовженість і колір — від кольору філаменту (`material::marble_*`).
        s.base = mix(s.base, m.p3.rgb, specks * strength * 0.85);
    } else if pattern == PATTERN_WOOD {
        // Bambu PLA Wood (фото Rosewood, 30 px/мм): матовий, по всій поверхні — світлі
        // жовтуваті волокна деревного пилу вздовж ліній (≈ 0.4 на мм², видовжені), тон
        // трохи нерівний. Волокна — ті самі штрихи в нитці, що й у мармуру, кольору
        // `pattern_color`; тон — повільний шум від шару до шару і вздовж.
        s.base = mix(s.base, m.p3.rgb, specks * 0.8);
        let band = fbm(vec3<f32>(p.x * 0.03, p.y * 0.03, p.z * 3.0));
        let grain = vnoise(vec3<f32>(p.x * 0.6, p.y * 0.6, p.z * 0.05));
        s.base *= 1.0 + strength * ((band - 0.5) * 0.9 + (grain - 0.5) * 0.3);
    } else if pattern == PATTERN_SPARKLE {
        // Блискітки Sparkle / Galaxy (фото зразків, 30 px/мм): дрібні густі лусочки по всій
        // поверхні — ≈ 3.5 на мм², рівновеликий діаметр ≈ 0.13 мм, 6–7 % площі. Під
        // розсіяним світлом видно ВСІ: лусочка — яскравий пігмент свого кольору
        // (`pattern_color`), а нахилена до софтбокса ще й спалахує його відбиттям.
        // Розмір — `pattern_scale` (1 — 0.13 мм), густота — `pattern_density`.
        // Дрібніші за піксель лусочки плавно стають середнім тоном (частка площі) і
        // втрачають випадковий нахил: на обертанні нічого не мерехтить.
        let size = FLAKE_SIZE * scale;
        let cell_mm = size * 1.9;
        // Сітка комірок повернута відносно осей друку: інакше пласкі верх і стінки різали її
        // вздовж рядів, і лусочки лягали правильною ґраткою.
        let q = FLAKE_GRID * p / cell_mm;
        let cell = floor(q);
        let h = hash33(cell);
        let on = select(0.0, 1.0, hash31(cell + vec3<f32>(5.0, 19.0, 2.0)) < m.p5.z);
        let r = 0.5 / 1.9 * mix(0.7, 1.3, h.z);
        let r_max = 0.5 / 1.9 * 1.3;
        let center = vec3<f32>(0.5) + (h - 0.5) * (1.0 - 2.0 * r_max);
        let d = length(fract(q) - center);
        let fwq = world_fw / cell_mm;
        let edge = max(fwq, r * 0.25);
        let sharp = on * (1.0 - smoothstep(r - edge * 0.5, r + edge * 0.5, d));
        // Частка площі зрізу кулі в комірці (∫π(r² − z²)dz = 4πr³/3), r ≈ середній.
        let r_mid = 0.5 / 1.9;
        let mean = m.p5.z * 4.18879 * r_mid * r_mid * r_mid;
        let far = smoothstep(0.35, 1.1, fwq / r_mid);
        let cover = mix(sharp, mean, far);
        // Пігмент: лусочка світліша за основу й свого кольору.
        s.base = mix(s.base, m.p3.rgb * FLAKE_ALBEDO, cover * strength);
        // Відблиск лусочки: власний нахил (здалеку — нахил поверхні, тобто середнє).
        let tilt = (hash33(cell + vec3<f32>(17.0, 5.0, 3.0)) - 0.5) * 1.3 * (1.0 - far);
        let fn_ = normalize(n + tilt);
        let rf = reflect(-v, fn_);
        let glint = textureSampleLevel(spec_cube, cube_sampler, rf, FLAKE_ROUGH * SPEC_MIPS).rgb * globals.light_color.w;
        let key_align = smoothstep(0.85, 0.95, dot(rf, globals.light.xyz));
        sparkle = m.p3.rgb * glint * mix(1.0, shadow, key_align) * FLAKE_F0 * cover * strength;
        // Іскри здалеку: лусочки дрібніші за піксель злиті в тон (без мерехтіння), але на фото
        // зразка й фігурок і здалеку видно рідкі яскраві точки — лусочку, повернуту до світла,
        // яскравішу за весь піксель. Тут — одна «іскра» на комірку грубшої сітки (крок —
        // степінь двійки від розміру пікселя, `GLINT_PX`, тож у просторі валика вона нерухома
        // й не тремтить при обертанні), зі своїм нахилом: спалахує, лише коли відбиття влучає в
        // ключовий софтбокс. Точка ~1.5 px, яскравість — лусочки комірки, зібрані в неї.
        // Лише в модулі з `GLINTS = true` (photo.rs, коли в кадрі є блискітки): будь-яка
        // добавка до цієї гілки коштувала +3–4 % кадру всім пресетам (регістри на RDNA3).
        if GLINTS && far > 0.0 {
            let lvl = ceil(log2(max(world_fw * GLINT_PX / cell_mm, 1.0)));
            let cell2 = cell_mm * exp2(lvl);
            let q2 = FLAKE_GRID * p / cell2;
            let c2 = floor(q2) + vec3<f32>(lvl * 13.0, 41.0, 7.0);
            let center2 = vec3<f32>(0.5) + (hash33(c2) - 0.5) * 0.6;
            let d2 = length(fract(q2) - center2) * cell2 / max(world_fw, 1e-5);
            let tilt2 = (hash33(c2 + vec3<f32>(3.0, 17.0, 5.0)) - 0.5) * 1.3;
            let rf2 = reflect(-v, normalize(n + tilt2));
            let aim = smoothstep(0.90, 0.97, dot(rf2, globals.light.xyz)) * shadow;
            let spot = 1.0 - smoothstep(0.4, 0.9, d2);
            sparkle += m.p3.rgb * (aim * spot * far * strength * GLINT_GAIN * m.p5.z);
        }
    } else if pattern == PATTERN_CARBON {
        // Вуглець і скло (CF, GF; фото зразків FilamentColors 30 px/мм, ABS-GF Siraya): мат,
        // окремих темних волокон не видно; легка нерівність тону вздовж лінії (волокна лежать
        // уздовж руху сопла) і світлі кінчики волокон, що стирчать із поверхні, — рідкі в CF
        // (PAHT-CF, PET-CF), густа дрібна «сіль» у GF. Кінчики — ті самі штрихи в нитці, що й
        // у дерева (`fiber_specks`, видовжені вздовж лінії в `pattern_stretch` раз, густота
        // `pattern_density`), на стінці (контур) удвічі густіші, ніж на верху: на фото волокна
        // стирчать переважно по контуру. Колір — світло-сірий, `pattern_strength` — частка
        // змішування. Дрібніші за піксель — середній тон (без мерехтіння).
        let t = s.tangent;
        let q = vec3<f32>(dot(p, t) * 1.2, dot(p, cross(t, vec3<f32>(0.0, 0.0, 1.0))) * 14.0, p.z * 14.0) * scale;
        let aa = 1.0 - smoothstep(0.3, 0.9, world_fw * 14.0 * scale);
        let fib = mix(0.5, vnoise(q) * 0.65 + vnoise(q * 2.7) * 0.35, aa);
        s.base = mix(s.base * (0.88 + 0.24 * fib), max(s.base * 2.0, vec3<f32>(FIBER_GRAY)), specks * strength);
        s.roughness = clamp(s.roughness + (0.5 - fib) * 0.15, 0.05, 1.0);
    }

    var alpha = 1.0;
    if (in.material.y & FLAG_SUPPORT) != 0u && globals.view.x == 1u {
        // Приглушені підтримки: світліші, матові й напівпрозорі (alpha-to-coverage).
        s.base = mix(s.base, vec3<f32>(0.75), 0.55);
        s.roughness = 0.9;
        s.clearcoat = 0.0;
        s.anisotropy = 0.0;
        s.lobe = 0.0;
        alpha = 0.35;
    }

    // Пелюстка ключового світла (`lobe` пресета): кольорова, з пласким верхом.
    // Перламутр (Silk, metallic > 0): лусочки слюди, вирівняні потоком уздовж лінії, у тонованій смолі. Що
    // відбили лусочки — колір філаменту, яскрава смуга ключового світла поперек лінії («флоп»:
    // біля дзеркального напрямку — світлий колір, поза ним — густий); що пройшло до глибших
    // лусочок і назад — двічі крізь смолу, тож глибший і насиченіший: основа · √(основа / max).
    // Пелюстка — аналітична, без вибірки карти: софтбокс у кубічній карті малий, і на
    // вертикальній стінці відбитий промінь іде під ним — Silk без цього виглядав матовою
    // гірчичною фарбою. Рахується тут і йде в `sparkle` (вектор, що й так живе до кінця
    // шейдера): у `shade` окрема гілка чи доданок коштували +3–8 % кадру Basic на 780M
    // (регістри), навіть коли гілка не виконувалась.
    // Сатин (Basic; metallic 0): слабка пелюстка кольору пластику — відблиск на гребенях і м’яка
    // смуга на вигинах там, куди відбиття малого софтбокса з карти не дістає (вертикальні й
    // круті боки); на фото Basic відблиск кольоровий і світліший за основу в 1.5–2.5 раза,
    // ніколи не білий. Без порога F0 і без глибшого кольору; вужча поперек (`LOBE_ACROSS`).
    let catalog = globals.view.w == STAGE_CATALOG;
    if s.lobe > 0.0 || catalog {
        let metal = select(0.0, 1.0, s.metallic > 0.0);
        let l = globals.light.xyz;
        let h = normalize(l + v);
        let hn = dot(h, n);
        let inv = 1.0 / max(hn, 1e-3);
        // Плаский верх: лусочок, повернутих до світла, не більше, ніж є, — інакше плече
        // тонмапінгу вибілювало гарячу пляму. 1 / (1 + q³/8), q — tg²θh / σ²
        // (≈ 1 − e^(−6·e^(−q))).
        let sb = max(sqrt(min(m.p0.x * m.p0.x + relief_var, 1.0)) * LOBE_ACROSS + metal * PEARL_ACROSS, 0.08);
        var q = (inv * inv - 1.0) / (sb * sb);
        var halo = 0.0;
        var gain = s.specular * LOBE_GAIN * s.lobe;
        if s.anisotropy > 0.01 || catalog {
            let t = normalize(s.tangent - n * dot(n, s.tangent));
            let ta = dot(h, t) * inv;
            var sa = m.p0.x * select(PEARL_ALONG, CATALOG_PEARL_ALONG, catalog);
            // Верх і заповнення (anisotropy 0.5) — уп’ятеро слабше: рівна площина ловить пелюстку
            // вся одразу й біліла б (зразок Gold згори на фото — рівно кольоровий).
            gain *= mix(1.0, smoothstep(0.3, 1.0, s.anisotropy), metal);
            var across = sb;
            if catalog && metal == 0.0 {
                sa = CATALOG_BAND_ALONG + 0.1 * m.p0.x;
                across = 0.7;
                gain = CATALOG_BAND * (0.25 * s.specular + 1.2 * s.anisotropy);
            }
            let tb = max(inv * inv - 1.0 - ta * ta, 0.0);
            q = ta * ta / (sa * sa) + tb / (across * across);
            let ha = select(PEARL_HALO_ALONG, CATALOG_PEARL_HALO_ALONG, catalog);
            halo = metal * select(PEARL_HALO, CATALOG_PEARL_HALO, catalog) / (1.0 + ta * ta / (ha * ha) + tb / (across * across));
        }
        let cover = gain * (1.0 / (1.0 + 0.125 * q * q * q) + halo) * select(0.0, 1.0, hn > 0.0);
        let peak = max(max(s.base.r, s.base.g), max(s.base.b, 1e-4));
        var spec = s.base;
        if metal > 0.0 {
            spec = pow(s.base / peak, vec3<f32>(select(PEARL_TINT, CATALOG_PEARL_TINT, catalog))) * max(peak, METAL_F0_FLOOR);
            s.base *= select(sqrt(s.base / peak), vec3<f32>(CATALOG_PEARL_BASE * max(1.0, CATALOG_PEARL_FLOOR / peak)), catalog);
            s.metallic *= select(1.0, CATALOG_PEARL_METAL, catalog);
        } else if catalog {
            spec = sqrt(s.base);
        }
        let lit = area_nl(dot(n, l)) * shadow;
        let seen = select(lit, mix(smoothstep(-0.2, 0.3, dot(n, l)), lit, CATALOG_PEARL_SHADE), catalog);
        sparkle = spec * (cover * seen) * globals.light_color.rgb * globals.light.w;
        if catalog && metal > 0.0 {
            let own = s.base / max(max(s.base.r, s.base.g), max(s.base.b, 1e-4));
            sparkle = sparkle * CATALOG_PEARL_GAIN + s.base * sqrt(own) * (CATALOG_PEARL_FILL * (1.0 - area_nl(dot(n, l)) * shadow) * s.ao);
        }
    }

    // Світлий непрозорий PLA проти світла: тонке (одинарна стінка, ребро, кромка) світиться
    // кольором пластику, товсте — ні. Товщина стінки за нормаллю — атрибут валика з CPU
    // (`wall_depth`), вибірка карти більше не потрібна. Пелюстка — лінійна за `back`
    // (максимальна проти напрямку світла): на освітленому боці світіння нема, на боці від
    // світла воно росте до силуету проти світла, узгоджено із затіненням форми (ребра,
    // канавки читаються), а не плато на всьому боці від світла.
    let back = max(0.0, -dot(n, globals.light.xyz));
    let glow = m.p6.w * back;
    if glow > 0.0 {
        sparkle += s.base * (glow * thin_glow_through(in.wall_depth.x) / PI) * globals.light_color.rgb * globals.light.w;
    }

    var out: BeadShading;
    out.n = n;
    out.v = v;
    out.s = s;
    out.sparkle = sparkle;
    out.alpha = alpha * hit.coverage;
    out.pos = hit.pos;
    out.depth = own_depth;
    out.turn = turn;
    return out;
}

// Непрозорі валики зі справжньою глибиною: близькі поверхні (канавки між шарами, стики)
// упорядковує тест глибини, а не порядок малювання. Трасована поверхня не ближча за
// прямокутник, тож з `SHADER_EARLY_DEPTH_TEST` ранній тест працює й тут; без нього
// (DX12/Metal) закриті валики все одно відкидає попередній прохід до трасування.
struct BeadFrag {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

//@early_depth_test(less_equal)
@fragment
fn fs_bead(in: BeadOut) -> BeadFrag {
    let b = bead_shading(in, false);
    var s = b.s;
    if globals.clear.x != 0u {
        s.tint = transmit_at(b.pos);
    }
    let color = shade(b.n, b.v, s) + b.sparkle;
    var out: BeadFrag;
    out.color = vec4<f32>(tonemap(color), b.alpha);
    if globals.view.w == STAGE_CATALOG {
        out.color = vec4<f32>(white_room_bounce(out.color.rgb, b.s, b.pos.z), b.alpha);
    }
    out.depth = b.depth;
    return out;
}

// Білий виріб у білій кімнаті підсвічує сам себе: складки світлішають, а освітлена грань не
// вибілюється (фото: розкид яскравості білого PLA Matte — 9.5, без цього — 18.5). Колір іде до
// рівно освітленого; діє лише на світлі матеріали, на матові — сильніше.
const BOUNCE_LEVEL: f32 = 0.86;
const BOUNCE_LEVEL_MATTE: f32 = 0.78;
const BOUNCE_GLOSS: f32 = 0.2;
const BOUNCE_MATTE: f32 = 0.5;

fn matte_look(roughness: f32) -> f32 {
    return smoothstep(0.6, 0.95, roughness);
}

// Біля паперу світлий виріб темніє сам: там сходяться дві тіні. Частка sRGB на лінії дотику й
// висота спаду, мм.
const FOOT_SHADE: f32 = 0.12;
const FOOT_SHADE_MATTE: f32 = 0.25;
const FOOT_SHADE_MM: f32 = 3.0;

fn white_room_bounce(color: vec3<f32>, s: Surface, z: f32) -> vec3<f32> {
    let light = smoothstep(0.35, 0.7, min(s.base.r, min(s.base.g, s.base.b)));
    let matte = matte_look(s.roughness);
    let even = s.base * mix(BOUNCE_LEVEL, BOUNCE_LEVEL_MATTE, matte);
    let foot = light * mix(FOOT_SHADE, FOOT_SHADE_MATTE, matte) * exp(-max(z, 0.0) / FOOT_SHADE_MM);
    return mix(color, even, light * mix(BOUNCE_GLOSS, BOUNCE_MATTE, matte)) * pow(1.0 - foot, 2.2);
}

// ---- стіл і підлога ----

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

@vertex
fn vs_mesh(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>) -> MeshOut {
    var out: MeshOut;
    out.clip = globals.view_proj * vec4<f32>(pos, 1.0);
    out.world = pos;
    out.normal = normal;
    return out;
}

// Стіл: текстурована пластина PEI — дрібне зерно в нормалі й шорсткості.
@fragment
fn fs_bed(in: MeshOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var n = normalize(in.normal);
    if !front {
        n = -n;
    }
    let v = normalize(globals.eye.xyz - in.world);
    let grain = vnoise(in.world * 4.0);
    let grain2 = vnoise(in.world * 11.0 + 5.0);
    if n.z > 0.5 {
        n = normalize(n + vec3<f32>(grain - 0.5, grain2 - 0.5, 0.0) * 0.12);
    }
    var s = default_surface(globals.bed_color.rgb * (0.9 + 0.2 * grain2), globals.bed_color.w + (grain - 0.5) * 0.1);
    s.specular = 0.45;
    s.shadow = shadow_at(in.world, n);
    if globals.clear.x != 0u {
        s.tint = transmit_at(in.world);
    }
    s.ao = select(1.0, contact_ao(in.world), n.z > 0.5);
    return vec4<f32>(tonemap(shade(n, v, s)), 1.0);
}

// Нейтральна підлога: світло-сіра матова, з тінню й контактною тінню, далі зливається з фоном.
// Тло каталогу (`Stage::Catalog`): #F0F0F0 після перетворення в sRGB, без тонмапу.
const PAPER: vec3<f32> = vec3<f32>(0.8714);

// Тінь прозорої вази на папері: шлях крізь пластик, мм, і частка світла без кольору.
const CLEAR_PAPER_PATH: f32 = 0.7;
const CLEAR_PAPER_SHADE: f32 = 0.86;

// Тінь непрозорої вази на папері — від дна, а не від найширшого місця: під нависання світить
// папір. Форма й числа підігнані за всією площею тіні на 4 фото каталогу Bambu (PHOTO-MODE.md,
// «Тінь на папері»). Камера каталогу дивиться з −Y.
// Контур дна вази, мм (specimen.rs: кути зі зрізаними стрічками; звіряє тест).
const PAPER_FOOT: array<vec2<f32>, 8> = array<vec2<f32>, 8>(
    vec2<f32>(-10.97, 6.82), vec2<f32>(-12.57, 2.97),
    vec2<f32>(-6.82, -10.97), vec2<f32>(-2.97, -12.57),
    vec2<f32>(10.97, -6.82), vec2<f32>(12.57, -2.97),
    vec2<f32>(6.82, 10.97), vec2<f32>(2.97, 12.57),
);
// Тінь — дві складові: шов по контуру дна (спад, мм; крутість; у скільки разів довша до камери,
// бо фото зняті трохи згори, а наша камера дивиться майже вздовж паперу) і плаский клин убік.
const PAPER_CORE_MM: f32 = 7.38;
const PAPER_CORE_POWER: f32 = 2.26;
const PAPER_CORE_STRETCH: f32 = 3.3;
// За вазою шов зникає: інакше він піднімається ореолом над кутами дна.
const PAPER_BACK_MM: f32 = 16.8;
// Клин відносно шва: сила, спад ліворуч і праворуч від дна, мм (головне світло — ліворуч),
// середина й товщина вздовж погляду, мм.
const PAPER_WEDGE: f32 = 2.0;
const PAPER_WEDGE_LEFT: f32 = 3.5;
const PAPER_WEDGE_RIGHT: f32 = 5.2;
const PAPER_WEDGE_AT: f32 = 10.8;
const PAPER_WEDGE_MM: f32 = 9.8;
// Половина ширини дна впоперек погляду, мм.
const PAPER_FOOT_HALF: f32 = 11.9;
// Матовий: тінь довша вперед і трохи вужча вбік.
const PAPER_MATTE_LONG: f32 = 0.55;
const PAPER_MATTE_NARROW: f32 = 0.1;
// Частка світла, яку забирає чорний пластик на лінії дотику, і скільки з неї повертає власний
// колір пластику: глянцевий кольоровий, глянцевий білий (тіні під ним майже нема) і матовий.
const PAPER_SHADE: f32 = 0.56;
const PAPER_BOUNCE: f32 = 0.8;
const PAPER_BOUNCE_WHITE: f32 = 1.08;
const PAPER_BOUNCE_MATTE: f32 = 0.47;
// Частка кольору, що лишається в тіні далеко від дна.
const PAPER_COLOR_FAR: f32 = 0.3;

// Відстань від точки паперу до контуру дна; уздовж погляду стиснута в `stretch` разів.
fn paper_foot_distance(p: vec2<f32>, stretch: f32) -> f32 {
    var foot = PAPER_FOOT;
    let squeeze = vec2<f32>(1.0, 1.0 / stretch);
    let q = p * squeeze;
    var nearest = 1e9;
    var inside = true;
    for (var i = 0; i < 8; i++) {
        let a = foot[i] * squeeze;
        let e = foot[(i + 1) % 8] * squeeze - a;
        let r = q - a;
        nearest = min(nearest, length(r - e * clamp(dot(r, e) / dot(e, e), 0.0, 1.0)));
        // Контур опуклий, обхід проти годинникової стрілки: зовні — праворуч від ребра.
        inside = inside && e.x * r.y - e.y * r.x >= 0.0;
    }
    return select(nearest, 0.0, inside);
}

fn paper_shade(world: vec3<f32>, base: vec3<f32>, roughness: f32) -> vec3<f32> {
    let p = world.xy - globals.floor.xy;
    let matte = smoothstep(0.3, 0.9, roughness);
    let long = 1.0 + PAPER_MATTE_LONG * matte;
    let back = max(p.y, 0.0) / PAPER_BACK_MM;
    let core = exp(-pow(paper_foot_distance(p, PAPER_CORE_STRETCH * long) / PAPER_CORE_MM, PAPER_CORE_POWER) - back * back);
    let reach = select(PAPER_WEDGE_LEFT, PAPER_WEDGE_RIGHT, p.x > 0.0) * (1.0 - PAPER_MATTE_NARROW * matte);
    let side = max(abs(p.x) - PAPER_FOOT_HALF, 0.0) / reach;
    // Далі від дна клин товщає й блідне, а не тягнеться рискою.
    let thick = PAPER_WEDGE_MM * long * (1.0 + 0.3 * min(side, 3.0));
    let wedge = exp(-pow(side, 1.2) - pow(abs(-p.y - PAPER_WEDGE_AT) / thick, 2.0));
    let k = (core + PAPER_WEDGE * wedge) / (1.0 + PAPER_WEDGE);
    let white = smoothstep(0.35, 0.7, min(base.r, min(base.g, base.b)));
    let bounce = mix(mix(PAPER_BOUNCE, PAPER_BOUNCE_WHITE, white), PAPER_BOUNCE_MATTE, matte_look(roughness));
    // Колір вази відбивається на папір: під помаранчевою тінь помаранчева, під білою — ледь видна.
    let own = min(base, vec3<f32>(1.0));
    let gray = vec3<f32>(dot(own, vec3<f32>(0.2126, 0.7152, 0.0722)));
    let tint = mix(gray, own, mix(PAPER_COLOR_FAR, 1.0, smoothstep(0.0, 0.6, k)));
    return pow(1.0 - PAPER_SHADE * k * max(1.0 - bounce * tint, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// Контактна тінь прозорої вази на папері: частка неба, закрита виробом, у радіусі 14 мм. Напрямки й
// радіуси повертаються щокадру накопичення, тож кілець не видно.
fn paper_contact(world: vec3<f32>) -> f32 {
    let p = globals.occupancy * vec4<f32>(world, 1.0);
    let size = vec2<f32>(textureDimensions(occupancy_map));
    let shift = fract(globals.params2.w * 0.61803);
    var occluded = 0.0;
    for (var i = 0; i < 32; i++) {
        let r = 14.0 * sqrt((f32(i) + shift) / 32.0) + 0.3;
        let a = (f32(i) + globals.params2.w * 0.37) * 2.399963;
        let uv = p.xy + vec2<f32>(cos(a), sin(a)) * r / globals.params2.yz;
        let d = textureLoad(occupancy_map, vec2<i32>(clamp(uv, vec2<f32>(0.0), vec2<f32>(0.9999)) * size), 0);
        // Карта бачить верх виробу; нависання над папером закриває менше, ніж дотик.
        occluded += step(world.z + 1.0, globals.params.w - d * globals.params2.x) * (1.0 - r / 16.0);
    }
    return 1.0 - clamp(occluded / 14.0, 0.0, 1.0);
}

@fragment
fn fs_floor(in: MeshOut) -> @location(0) vec4<f32> {
    if globals.view.w == STAGE_CATALOG {
        if globals.clear.x != 0u {
            // Тінь прозорого — світліша й кольору пластику (фото: під червоним — рожева).
            let tint = exp(-materials[0].p4.rgb * CLEAR_PAPER_PATH) * CLEAR_PAPER_SHADE;
            return vec4<f32>(PAPER * mix(tint, vec3<f32>(1.0), paper_contact(in.world)), 1.0);
        }
        return vec4<f32>(PAPER * paper_shade(in.world, materials[0].base.rgb, materials[0].p0.x), 1.0);
    }
    let n = vec3<f32>(0.0, 0.0, 1.0);
    let v = normalize(globals.eye.xyz - in.world);
    var s = default_surface(vec3<f32>(0.30), 0.62);
    s.specular = 0.35;
    s.shadow = shadow_at(in.world, n);
    if globals.clear.x != 0u {
        s.tint = transmit_at(in.world);
    }
    s.ao = contact_ao(in.world);
    let lit = shade(n, v, s);
    let dist = length(in.world.xy - globals.floor.xy);
    let fade = smoothstep(globals.floor.w * 0.35, globals.floor.w, dist);
    let back = backdrop_view(-v) * globals.light_color.w;
    return vec4<f32>(tonemap(mix(lit, back, fade)), 1.0);
}

// ---- фон ----

struct ScreenOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

@vertex
fn vs_screen(@builtin(vertex_index) vertex: u32) -> ScreenOut {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    var out: ScreenOut;
    out.ndc = uv * 2.0 - 1.0;
    out.clip = vec4<f32>(out.ndc, 0.0, 1.0);
    return out;
}

@fragment
fn fs_background(in: ScreenOut) -> @location(0) vec4<f32> {
    if globals.view.w == STAGE_CATALOG {
        return vec4<f32>(PAPER, 1.0);
    }
    // Обернена глибина: z = 1 — ближня площина, 0.5 — далі.
    let near = globals.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let far = globals.inv_view_proj * vec4<f32>(in.ndc, 0.5, 1.0);
    let d = normalize(far.xyz / far.w - near.xyz / near.w);
    return vec4<f32>(tonemap(backdrop_view(d) * globals.light_color.w), 1.0);
}

// ---- переміщення ----

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_line(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> LineOut {
    var out: LineOut;
    out.clip = globals.view_proj * vec4<f32>(pos, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb * 0.85, 1.0);
}
