// Прозорі філаменти (пресет з `transmission` > 0). Спереду дописуються env.wgsl, bead.wgsl і
// photo.wgsl (див. photo.rs). Порядок у кадрі «Фото» з прозорими:
//   1. попередні проходи (photo.wgsl, `fs_bead_prepass`): трасована глибина найближчих
//      непрозорих і найближчих прозорих валиків на півроздільності;
//   2. `vs_thick`/`fs_thick` — товщина прозорого пластику вздовж кожного променя ока (сума
//      шляхів крізь усі прозорі валики на промені) і та сама товщина × відстань кожного
//      валика за найближчою прозорою поверхнею — адитивно в RG16F на півроздільності; за ним
//      `fs_thick_blur` розмиває товщину, кожну частину на свій радіус («матове скло»: що
//      далі за стінкою, то ширша пляма);
//   3. непрозорі валики, стіл і фон (`vs_bead_opaque`, справжня глибина); їхній
//      розв’язаний кадр зменшується в mip-рівні (photo.rs, `encode_behind`);
//   4. `fs_clear` — лише найближча прозора поверхня (за глибиною попереднього проходу; що
//      за непрозорим — відкидається так само): відбиття + світло, розсіяне в об’ємі, а те,
//      що за деталлю, — розмита копія кадру з mip-рівнів (радіус — від відстані до нього) і
//      різка частина змішуванням (dual-source: колір + множник на канал; без нього — сірий
//      множник і поправка відтінку). Товщина — середнє 2×2 текселів, не менше власного валика.
// Внутрішні периметри й заповнення додають товщини, тож просвічують темнішими й густішими
// зонами: притулені до стінки — м’якою сіткою, дальні — плямами.

@group(2) @binding(0) var thickness_map: texture_2d<f32>;

@vertex
fn vs_bead_clear(@builtin(vertex_index) vertex: u32) -> BeadOut {
    return bead_out(vertex, BEADS_CLEAR);
}

@vertex
fn vs_thick(@builtin(vertex_index) vertex: u32) -> BeadOut {
    return bead_out(vertex, BEADS_CLEAR);
}

// Прозорі валики сусідніх шарів раніше стояли стрічками на одній глибині й змішувались
// кілька разів; трасовані — один раз. Товщина × 1.12 повертає той самий тон (звірено на
// кубику PETG Translucent).
const THICK_GAIN: f32 = 1.12;
// Найбільша відстань за передньою поверхнею, що йде в середню глибину, мм: далі пляма вже
// ширша за кадр, а f16 не переповнюється.
const BEHIND_MAX_MM: f32 = 60.0;

@fragment
fn fs_thick(in: BeadOut) -> @location(0) vec4<f32> {
    // Та сама трасована капсула, що й у кольорі: лише пікселі, які вона закриває.
    let hit = bead_hit(in);
    // Кожна точка перекриття — один раз. Горбик шва майже весь у стінці (виступає на 3 %
    // півширини) і давав подвійну товщину на кожному шві; спільні заокруглені стики — див.
    // `bead_shared`. Колір вони малюють як завжди.
    if hit.coverage <= 0.0 || (in.material.y & FLAG_SEAM) != 0u || bead_shared(hit, in.a, in.b, in.dims, in.cut_b, in.joint) {
        discard;
    }
    // Гладкий профіль поперек валика (середнє 1, як у прямокутника): сусідні валики на
    // екрані перекриваються, і «коробки» давали б на півроздільності смугасту решітку.
    // `facing` — частка хорди кругового перерізу на цій відстані від осі.
    // Хорда тут — стала для валика (`in.chord`): прохід адитивний, без тесту глибини, тож
    // фрагментів дуже багато, а згладжена хорда (`smooth_chord`) видимих сходинок не
    // прибирала (світлі «ромби» давала кольорова тінь, див. `clear_shade`).
    let path = in.chord * THICK_GAIN * mix(1.0, hit.facing * 1.2732395, 0.6) * hit.coverage;
    // Відстань цього валика за найближчою прозорою поверхнею на промені (попередній прохід
    // прозорих, той самий тексель півроздільності): g-канал — шлях × відстань, тож g / r —
    // середня глибина пластику, який видно в текселі (`fs_thick_blur`).
    let size = vec2<i32>(textureDimensions(clear_prepass_depth));
    let c = clamp(vec2<i32>(in.clip.xy), vec2<i32>(0), size - 1);
    let z = textureLoad(clear_prepass_depth, c, 0);
    var behind = 0.0;
    if z > 0.0 {
        let ndc = vec2<f32>(in.clip.x / f32(size.x) * 2.0 - 1.0, 1.0 - in.clip.y / f32(size.y) * 2.0);
        let h = globals.inv_view_proj * vec4<f32>(ndc, z, 1.0);
        behind = clamp(distance(globals.eye.xyz, hit.pos) - distance(globals.eye.xyz, h.xyz / h.w), 0.0, BEHIND_MAX_MM);
    }
    return vec4<f32>(path, path * behind, 0.0, 0.0);
}

// Друкований прозорий пластик — «матове скло»: кожен валик — окрема лінза, межі
// валик–повітря між шарами й лініями заломлюють і розсіюють світло на малі кути. Предмет за
// стінкою на відстані L видно плямою радіуса ≈ k·L (k — `BLUR_SLOPE`·(1 − прозорість),
// мм на мм): притулене впритул — м’яко, але читається (фото: кришка на клавіатурі, PLA
// Translucent 1–3 мм над написом), за ~25 мм — лише пляма (зазор під кришкою, плата в
// корпусі геймпада). Для внутрішньої структури (заповнення, внутрішні й дальня стінки) —
// `fs_thick_blur`: кожен тексель розмиває свою товщину на радіус від її середньої глибини,
// для того, що за деталлю, — `behind_blur`.
const BLUR_TAPS: i32 = 12;
const BLUR_MAX_TEXELS: f32 = 48.0;
// Перша стінка (власний валик і сусідній периметр) — різко, як є. `WALL_MM` (photo.wgsl) — товщина
// стінки з двох периметрів 0.42 мм (те саме в `material::WALL_MM`): масштаб закону
// ефективного шляху (`effective_path`).
const NEAR_CHORDS: f32 = 2.0;
const BACKSCATTER: f32 = 0.6;
// Розсіяння поверхнею за типової прозорості (× 2·(1 − прозорість)), оптична товщина.
const SURFACE_HAZE: f32 = 0.12;
// Додатковий шлях контрового світла крізь деталь, мм (див. `through` у `clear_shade`).
const THROUGH_EXTRA: f32 = 1.5;

@group(2) @binding(3) var thickness_blur_map: texture_2d<f32>;
// Копія непрозорого кадру (фон, стіл, непрозорі валики) з mip-рівнями: рівень 0 —
// півроздільність. Значення — після тонмапінгу, як у цілі кадру.
@group(2) @binding(4) var behind_map: texture_2d<f32>;
const BEHIND_LOD_MAX: f32 = 6.0;
// Відстань «до фону» (за деталлю нічого немає): пляма на весь кадр.
const BEHIND_FAR_MM: f32 = 400.0;

// Вибірки — спіраль із золотим кутом, повернута на шум текселя й номер кадру накопичення:
// за кадри згладжування шум сходиться в гладке розмиття. Радіус центру — від середньої
// глибини його пластику (g / r) і відстані до найближчої прозорої поверхні; сусід входить у
// середнє, лише якщо його власна пляма сягає центру (збирання з порівнянням радіусів, як у
// глибини різкості): притулене до стінки заповнення лишається видимою м’якою сіткою, а
// дальня стінка за ним — плямою, і пляма не розмазує ближчу сітку. Вибірки поза пластиком
// (порожнеча довкола силуету) у середнє не входять.
@fragment
fn fs_thick_blur(in: ScreenOut) -> @location(0) vec4<f32> {
    let px = in.clip.xy;
    let size = vec2<f32>(textureDimensions(thickness_map));
    let c = vec2<i32>(px);
    let t0 = textureLoad(thickness_map, c, 0).rg;
    let z = textureLoad(clear_prepass_depth, c, 0);
    if t0.r <= 0.0 || z <= 0.0 {
        return vec4<f32>(t0.r, 0.0, 0.0, 0.0);
    }
    let ndc = vec2<f32>(px.x / size.x * 2.0 - 1.0, 1.0 - px.y / size.y * 2.0);
    let h = globals.inv_view_proj * vec4<f32>(ndc, z, 1.0);
    let dist = max(distance(globals.eye.xyz, h.xyz / h.w), 1.0);
    // screen.z — пікселі кадру на мм на відстані 1 мм; ціль — на півроздільності; screen.w —
    // мм плями на мм глибини.
    let slope = globals.screen.w * globals.screen.z / dist * 0.5;
    let radius = min(slope * t0.g / t0.r, BLUR_MAX_TEXELS);
    if radius < 0.75 {
        return vec4<f32>(t0.r, 0.0, 0.0, 0.0);
    }
    let noise = fract(52.9829189 * fract(dot(floor(px), vec2<f32>(0.06711056, 0.00583715))));
    let turn = (noise + globals.params2.w * 0.618034) * 6.2831853;
    var sum = t0.r;
    var weight = 1.0;
    for (var i = 0; i < BLUR_TAPS; i++) {
        let f = (f32(i) + 0.5) / f32(BLUR_TAPS);
        let a = turn + f32(i) * 2.3999632;
        let rho = sqrt(f) * radius;
        let uv = (px + vec2<f32>(cos(a), sin(a)) * rho) / size;
        let t = textureSampleLevel(thickness_map, cube_sampler, uv, 0.0).rg;
        let reach = slope * t.g / max(t.r, 1e-4);
        let w = clamp(t.r * 4.0, 0.0, 1.0) * clamp(reach - rho + 1.0, 0.0, 1.0);
        sum += t.r * w;
        weight += w;
    }
    return vec4<f32>(sum / weight, 0.0, 0.0, 0.0);
}

// Відстань (мм) від точки прозорої поверхні `p` уздовж променя ока `rd` до того, що за
// деталлю: найближчий непрозорий валик (попередній прохід, тексель `c`) або площина столу
// чи підлоги; інакше — фон студії, далеко.
fn behind_distance(p: vec3<f32>, rd: vec3<f32>, c: vec2<i32>) -> f32 {
    var l = BEHIND_FAR_MM;
    let size = vec2<f32>(textureDimensions(prepass_depth));
    let z = textureLoad(prepass_depth, c, 0);
    if z > 0.0 {
        let ndc = vec2<f32>((f32(c.x) + 0.5) / size.x * 2.0 - 1.0, 1.0 - (f32(c.y) + 0.5) / size.y * 2.0);
        let h = globals.inv_view_proj * vec4<f32>(ndc, z, 1.0);
        let t = dot(h.xyz / h.w - p, rd);
        if t > 0.0 {
            l = t;
        }
    }
    if rd.z < -1e-4 {
        l = min(l, max((globals.floor.z - p.z) / rd.z, 0.0));
    }
    return l;
}

// Те, що за прозорим, розмите (`fs_behind`, екранний прохід на півроздільності між
// непрозорим і прозорим проходами): rgb — копія непрозорого кадру з mip-рівнів, розмита на
// пляму радіуса k·L (L — відстань від найближчої прозорої поверхні до того, що за нею, k —
// від прозорості першого прозорого слота), a — частка різкого зображення (пляма до ~1
// пікселя — різко, змішуванням у `fs_clear`). Окремим проходом, а не у `fs_clear`: гілка з
// вибірками mip-рівнів збільшувала регістри важкого шейдера прозорих, і кадр орбіти
// дорожчав на ~1 мс на 780M навіть там, де гілка не виконувалась.
@group(2) @binding(5) var behind_blur_map: texture_2d<f32>;

@fragment
fn fs_behind(in: ScreenOut) -> @location(0) vec4<f32> {
    let px = in.clip.xy;
    let size = vec2<f32>(textureDimensions(clear_prepass_depth));
    let c = vec2<i32>(px);
    let uv = px / size;
    let z = textureLoad(clear_prepass_depth, c, 0);
    if z <= 0.0 || globals.screen.w <= 0.0 {
        return vec4<f32>(textureSampleLevel(behind_map, cube_sampler, uv, 0.0).rgb, 1.0);
    }
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let h = globals.inv_view_proj * vec4<f32>(ndc, z, 1.0);
    let p = h.xyz / h.w;
    let dist = max(distance(globals.eye.xyz, p), 1.0);
    let rd = (p - globals.eye.xyz) / dist;
    // screen.w — мм плями на мм відстані, screen.z — пікселі кадру на мм на відстані 1 мм.
    let r = globals.screen.w * behind_distance(p, rd, c) * globals.screen.z / dist;
    // Mip-рівні: рівень 0 — півроздільність, тексель ×2 на рівень. Дві вибірки навпроти
    // одна одної на третині радіуса з рівня, де тексель — близько половини радіуса,
    // повернуті на шум текселя й номер кадру накопичення: за кадри згладжування — рівна
    // пляма без квадратів mip-рівнів.
    let lod = clamp(log2(max(r, 1.0)) - 1.5, 0.0, BEHIND_LOD_MAX);
    let noise = fract(52.9829189 * fract(dot(floor(px), vec2<f32>(0.06711056, 0.00583715))));
    let a = (noise + globals.params2.w * 0.618034) * 6.2831853;
    let o = vec2<f32>(cos(a), sin(a)) * (r * 0.35) * globals.screen.xy;
    let blurred = 0.5 * (textureSampleLevel(behind_map, cube_sampler, uv + o, lod).rgb
        + textureSampleLevel(behind_map, cube_sampler, uv - o, lod).rgb);
    return vec4<f32>(blurred, clamp(1.25 - r * 0.5, 0.0, 1.0));
}

// Шлях крізь валик (`bead_chord`) з неперервним уздовж полілінії боком — для нижньої межі
// товщини найближчого валика в `clear_shade`: зі сталим боком сегмента вона під ковзним
// кутом стрибала б на стиках.
fn smooth_chord(in: BeadOut, turn: vec2<f32>, rd: vec3<f32>) -> f32 {
    return bead_chord(rd, turn_z(in.side, turn), in.up, in.dims.x, in.dims.z, length(in.b - in.a));
}

// Знімок каталогу (`Stage::Catalog`): вмикається заміною рядка (photo.rs), тож «Фото» на
// Preview не змінюється й не дорожчає. Числа — за фото тієї самої вази з Bambu PETG / PLA
// Translucent (docs/PHOTO-MODE.md, «Прозорі в каталозі»).
const CATALOG_CLEAR: bool = false;
// Дві стінки вази (передня й дальня) прямо й під ковзним кутом, мм: на фото центр блідий, а до
// силуету й ребер колір густішає.
const VASE_PATH: f32 = 2.0;
const VASE_EDGE: f32 = 1.1;
// Тонка густа лінія на самому силуеті й на ребрах стрічок.
const VASE_RIM: f32 = 3.0;
// Частка справжньої (трасованої) товщини: дальні стрічки лише вгадуються.
const VASE_TRACED: f32 = 0.55;
// Кожен шар — лінза: трохи інакше відхиляє світло, і лінії шарів видно на просвіт. Розмах
// яскравості, висота шару й довжина лінії (рад довкола осі вази) — як у `specimen::wobble`.
const VASE_LINES: f32 = 0.055;
const VASE_LAYER: f32 = 0.2;
const VASE_LINE_ARC: f32 = 0.16;

// Світло збирається в плямі навпроти софтбокса: додаток до просвіту, центр і різкість плями.
const VASE_GLOW: f32 = 0.30;
const VASE_GLOW_DIR: vec3<f32> = vec3<f32>(0.05, -0.985, -0.165);
const VASE_GLOW_SHARP: f32 = 9.0;
// Відблиск поверхні: сила й частка кольору пластику під ковзним кутом.
const VASE_GLOSS: f32 = 2.2;

// Сталий шум лінії: окремий для кожного шару, плавний уздовж нього, −1…1.
fn layer_line(p: vec3<f32>) -> f32 {
    let layer = floor(p.z / VASE_LAYER);
    let x = atan2(p.y, p.x) / VASE_LINE_ARC;
    let i = floor(x);
    let f = smoothstep(0.0, 1.0, x - i);
    let h = fract(sin(vec2<f32>(i, i + 1.0) * 12.9898 + layer * 78.233) * 43758.547);
    return mix(h.x, h.y, f) * 2.0 - 1.0;
}

// Нерівність шарів: сусідні лінії справжнього друку зсунуті одна щодо одної на соті частки
// міліметра, тож кожна нахилена трохи інакше й відбиває світло уривками. На фото бенчі з Bambu
// PETG Translucent і LBL CoPET це білі рисочки 0.5–2 мм уздовж шарів, а не суцільна пляма.
// Найбільший нахил (тангенс), довжина уривка (мм), опуклість лінії й шорсткість за нахилом.
const TILT_SPREAD: f32 = 0.6;
const TILT_NODE: f32 = 0.8;
const LINE_ROUND: f32 = 0.12;
const LINE_ROUGH: f32 = 0.4;
// Скільки тону тіла додає чи забирає нахил.
const LINE_TONE: f32 = 0.4;
// Розсіяне світло проходить пластик двічі (до межі валика й назад; менше за 2 — частина йде
// навскіс коротше) і завжди крізь поверхневий шар, мм.
const VEIL_PATH: f32 = 1.8;
const VEIL_SKIN: f32 = 0.45;

// Нахил лінії в точці (тангенс): сталий для місця на нитці, свій у кожному шарі.
fn layer_tilt(in: BeadOut) -> f32 {
    // Шар дрібніший за ~1.5 пікселя не показати без мерехтіння: здалеку нахили зникають
    // (screen.z — пікселів на мм на відстані 1 мм, clip.w — обернена глибина).
    let visible = smoothstep(1.0, 2.8, 2.0 * in.dims.z * globals.screen.z * in.clip.w);
    let x = thread_along(in, in.world, normalize(in.b - in.a + vec3<f32>(1e-6, 0.0, 0.0))) / TILT_NODE;
    let i = floor(x);
    // Хеш без синуса: дешевий, а для сотень шарів і уривків візерунка не видно.
    var h = fract(vec2<f32>(i, i + 1.0) * 0.1031 + fract(floor(in.a.z * 37.0 + 0.5) * 0.11369));
    h *= h + 33.33;
    h = fract(h * (h + h));
    let line = mix(h.x, h.y, smoothstep(0.0, 1.0, x - i)) * 2.0 - 1.0;
    let across = clamp((in.world.z - in.a.z) / in.dims.z, -1.0, 1.0);
    return visible * (TILT_SPREAD * line * line * line + LINE_ROUND * across);
}

struct ClearShaded {
    // Власне світло поверхні (відбиття, розсіяння), до тонмапінгу.
    color: vec3<f32>,
    // Розмита частина того, що за деталлю (з копії кадру, тобто вже після тонмапінгу).
    behind: vec3<f32>,
    // Частка того, що за деталлю, яка проходить крізь неї різкою (на канал).
    transmit: vec3<f32>,
    v: vec3<f32>,
    // Трасована глибина (`frag_depth`): між прозорими лишається найближчий.
    depth: f32,
}

fn clear_shade(in: BeadOut) -> ClearShaded {
    // Одне число й до `bead_shading`: кінці нитки (in.a, in.b), що живуть крізь трасування
    // валика, коштували 8 регістрів і дві паралельні групи з 14 (RDNA3).
    var tilt = 0.0;
    if !CATALOG_CLEAR && (in.material.y & FLAG_WALL) != 0u {
        tilt = layer_tilt(in);
    }
    let b = bead_shading(in, true);
    let m = materials[min(in.material.x, MAX_MATERIALS - 1u)];
    let sigma_a = m.p4.rgb;
    // Каламуть росте, коли прозорість падає: 0 — молочне, 1 — без розсіяння (скло).
    let murk = 2.0 * (1.0 - clamp(m.p5.x, 0.0, 1.0));
    let sigma_s = m.p3.w * murk;
    let transmission = m.p2.w;
    // Товщина вздовж променя: усі прозорі валики позаду пікселя разом із цим.
    // Ціль товщини — на півроздільності: середнє 2×2 сусідніх текселів гасить решітку від
    // дрібних валиків, а на силуеті (де середнє змішане з порожнечею) товщина не менша за
    // шлях крізь сам цей валик.
    let uv = in.clip.xy * globals.screen.xy;
    let quad = textureGather(0, thickness_map, cube_sampler, uv);
    let own = smooth_chord(in, b.turn, -b.v);
    let sharp = max(max(dot(quad, vec4<f32>(0.25)), own), 0.05);
    // Перша стінка (власний валик і сусідній периметр) — різко, як є: силует і товщина на
    // краях. Решта товщини — розмита (кожна частина на свій радіус): d = max(розмита, перша
    // стінка).
    let near = min(sharp, max(own * NEAR_CHORDS, WALL_MM));
    var d = sharp;
    if globals.screen.w > 0.0 {
        d = max(textureSampleLevel(thickness_blur_map, cube_sampler, uv, 0.0).r, near);
    }
    let nv = clamp(dot(b.n, b.v), 1e-4, 1.0);
    if CATALOG_CLEAR {
        let vase = VASE_PATH * (1.0 + VASE_EDGE * pow(1.0 - nv, 1.5) + VASE_RIM * pow(1.0 - nv, 7.0));
        d = max(mix(vase, d, VASE_TRACED), vase * 0.9);
    }
    // Колір густішає з товщиною непропорційно: одна стінка майже безбарвна, чотири — колір
    // профілю, товща — насичений (`effective_path`).
    let dk = effective_path(d);
    // Оптична товщина розсіяння: поверхня й перша стінка (лінії зовнішнього шару, межі її
    // валиків) — стала, і межі валиків за нею — пропорційно товщині за першою стінкою. Тож
    // суцільна пластина лише трохи молочніша за тонку (напис крізь PLA Translucent 1 / 2 /
    // 3 мм — 0.47 / 0.49 / 0.39 контрасту від прямого), а стінка заповнення, видна з ребра,
    // — світліша смуга навіть у безбарвного пластику (фото зразків Clear PC, PETG).
    let tau = SURFACE_HAZE * murk + sigma_s * max(d - near, 0.0);

    var s = b.s;
    // Кольорова тінь — з точки, зсунутої вздовж (згладженої) нормалі на 1.5 півширини, як
    // зсув у `shadow_at`: карта пропускання бачить ті самі прямі сегменти з боку світла, і без
    // зсуву точка поверхні опинялась то перед, то за найближчою глибиною свого ж валика —
    // світлі «ромби» на кожному сегменті з різкими краями.
    s.tint = transmit_at(b.pos + b.n * (in.dims.x * 1.5));
    var n = b.n;
    if !CATALOG_CLEAR {
        n = normalize(n + vec3<f32>(0.0, 0.0, tilt));
        s.ao *= 1.0 + LINE_TONE * tilt;
        // Поверхня лінії сама нерівна: з гладкою кожен уривок був би білою рискою, як сніг.
        s.roughness = min(s.roughness + LINE_ROUGH * abs(tilt), 1.0);
    }
    // Відбиття (пряме й оточення, лак) — той самий BSDF без дифузу.
    var mirror = s;
    mirror.base = vec3<f32>(0.0);
    mirror.sheen = 0.0;
    mirror.translucency = 0.0;
    mirror.emission = 0.0;
    var reflection = shade(n, b.v, mirror);
    if CATALOG_CLEAR {
        // Під ковзним кутом кімната відбивалась сірим поверх густого кольору.
        reflection *= VASE_GLOSS * smoothstep(0.15, 0.95, nv) * mix(exp(-sigma_a * dk), vec3<f32>(1.0), nv);
    }
    // Що пройшло крізь межу (решта — відбилось).
    var enter = (1.0 - f_schlick1(0.08 * s.specular, nv)) * (1.0 - f_schlick1(0.04, nv) * s.clearcoat);
    if CATALOG_CLEAR {
        // Відбиття кімнати ослаблене (`CATALOG_GLARE`), тож і забирає менше: інакше під
        // стрічками лягала сіра смуга замість густішого кольору.
        enter = (1.0 - (1.0 - enter) * CATALOG_GLARE) * (1.0 + VASE_LINES * layer_line(b.pos))
            * (0.94 + VASE_GLOW * pow(clamp(dot(b.n, VASE_GLOW_DIR), 0.0, 1.0), VASE_GLOW_SHARP));
    }

    // Освітлення всередині: оточення з обох боків (світло заходить і крізь дальню стінку) і
    // ключове світло без різкого термінатора.
    let l = globals.light.xyz;
    let irr = 0.5 * (textureSampleLevel(irr_cube, cube_sampler, n, 0.0).rgb
        + textureSampleLevel(irr_cube, cube_sampler, -n, 0.0).rgb);
    let key = globals.light_color.rgb * globals.light.w * s.shadow * s.tint;
    let inside = irr * globals.light_color.w * s.ao + key * (0.3 + 0.7 * clamp(dot(n, l) * 0.5 + 0.5, 0.0, 1.0)) / PI
        + globals.light_color.rgb * cam_fill(n, b.v) * s.ao;
    // Розсіяне в об’ємі світло (каламуть, 1 − e^(−σs·d)). До ока повертається приблизно половина розсіяного
    // (решта йде вперед, крізь деталь): з 1.2, як у білої дифузної поверхні, вуаль на
    // пластині 1 мм була ~50 % білого (на фото PLA Translucent над написом — ~16 %), а
    // циліндр із 4 стінками — блідим замість каталожного кольору.
    // Світло повертається з кожної глибини, пройшовши лише свій шлях: сума за глибиною —
    // τ · (1 − e^(−x)) / x, де x = τ + a. Тонке лишається прозорим, а товсте не чорніє, як скло, а
    // стає молочним свого кольору (фото бенчі: борт Light Blue — (132, 152, 197), був (17, 70, 181)).
    // Раніше все розсіяне фарбувалось повною товщиною. (1 − e^(−x)) / x і поглинання поверхневого
    // шару e^(−y) — дробами, без експонент (похибка до 9 % на x < 10 і до 12 % на y < 2).
    var veil: vec3<f32>;
    if CATALOG_CLEAR {
        veil = exp(-sigma_a * dk) * (1.0 - exp(-tau));
    } else {
        let x = tau + sigma_a * dk * VEIL_PATH;
        let y = sigma_a * VEIL_SKIN;
        veil = tau / ((1.0 + x * (0.5 + 0.05 * x)) * (1.0 + y * (1.0 + y * (0.5 + 0.2 * y))));
    }
    let scattered = inside * veil * BACKSCATTER;
    // Контрове світло крізь деталь до ока (ключове світло позаду): розсіяння на межах
    // валиків розширює пелюстку, тонке світиться яскравіше.
    let back = clamp(dot(b.v, -l), 0.0, 1.0);
    // Шлях — на THROUGH_EXTRA довший за товщину: розсіяне вперед світло блукає в стінці, а не
    // йде навпростець. Без цього одна бліда стінка проти світла пропускала ключове світло майже
    // без поглинання й світилась білим (ваза в режимі вази: 25 % пікселів > 200 у всіх каналах);
    // на фото тонке проти світла світиться кольором філаменту.
    let through = key * exp(-sigma_a * effective_path(d + THROUGH_EXTRA)) * (pow(back, 6.0) * 0.6 + back * back * 0.25);
    // Непрозора частка — звичайний дифуз кольором пластику.
    let diffuse = inside * s.base;

    // Те, що за деталлю (фон, стіл, інші предмети), проходить крізь неї з поглинанням і
    // розмите на пляму, що росте з відстанню до нього (`fs_behind`): різка частка —
    // змішуванням, решта — з розмитої копії кадру.
    let through_all = enter * transmission * exp(-sigma_a * dk - tau);
    let behind = textureSampleLevel(behind_blur_map, cube_sampler, uv, 0.0);
    let image = behind.a;
    let blurred = behind.rgb;

    var out: ClearShaded;
    out.color = reflection + enter * (transmission * (scattered + through) + (1.0 - transmission) * diffuse);
    out.behind = through_all * (1.0 - image) * blurred;
    out.transmit = through_all * image;
    if (in.material.y & FLAG_SUPPORT) != 0u && globals.view.x == 1u {
        // Приглушені підтримки: світліші й прозоріші.
        out.color = mix(out.color, vec3<f32>(0.6) * globals.light_color.w, 0.4) * b.alpha;
        out.behind *= b.alpha;
        out.transmit = mix(vec3<f32>(1.0), out.transmit, b.alpha);
    }
    if (in.material.y & FLAG_SEAM) != 0u {
        // Горбик шва виступає зі стінки лише на 3 % півширини: у допуску «найближчого» тут
        // малювалась і стінка під ним, колір додавався двічі — уздовж шва йшла насичена
        // смуга. Тіло (розсіяння, пропускання) дає стінка, горбик — лише відбиття (наплив
        // видно у відблисках). Його глибина відсунута на пів півширини назад, щоб стінку,
        // намальовану після нього, не відкидав запис глибини (сірі риски замість стінки);
        // у попередньому проході прозорих горбика немає (`vs_bead_clear_prepass`).
        out.color = reflection;
        out.behind = vec3<f32>(0.0);
        out.transmit = vec3<f32>(1.0);
        out.v = b.v;
        out.depth = bead_depth(globals.view_proj, b.pos - b.v * (in.dims.x * 0.5));
        return out;
    }
    out.v = b.v;
    out.depth = b.depth;
    return out;
}

struct ClearAlphaOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

// Без dual-source blending: сірий множник (альфа) і поправка відтінку за розмитою копією
// кадру позаду.
//@early_depth_test(less_equal)
@fragment
fn fs_clear_alpha(in: BeadOut) -> ClearAlphaOut {
    let c = clear_shade(in);
    let gray = (c.transmit.r + c.transmit.g + c.transmit.b) / 3.0;
    let behind = textureSampleLevel(behind_blur_map, cube_sampler, in.clip.xy * globals.screen.xy, 0.0).rgb;
    var out: ClearAlphaOut;
    out.color = vec4<f32>(tonemap(c.color) + c.behind + (c.transmit - gray) * behind, 1.0 - gray);
    out.depth = c.depth;
    return out;
}
