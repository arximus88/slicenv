//! Матеріали режиму «Фото»: таблиця пресетів із TOML (`assets/photo-materials.toml`) і
//! вибір пресету за типом і назвою філаменту. Чисті функції — без GPU.

use anyhow::{Context as _, Result};
use serde::Deserialize;

/// Вбудована таблиця пресетів.
pub const BUILTIN_TOML: &str = include_str!("../../assets/photo-materials.toml");

/// Процедурний візерунок поверхні (шум у шейдері, без текстур).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pattern {
    #[default]
    None,
    Marble,
    Sparkle,
    Carbon,
    Wood,
}

impl Pattern {
    /// Номер для шейдера (`photo.wgsl`, `PATTERN_*`).
    pub fn id(self) -> u32 {
        self as u32
    }
}

/// Пресет із TOML. Відсутні числа — нулі, крім `roughness` (0.5) і `specular` (0.5).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub id: String,
    /// Назва для інтерфейсу (українською; переклад — через `tr()` у застосунку).
    pub label: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default = "half")]
    pub roughness: f32,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "half")]
    pub specular: f32,
    #[serde(default)]
    pub clearcoat: f32,
    #[serde(default = "tenth")]
    pub clearcoat_roughness: f32,
    #[serde(default)]
    pub sheen: f32,
    #[serde(default)]
    pub anisotropy: f32,
    #[serde(default)]
    pub translucency: f32,
    /// Частка світла, що проходить крізь пластик: > 0 — прозорий прохід (поглинання за
    /// товщиною, просвічування внутрішніх стінок, кольорова тінь).
    #[serde(default)]
    pub transmission: f32,
    /// Каламутність прозорого (розсіяння в об’ємі): 0 — скло.
    #[serde(default)]
    pub haze: f32,
    /// Шлях світла (мм), на якому пластик має колір профілю (див. [`absorption`]).
    #[serde(default = "absorption_distance")]
    pub absorption_distance: f32,
    /// Прозорість друку: частка світла, що проходить крізь стінку без розсіювання на межах
    /// валиків (чітке зображення). 1 — скло, менше — «матове скло»: те, що за стінкою,
    /// розмите й бліде.
    #[serde(default = "clarity")]
    pub clarity: f32,
    #[serde(default)]
    pub emission: f32,
    #[serde(default)]
    pub pattern: Pattern,
    #[serde(default = "one")]
    pub pattern_scale: f32,
    #[serde(default)]
    pub pattern_strength: f32,
    #[serde(default, deserialize_with = "hex_opt")]
    pub pattern_color: Option<[f32; 3]>,
    #[serde(default, deserialize_with = "hex_opt")]
    pub tint: Option<[f32; 3]>,
    #[serde(default)]
    pub tint_amount: f32,
    /// Глибина канавок між валиками відносно типової (1): Silk — «пухкі» округлі валики.
    #[serde(default = "one")]
    pub relief: f32,
    /// Густота візерунка (частка комірок із блискіткою чи вкрапленням), 0…1.
    #[serde(default = "half")]
    pub pattern_density: f32,
    /// Видовженість плям уздовж лінії (довжина / ширина, 1…8). Не задано — для мармуру від
    /// кольору ([`marble_stretch`]), для решти 1.
    #[serde(default)]
    pub pattern_stretch: Option<f32>,
    /// Пелюстка ключового світла кольору філаменту (`bead_shading` у photo.wgsl): Basic —
    /// слабка сатинова смуга, з `metallic` > 0 (Silk) — перламутр: широка, витягнута вздовж
    /// лінії, і глибший насичений колір поза нею. 0 — немає.
    #[serde(default)]
    pub lobe: f32,
    /// Світіння тонкого проти світла (світлий непрозорий PLA): частка ключового світла, що
    /// проходить крізь одинарну стінку чи кромку й виходить з боку камери. Множиться на
    /// квадрат світлоти кольору ([`thin_glow`]): білий і пастельні світяться, темні — ні.
    /// Товщина стінки — атрибут валика з CPU (`wall_depth` у photo.wgsl). 0 — немає.
    #[serde(default)]
    pub thin_glow: f32,
    /// Пресет знає другий колір нитки (двоколірний Silk, Dual / Multi-Color): панель показує
    /// «Другий колір», `filament_multi_colour` профілю підхоплюється.
    #[serde(default)]
    pub dual_color: bool,
}

fn half() -> f32 {
    0.5
}
fn tenth() -> f32 {
    0.1
}
fn one() -> f32 {
    1.0
}
fn absorption_distance() -> f32 {
    ABSORPTION_DISTANCE
}
fn clarity() -> f32 {
    CLARITY
}

/// Типовий шлях світла крізь прозорий пластик (мм), на якому він має колір профілю: чотири
/// стінки з обох боків порожнього циліндра (8 ліній ≈ 3.4 мм). Так зняті каталожні кольори
/// Bambu: на графіку «Wall Loops» PLA Translucent (`material-refs/pla/img/pla-translucent-mo04.jpg`)
/// циліндр із 4 стінками має рівно каталожний hex (Blue `#0047BB` — `#1240D1`, Ice Blue
/// `#B8CDE9` — `#B7CEE2`, Orange `#F74E02` — `#F64901`).
pub const ABSORPTION_DISTANCE: f32 = 3.4;
/// Товщина однієї стінки (два периметри по 0.42 мм), мм: масштаб закону [`effective_path`].
pub const WALL_MM: f32 = 0.85;
/// Типова прозорість друку (див. [`Preset::clarity`]): FDM-друк напівпрозорим PETG чи PLA —
/// матове скло: те, що притулене до стінки, видно м’яко (контраст ≈ 0.45 від прямого, як на
/// фото кришки на клавіатурі й пластин PLA Translucent 1–3 мм), за 25 мм — лише пляма.
pub const CLARITY: f32 = 0.35;

/// Ефективний поглинальний шлях (мм) для шляху `d` крізь друкований прозорий пластик:
/// `d² / (d + WALL_MM)`. Тонке — непропорційно світліше: на фото зразка FilamentColors PETG
/// Translucent Light Blue оптична густина червоного кишень 0.6 / 1.0 / 1.6 мм (шлях удвічі
/// довший — світло вертається від паперу) — 0.84 / 2.1 / 3.6, тобто σ = 1.2 / 1.5 / 1.4 на
/// мм ефективного шляху проти 0.7 / 1.05 / 1.1 на мм звичайного; на графіку «Wall Loops»
/// одна стінка має 0.12 густини чотирьох (цей закон — 0.16, лінійний — 0.25). Товсте —
/// майже лінійно (d − 0.85 мм). Причина — розсіювання на межах валиків: у тонкій стінці
/// світло, що вийшло до ока, пройшло коротшим шляхом.
pub fn effective_path(d: f32) -> f32 {
    let d = d.max(0.0);
    d * d / (d + WALL_MM)
}

/// Як каталожний колір філаменту (`filament_colour`) стає кольором надрукованого непрозорого
/// пластику — дифузним альбедо для шейдера. Каталожні `#000000` і `#FFFFFF` — ідеалізовані:
/// на фото й у вимірах друкований чорний — темно-сірий, білий — не чисто білий
/// (`dist/prototypes/material-refs/colors/SEEN.md`, `REPORT.md`, розділ 4). Насичені кольори
/// на фото не бліднуть, тож правило не чіпає хроматичну частину, лише краї світлоти.
///
/// Числа — лінійне альбедо (Y), без відблиску: колориметр (SCI) міряє разом із дзеркальною
/// часткою ~0.04, а шейдер малює відблиск окремо.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorRule {
    /// Найтемніше альбедо каналу: каталожний чорний стає таким сірим.
    pub black: f32,
    /// Найсвітліше альбедо білого: якщо всі канали світліші (майже білий), колір темнішає
    /// рівно, відтінок той самий.
    pub white: f32,
    /// Наскільки насиченість гасить підлогу чорного (0 — не гасить; 1 — підлога × (1 −
    /// насиченість)): у CF і GF чорний — світлий графіт, і та сама підлога на темних
    /// насичених кольорах (PETG-CF Violet `#583061`) «припилювала» б їх.
    pub keep_chroma: f32,
}

/// Правило кольору для сімейства (id пресету з `photo-materials.toml`). Сюди додаються
/// правила інших сімейств (CF — графіт і менша насиченість, Silk — світліший чорний тощо);
/// прозорі мають свою модель кольору ([`absorption`]).
///
/// - `basic` (і решта, поки немає свого правила): Basic Black на фото ≈ sRGB 25–37 при
///   білому папері ≥ 250 — разом із відблиском; підібрано на стенді (зразок згори в
///   освітленні «Фото»: медіана ≈ 46 — там і відбиття стельової панелі, куля ≈ 26) →
///   альбедо 0.009. Білий Jade White L* 92.6 (SCI) → ≈ 0.80 без відблиску.
/// - `matte`: Matte Charcoal світліший за Basic Black у тому самому світлі в 1.5 раза (sRGB
///   49–53 проти 25–37) → 0.027: у альбедо різниця більша (×1.8 у sRGB), бо поверх Basic
///   лежить ще й його відбиття. Ivory White L* 92.9 → 0.82.
/// - `petg`: PETG HF Black на фото темніший за PLA Basic Black (sRGB ≈ 28 проти 33 у тому
///   самому світлі FilamentColors), хоча блищить сильніше: відблиск кладе на верх зразка
///   більше відбиття панелі, тож альбедо нижче — 0.004 (зразок згори на стенді ≈ 53 проти 46
///   у Basic). Білий — як у Basic.
/// - `tpu`: TPU 95A HF Black на фото ≈ 29–39, як Basic Black, — правило Basic.
/// - `cf`: чорний CF — графіт: зразки в тому самому світлі FilamentColors 29–64 (PETG-CF 29,
///   PLA-CF 35, PET-CF 61, PAHT-CF 64) проти Basic Black 25 і Matte Charcoal 52 → 0.027, межа
///   Matte (з 0.02 грань куба від світла була втричі темніша за грань до світла, на фото
///   чорних CF-деталей — 2.2–2.4; решту дає полиск волокон, `sheen` пресету). Підлогу гасить
///   насиченість (`keep_chroma`): кольоровий CF на фото насичений (PETG-CF Violet, PLA-CF
///   Burgundy).
/// - `gf`: вугільний (ABS-GF Siraya), не темніший за CF → теж 0.027, так само без
///   «припилення» кольорів.
/// - `pa`: нейлон восковий — білий 0.55: світло заходить у пластик, освітлена сторона
///   натурального не «паперова» (частка білих пікселів стенда 0.46 → 0.13).
/// - `translucent`: тотожне — колір прозорого задає пропускання ([`absorption`]).
///
/// Насичені кольори правило не приглушує в жодному сімействі: підлога спадає як
/// (1 − найбільший канал)².
///
/// Числа чорного залежать від експозиції студії: з яскравішим ключовим світлом (docs/
/// PHOTO-MODE.md, «Освітлення») колишні 0.02 / 0.045 давали чорний зразок 60 замість 25–37.
pub fn color_rule(preset: &str) -> ColorRule {
    match preset {
        "translucent" => ColorRule::IDENTITY,
        "matte" => ColorRule { black: 0.027, white: 0.82, keep_chroma: 0.0 },
        "petg" => ColorRule { black: 0.004, white: 0.80, keep_chroma: 0.0 },
        "cf" => ColorRule { black: 0.027, white: 0.80, keep_chroma: 1.0 },
        "gf" => ColorRule { black: 0.027, white: 0.80, keep_chroma: 1.0 },
        "pa" => ColorRule { black: 0.009, white: 0.55, keep_chroma: 0.0 },
        _ => ColorRule { black: 0.009, white: 0.80, keep_chroma: 0.0 },
    }
}

impl ColorRule {
    /// Без змін: прозорий колір — пропускання шляху (`absorption`), його правило не чіпає.
    pub const IDENTITY: ColorRule = ColorRule { black: 0.0, white: 1.0, keep_chroma: 0.0 };
}

/// Колір надрукованого пластику (sRGB) з каталожного `color` (sRGB) за правилом `rule`:
/// кожен канал піднімається з нуля на «підлогу» (лінійно, решта шкали стискається
/// пропорційно), і якщо найменший канал — «білизна» кольору — світліший за `rule.white`,
/// увесь колір рівно темнішає до неї. Підлога — `rule.black` для чорного й темних кольорів
/// і спадає як (1 − найбільший канал)² для світлих і насичених: чорний не діра, а червоний
/// `#C12E1F` чи синій `#0A2989` не сіріють (на фото виробів вони яскраві й густі; підлога
/// 0.02 на всіх каналах удвічі піднімала зелений канал червоного). Пастельні й сірі не
/// змінюються, доки не підходять до білого.
pub fn printed_color(color: [f32; 3], rule: ColorRule) -> [f32; 3] {
    let lin = color.map(|c| srgb_to_linear(c.clamp(0.0, 1.0)));
    let max = lin.iter().copied().fold(0.0, f32::max);
    let min = lin.iter().copied().fold(1.0, f32::min);
    let chroma = if max > 0.0 { (max - min) / max } else { 0.0 };
    let lift = rule.black * (1.0 - max) * (1.0 - max) * (1.0 - rule.keep_chroma * chroma);
    let lin = lin.map(|c| lift + c * (1.0 - lift));
    let whiteness = lin.iter().copied().fold(f32::INFINITY, f32::min);
    let k = if whiteness > rule.white { rule.white / whiteness } else { 1.0 };
    lin.map(|c| linear_to_srgb(c * k))
}

/// Відомі хибні каталожні hex, які приходять у `filament_colour` профілю: замінюються кольором
/// з фото, лише за точним збігом (± 1 рівень) і лише для свого пресету.
///
/// - Silk Copper `#5E4B3C` (каталог Bambu, PLA Silk): на фото зразка й моделей — мідно-
///   помаранчевий (світло `#C8702E`, тінь `#8A4418`, ROI фото `#BF6B39`; colors/SEEN.md),
///   а не темно-коричневий; вимір DS-220 `#B6785E` — пиловий, разом із відблиском.
pub fn catalog_fix(preset: &str, color: [f32; 3]) -> [f32; 3] {
    const FIXES: &[(&str, [u8; 3], [u8; 3])] = &[("silk", [0x5E, 0x4B, 0x3C], [0xC0, 0x6A, 0x34])];
    for (id, from, to) in FIXES {
        if *id == preset && color.iter().zip(from).all(|(c, f)| (c * 255.0 - *f as f32).abs() <= 1.0) {
            return to.map(|v| v as f32 / 255.0);
        }
    }
    color
}

/// Просвітність нейлону за кольором: натуральний і білий — повна (`translucency` пресета),
/// насичений чи темний — третина (пігмент гасить розсіяне всередині світло; на фото білі
/// шестерні PA11 просвічують, чорний корпус поруч — ні). Множник 0.35 + 0.65·smoothstep(0.2,
/// 0.8, w), де w — найменший лінійний канал, поділений на найбільший (білизна відтінку), × √
/// найбільшого (світлота): натуральний `#EAEAE4` і кремовий — повна, пастельний — частково.
pub fn nylon_translucency(color: [f32; 3]) -> f32 {
    let lin = color.map(srgb_to_linear);
    let max = lin.iter().copied().fold(0.0, f32::max);
    let min = lin.iter().copied().fold(1.0, f32::min);
    let w = if max > 0.0 { (min / max) * max.sqrt() } else { 0.0 };
    let t = ((w - 0.2) / 0.6).clamp(0.0, 1.0);
    0.35 + 0.65 * t * t * (3.0 - 2.0 * t)
}

/// Множник світіння тонкого проти світла за кольором надрукованого пластику (sRGB):
/// квадрат лінійної світлоти, нормований на білий Basic (`printed_color` білого ≈ 0.80
/// лінійно в кожному каналі). На фото білий і пастельний PLA Basic проти світла світиться на
/// тонких ребрах і верхніх кромках, темний — ні: пігмент гасить світло, розсіяне всередині,
/// швидше, ніж альбедо (≈ альбедо³ разом із кольором самого світіння).
pub fn thin_glow(printed: [f32; 3]) -> f32 {
    let lin = printed.map(srgb_to_linear);
    let luma = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
    (luma / 0.8).min(1.0).powi(2)
}

/// Колір вкраплень мармуру (sRGB). Фото зразків Bambu (colors/SEEN.md, 30 px/мм): на білому
/// (White Marble) — сіро-фіолетові штрихи `#8E8CA0`, на кольоровому (Red Granite) — темно-
/// синьо-фіолетові зерна `#2A2640`; на темному філаменті (фото немає) — світло-сірі, щоб їх
/// було видно. Межі — лінійна яскравість 0.06 (темний) і «білизна» (найменший канал) 0.5.
pub fn marble_speck(color: [f32; 3]) -> [f32; 3] {
    let lin = color.map(srgb_to_linear);
    let luma = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
    let hex = if luma <= 0.06 {
        [0xa8, 0xa4, 0x9c]
    } else if lin.iter().copied().fold(1.0, f32::min) > 0.5 {
        [0x8e, 0x8c, 0xa0]
    } else {
        [0x2a, 0x26, 0x40]
    };
    hex.map(|v: u8| v as f32 / 255.0)
}

/// Видовженість вкраплень мармуру (довжина / ширина): на фото White Marble — тонкі штрихи
/// вздовж ліній (медіана ≈ 3.5–4 на вирізці 30 px/мм, 2.2–2.6 на бенчі 20 px/мм), Red Granite — майже круглі зерна
/// (≈ 1.7 разом із розмиттям фото; 1.3 у рендері дає ту саму медіану). Плавно за «білизною»
/// (найменший лінійний канал) 0.3…0.6.
pub fn marble_stretch(color: [f32; 3]) -> f32 {
    let white = color.map(srgb_to_linear).iter().copied().fold(1.0, f32::min);
    let t = ((white - 0.3) / 0.3).clamp(0.0, 1.0);
    1.3 + (3.1 - 1.3) * t * t * (3.0 - 2.0 * t)
}

/// Тон основи: кут відтінку (°, 0…360), насиченість і світлота HSV.
fn hsv(c: [f32; 3]) -> (f32, f32, f32) {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    let d = max - min;
    let hue = if d <= 1e-6 {
        0.0
    } else if max == c[0] {
        60.0 * ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if max == c[1] {
        60.0 * ((c[2] - c[0]) / d + 2.0)
    } else {
        60.0 * ((c[0] - c[1]) / d + 4.0)
    };
    (hue, if max > 0.0 { d / max } else { 0.0 }, max)
}

fn from_hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let f = |n: f32| {
        let k = (n + h / 60.0).rem_euclid(6.0);
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [f(5.0), f(3.0), f(1.0)]
}

/// Колір лусочок Sparkle (sRGB): металеві — золото-помаранчеві на теплій основі (Crimson Red
/// — `#E8A030`), срібло-шампань на холодній і нейтральній (Alpine Green — `#D8D0A0`;
/// colors/SEEN.md). Звіт називав їх срібними — на фото червоного вони золоті. Теплота — відтінок
/// основи в 0…60° (червоний — жовтий) або понад 330° і помітна насиченість.
pub fn sparkle_flake(color: [f32; 3]) -> [f32; 3] {
    let (h, s, _) = hsv(color);
    let warm_hue = if h <= 60.0 { 1.0 } else if h >= 330.0 { 1.0 } else if h < 90.0 { (90.0 - h) / 30.0 } else { 0.0 };
    let w = warm_hue * (s / 0.35).clamp(0.0, 1.0);
    let gold = [0xe8, 0xa0, 0x30].map(|v| v as f32 / 255.0);
    let champagne = [0xd8, 0xd0, 0xa0].map(|v| v as f32 / 255.0);
    std::array::from_fn(|i| champagne[i] + (gold[i] - champagne[i]) * w)
}

/// Колір шимера Galaxy (sRGB): за описом каталогу Bambu — Brown і Green «з золотим шимером»,
/// Nebulae (глибокий синій) — «із зеленим», Purple — «із синім» (на фото бірюзово-блакитний
/// `#2AA7B5`, у Nebulae — `#4B8F88`). Тобто на синій і фіолетовій основі (відтінок 200…320°)
/// — відтінок на 90° «назад» (фіолетовий → бірюзовий, синій → зелено-бірюзовий), яскравий;
/// на решті — золото `#D8B050`; на сірій і чорній (Prusament Galaxy Black) — золотисто-срібний.
pub fn galaxy_flake(color: [f32; 3]) -> [f32; 3] {
    let (h, s, _) = hsv(color);
    let gold = [0xd8, 0xb0, 0x50].map(|v| v as f32 / 255.0);
    let neutral = [0xc8, 0xc0, 0xa0].map(|v| v as f32 / 255.0);
    let chroma = ((s - 0.1) / 0.15).clamp(0.0, 1.0);
    let cool = if (200.0..=320.0).contains(&h) { 1.0 } else { 0.0 };
    let shimmer = from_hsv((h - 90.0).rem_euclid(360.0), 0.7, 0.75);
    let warm: [f32; 3] = std::array::from_fn(|i| neutral[i] + (gold[i] - neutral[i]) * chroma);
    std::array::from_fn(|i| warm[i] + (shimmer[i] - warm[i]) * cool * chroma)
}

/// Колір волокон Wood (sRGB): на фото Rosewood — світлі жовтуваті волокна деревного пилу
/// (`#D8B868`-подібні, на темній основі видно як світліші й жовтіші). Половина шляху від
/// основи до світлого дерева.
pub fn wood_fiber(color: [f32; 3]) -> [f32; 3] {
    let light = [0xd8, 0xb8, 0x68].map(|v| v as f32 / 255.0);
    std::array::from_fn(|i| color[i] + (light[i] - color[i]) * 0.6)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Коефіцієнт поглинання σₐ (1/мм ефективного шляху, лінійні RGB) прозорого пластику
/// кольору `color` (sRGB).
///
/// Колір профілю — пропускання шляху `distance` (мм): σₐ = −ln(колір) / [`effective_path`]
/// (distance); пропускання шляху d — e^(−σₐ·effective_path(d)). Тонка стінка — майже біла
/// (Light Blue `#61B0FF`: одна стінка ≈ `#C8E4FF`, на фото найтонша кишеня `#B0DDFF`…
/// `#D6F0FD`), товща — густішає. Пастельні кольори не підсилюються: на графіку «Wall Loops»
/// Ice Blue з 4 стінками — той самий пастельний `#B8CDE9`.
pub fn absorption(color: [f32; 3], distance: f32) -> [f32; 3] {
    let path = effective_path(distance.max(0.05));
    color.map(|c| -srgb_to_linear(c).clamp(0.005, 1.0).ln() / path)
}

/// Колір (sRGB) пластику на шляху `distance` з поглинанням `sigma` — те, що бачить шейдер як
/// «колір» прозорого (дифуз, розсіяння).
pub fn transmitted_color(sigma: [f32; 3], distance: f32) -> [f32; 3] {
    let path = effective_path(distance);
    sigma.map(|s| linear_to_srgb((-s * path).exp()))
}

fn hex_opt<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<[f32; 3]>, D::Error> {
    let s = String::deserialize(d)?;
    parse_hex(&s)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom(format!("колір має бути \"#RRGGBB\", а не {s:?}")))
}

/// "#RRGGBB" → sRGB 0…1.
pub fn parse_hex(s: &str) -> Option<[f32; 3]> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() < 6 || !hex.is_char_boundary(6) {
        return None;
    }
    let v = u32::from_str_radix(&hex[..6], 16).ok()?;
    Some([
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
    ])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    default: String,
    preset: Vec<Preset>,
}

/// Таблиця пресетів у порядку пріоритету й індекс типового.
#[derive(Clone, Debug)]
pub struct MaterialTable {
    pub presets: Vec<Preset>,
    pub default: usize,
}

impl MaterialTable {
    /// Розбір TOML. Помилка — невідомий ключ, повторений `id`, відсутній `default`,
    /// числа поза 0…1 (крім `pattern_scale` > 0).
    pub fn parse(text: &str) -> Result<Self> {
        let file: TableFile = toml::from_str(text).context("таблиця матеріалів «Фото»")?;
        anyhow::ensure!(!file.preset.is_empty(), "таблиця матеріалів порожня");
        for (i, p) in file.preset.iter().enumerate() {
            anyhow::ensure!(
                !file.preset[..i].iter().any(|q| q.id == p.id),
                "пресет «{}» повторюється",
                p.id
            );
            for (name, v) in [
                ("roughness", p.roughness),
                ("metallic", p.metallic),
                ("specular", p.specular),
                ("clearcoat", p.clearcoat),
                ("clearcoat_roughness", p.clearcoat_roughness),
                ("sheen", p.sheen),
                ("anisotropy", p.anisotropy),
                ("translucency", p.translucency),
                ("transmission", p.transmission),
                ("haze", p.haze),
                ("clarity", p.clarity),
                ("emission", p.emission),
                ("pattern_strength", p.pattern_strength),
                ("tint_amount", p.tint_amount),
                ("pattern_density", p.pattern_density),
                ("lobe", p.lobe),
                ("thin_glow", p.thin_glow),
            ] {
                anyhow::ensure!(
                    (0.0..=1.0).contains(&v),
                    "пресет «{}»: {name} = {v} поза 0…1",
                    p.id
                );
            }
            // Відбиття студії для перламутру обмежує гілка анізотропії шейдера (`shade`).
            anyhow::ensure!(
                p.lobe == 0.0 || p.metallic == 0.0 || p.anisotropy > 0.01,
                "пресет «{}»: lobe з metallic > 0 (перламутр) потребує anisotropy > 0",
                p.id
            );
            anyhow::ensure!(
                p.pattern_scale > 0.0 && p.pattern_scale.is_finite(),
                "пресет «{}»: pattern_scale має бути > 0",
                p.id
            );
            anyhow::ensure!(
                p.pattern_stretch.is_none_or(|v| (1.0..=8.0).contains(&v)),
                "пресет «{}»: pattern_stretch має бути 1…8",
                p.id
            );
            anyhow::ensure!(
                (0.25..=3.0).contains(&p.relief),
                "пресет «{}»: relief має бути 0.25…3",
                p.id
            );
            anyhow::ensure!(
                (0.05..=50.0).contains(&p.absorption_distance),
                "пресет «{}»: absorption_distance має бути 0.05…50 мм",
                p.id
            );
        }
        let default = file
            .preset
            .iter()
            .position(|p| p.id == file.default)
            .with_context(|| format!("типового пресету «{}» немає в таблиці", file.default))?;
        Ok(Self {
            presets: file.preset,
            default,
        })
    }

    /// Вбудована таблиця (перевіряється тестом, тож не падає).
    pub fn builtin() -> Self {
        Self::parse(BUILTIN_TOML).expect("вбудована таблиця матеріалів")
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.presets.iter().position(|p| p.id == id)
    }

    /// Пресет для філаменту: ключове слово в назві чи типі → тип → типовий.
    pub fn select(&self, filament_type: &str, name: &str) -> usize {
        let words: Vec<String> = words(name).chain(words(filament_type)).collect();
        if let Some(i) = self
            .presets
            .iter()
            .position(|p| p.keywords.iter().any(|k| words.iter().any(|w| keyword_matches(w, k))))
        {
            return i;
        }
        let kind = filament_type.trim().to_ascii_uppercase();
        let base = kind.split(['-', ' ', '+']).next().unwrap_or("").to_owned();
        if !kind.is_empty()
            && let Some(i) = self.presets.iter().position(|p| {
                p.types
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(&kind) || t.eq_ignore_ascii_case(&base))
            })
        {
            return i;
        }
        self.default
    }
}

/// Слова назви в нижньому регістрі: «Bambu PLA Silk+ @BBL A1» → bambu, pla, silk, bbl, a1.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
}

fn keyword_matches(word: &str, keyword: &str) -> bool {
    let keyword = keyword.to_lowercase();
    // Частка наповнювача після короткого слова: «PA6-CF20» → cf20, «PA6-GF25» → gf25.
    let numbered = word.strip_prefix(keyword.as_str()).is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
    word == keyword || numbered || (keyword.chars().count() >= 4 && word.starts_with(&keyword))
}

/// Готові параметри матеріалу слота (колір уже лінійний). Те, що бачить шейдер.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhotoMaterial {
    /// sRGB, як `filament_colour`.
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub specular: f32,
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    pub sheen: f32,
    pub anisotropy: f32,
    pub translucency: f32,
    /// > 0 — прозорий (окремий прохід). Див. [`Preset::transmission`].
    pub transmission: f32,
    pub haze: f32,
    /// мм, див. [`absorption`].
    pub absorption_distance: f32,
    /// Див. [`Preset::clarity`].
    pub clarity: f32,
    pub emission: f32,
    pub pattern: Pattern,
    pub pattern_scale: f32,
    pub pattern_strength: f32,
    /// sRGB.
    pub pattern_color: [f32; 3],
    /// Каталожний колір → колір надрукованого непрозорого пластику ([`color_rule`]).
    pub color_rule: ColorRule,
    /// Див. [`Preset::relief`].
    pub relief: f32,
    /// Див. [`Preset::pattern_density`].
    pub pattern_density: f32,
    /// Видовженість плям візерунка вздовж лінії (1 — круглі): мармур — від кольору
    /// ([`marble_stretch`]).
    pub pattern_stretch: f32,
    /// Див. [`Preset::lobe`].
    pub lobe: f32,
    /// Світіння тонкого проти світла, уже помножене на світлоту кольору ([`thin_glow`]).
    pub thin_glow: f32,
    /// Другий колір двоколірної нитки (sRGB): колір стінки залежить від азимуту її зовнішньої
    /// нормалі в плані (`dual_mix` у photo.wgsl). `None` — однобарвна.
    pub color2: Option<[f32; 3]>,
}

impl PhotoMaterial {
    pub fn is_transparent(&self) -> bool {
        self.transmission > 0.0
    }

    /// σₐ (1/мм, лінійні RGB) для прозорого; для непрозорого — нулі.
    pub fn absorption(&self) -> [f32; 3] {
        if self.is_transparent() {
            absorption(self.color, self.absorption_distance)
        } else {
            [0.0; 3]
        }
    }

    /// Колір, яким шейдер фарбує поверхню (sRGB): для прозорих — пропускання шляху
    /// `absorption_distance` (колір профілю), для непрозорих — колір
    /// надрукованого пластику ([`printed_color`]: чорний не чорний, білий не білий).
    pub fn shading_color(&self) -> [f32; 3] {
        if self.is_transparent() {
            // Молочні (нейлон) — теж не чисто білі; у «Напівпрозорого» правило тотожне.
            let c = transmitted_color(self.absorption(), self.absorption_distance);
            if self.color_rule == ColorRule::IDENTITY { c } else { printed_color(c, self.color_rule) }
        } else {
            printed_color(self.color, self.color_rule)
        }
    }

    /// Другий колір, яким шейдер фарбує поверхню (sRGB, [`printed_color`]); лише непрозорим.
    pub fn shading_color2(&self) -> Option<[f32; 3]> {
        self.color2.filter(|_| !self.is_transparent()).map(|c| printed_color(c, self.color_rule))
    }
}

impl Default for PhotoMaterial {
    fn default() -> Self {
        MaterialTable::builtin().resolve(MaterialTable::builtin().default, [0.8, 0.8, 0.8])
    }
}

impl MaterialTable {
    /// Параметри пресету `index` для кольору філаменту `color` (sRGB).
    pub fn resolve(&self, index: usize, color: [f32; 3]) -> PhotoMaterial {
        let p = &self.presets[index.min(self.presets.len() - 1)];
        let color = catalog_fix(&p.id, color);
        let color = match p.tint {
            Some(t) => std::array::from_fn(|i| color[i] + (t[i] - color[i]) * p.tint_amount),
            None => color,
        };
        // Без явного другого кольору: вкраплення мармуру — контрастні (темні на світлому,
        // світлі на темному), блискітки — світліший тон, решта — темніший.
        let pattern_color = p.pattern_color.unwrap_or(match p.pattern {
            Pattern::Marble => marble_speck(color),
            Pattern::Sparkle if p.id == "galaxy" => galaxy_flake(color),
            Pattern::Sparkle => sparkle_flake(color),
            Pattern::Wood => wood_fiber(color),
            _ => color.map(|c| c * 0.4),
        });
        let pattern_stretch = p.pattern_stretch.unwrap_or(match p.pattern {
            Pattern::Marble => marble_stretch(color),
            _ => 1.0,
        });
        let glow = thin_glow(printed_color(color, color_rule(&p.id)));
        PhotoMaterial {
            color,
            roughness: p.roughness,
            metallic: p.metallic,
            specular: p.specular,
            clearcoat: p.clearcoat,
            clearcoat_roughness: p.clearcoat_roughness,
            sheen: p.sheen,
            anisotropy: p.anisotropy,
            // Світлий PLA просвічує, темний — ні: обгортка дифузу й просвіт ззаду теж від
            // світлоти, як і світіння тонкого.
            translucency: if p.id == "pa" {
                p.translucency * nylon_translucency(color)
            } else if p.thin_glow > 0.0 {
                p.translucency * glow
            } else {
                p.translucency
            },
            transmission: p.transmission,
            haze: p.haze,
            absorption_distance: p.absorption_distance,
            clarity: p.clarity,
            emission: p.emission,
            pattern: p.pattern,
            pattern_scale: p.pattern_scale,
            pattern_strength: p.pattern_strength,
            pattern_color,
            color_rule: color_rule(&p.id),
            relief: p.relief,
            pattern_density: p.pattern_density,
            pattern_stretch,
            lobe: p.lobe,
            thin_glow: p.thin_glow * glow,
            color2: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(table: &MaterialTable, kind: &str, name: &str) -> String {
        table.presets[table.select(kind, name)].id.clone()
    }

    #[test]
    fn builtin_table_parses_and_covers_required_families() {
        let t = MaterialTable::builtin();
        for family in [
            "basic", "matte", "silk", "petg", "translucent", "marble", "sparkle", "galaxy", "glow",
            "wood", "metal", "cf", "gf", "tpu", "abs", "pa",
        ] {
            assert!(t.index_of(family).is_some(), "немає пресету {family}");
        }
        assert_eq!(t.presets[t.default].id, "basic");
        assert_eq!(t.presets[t.index_of("marble").unwrap()].pattern, Pattern::Marble);
        assert_eq!(t.presets[t.index_of("marble").unwrap()].pattern_color, None);
        // Розведені за референсами: PETG глянцевіший за Basic, але сатин без лаку; Basic —
        // легкий глянець, TPU — напівмат, CF і Matte матові; Silk — анізотропний блиск.
        let p = |id: &str| &t.presets[t.index_of(id).unwrap()];
        assert!(p("petg").roughness < p("basic").roughness);
        // CF — графітовий мат із м’яким розсіяним полиском волокон (не чорна пляма): шорсткіший
        // за Basic, але з відбиттям, що піднімає грань від світла; GF — ще матовіший.
        assert!(p("basic").roughness + 0.2 < p("cf").roughness && p("cf").roughness < p("matte").roughness);
        assert!(p("cf").specular >= 0.4 && p("cf").sheen > 0.2 && p("cf").pattern == Pattern::Carbon);
        assert!(p("gf").pattern == Pattern::Carbon && p("gf").roughness > p("cf").roughness);
        // Кінчики волокон: у GF густіші, ніж у CF; видовжені вздовж лінії.
        assert!(p("gf").pattern_density > 2.0 * p("cf").pattern_density);
        assert!(p("cf").pattern_stretch.is_some_and(|v| v >= 3.0) && p("gf").pattern_stretch.is_some_and(|v| v > 1.0));
        // ABS / ASA — сатин, матовіший за Basic, без лаку; смуги вздовж шарів (трохи анізотропії).
        assert!(p("abs").roughness > p("basic").roughness && p("abs").clearcoat == 0.0);
        assert!(p("abs").anisotropy > 0.0 && p("abs").anisotropy < p("silk").anisotropy);
        // Нейлон — восковий: просвічує сильніше за Basic і PETG, сатин.
        assert!(p("pa").translucency > p("petg").translucency && p("pa").transmission == 0.0);
        assert!(p("petg").specular >= p("basic").specular && p("petg").clearcoat == 0.0);
        assert!(p("basic").roughness < p("tpu").roughness && p("tpu").roughness < p("matte").roughness);
        assert!(p("silk").anisotropy >= 0.7);
        // Silk — металево-перламутровий без лаку (білий лак — «мокрий» пластик), «пухкі»
        // валики; Metal — рівний сатин без іскор; блискітки — лише Sparkle і Galaxy.
        assert!(p("silk").metallic >= 0.5 && p("silk").clearcoat == 0.0 && p("silk").relief > 1.0);
        assert!(p("metal").pattern == Pattern::None && p("metal").metallic < p("silk").metallic);
        // Пелюстка ключового світла: Silk — перламутровий «флоп» (сильна, глибший колір поза
        // нею), Basic — слабка сатинова смуга (Matte на фото без неї; Metal — рівний сатин).
        assert!(p("silk").lobe > 2.0 * p("basic").lobe && p("matte").lobe == 0.0);
        for preset in &t.presets {
            assert_eq!(preset.lobe > 0.0, ["silk", "basic"].contains(&preset.id.as_str()), "{}", preset.id);
        }
        for id in ["sparkle", "galaxy"] {
            assert_eq!(p(id).pattern, Pattern::Sparkle, "{id}");
            assert_eq!(p(id).clearcoat, 0.0, "{id}");
        }
        // Galaxy — сатиново-перламутрова основа, Sparkle — напівмат; Galaxy густіший.
        assert!(p("galaxy").roughness < p("sparkle").roughness);
        assert!(p("galaxy").pattern_density > p("sparkle").pattern_density);
        // Glow удень — не пласкі: світіння ледь помітне.
        assert!(p("glow").emission <= 0.05 && p("glow").translucency > p("petg").translucency);
        // Решта — як були: relief 1, без видовження.
        for id in ["basic", "matte", "petg", "tpu", "translucent", "abs", "pa"] {
            assert_eq!((p(id).relief, p(id).pattern_stretch), (1.0, None), "{id}");
        }
        // Прозорий — лише «Напівпрозорий»: решта малюються як і раніше, непрозорими.
        for preset in &t.presets {
            assert_eq!(preset.transmission > 0.0, preset.id == "translucent", "{}", preset.id);
        }
        // Друк прозорим — сатин зі смужками вздовж шарів, не мокрий: шорсткіший за PETG.
        assert!(p("petg").roughness < p("translucent").roughness && p("translucent").clearcoat == 0.0);
        // Друк прозорим — матове скло, не лите: крізь стінку чітко проходить менша частина
        // світла (внутрішні стінки — м’які плями, не різкі лінії).
        assert!(p("translucent").clarity > 0.1 && p("translucent").clarity < 0.5);
        assert_eq!(p("translucent").clarity, CLARITY);
    }

    #[test]
    fn absorption_follows_profile_colour_thin_walls_are_pale() {
        let close = |a: [f32; 3], b: [f32; 3], tol: f32| a.iter().zip(b).all(|(x, y)| (x - y).abs() < tol);
        let byte = |c: [f32; 3]| c.map(|v| (v * 255.0).round() as i32);
        // Колір профілю — пропускання шляху `absorption_distance` (4 стінки з обох боків).
        let blue = parse_hex("#61B0FF").unwrap();
        let sigma = absorption(blue, ABSORPTION_DISTANCE);
        assert!(close(transmitted_color(sigma, ABSORPTION_DISTANCE), blue, 2e-3));
        assert_eq!(sigma[2], 0.0);
        // Зразок FilamentColors PETG Translucent Light Blue згори на папері (шлях — дві
        // товщини): кишеня 0.6 мм на фото #B0DDFF, 1.6 мм — #2EB2FD. Каталожний hex
        // світліший за пластик у червоному, тож червоний трохи світліший за фото, зелений —
        // як на фото.
        let pocket = byte(transmitted_color(sigma, 1.2));
        assert!((pocket[0] - 0xB0).abs() < 32 && (pocket[1] - 0xDD).abs() < 12 && pocket[2] == 255, "{pocket:?}");
        let thick = byte(transmitted_color(sigma, 3.2));
        assert!(thick[0] < 120 && (thick[1] - 0xB2).abs() < 12, "{thick:?}");
        // Одна стінка (0.85 мм) — майже біла, як на фото й у SEEN (#D6F0FD…#E7F1FD).
        let one = byte(transmitted_color(sigma, WALL_MM));
        assert!(one.iter().all(|&c| c >= 0xD0), "{one:?}");
        // Тонке непропорційно світліше: густина на одній стінці — 0.16 густини чотирьох (лінійно
        // було б 0.25; графік «Wall Loops» — 0.12).
        let ratio = effective_path(2.0 * WALL_MM * 0.5) / effective_path(8.0 * 0.42);
        assert!((0.12..0.18).contains(&ratio), "{ratio}");
        assert!((effective_path(20.0) - (20.0 - WALL_MM)).abs() < 0.05);
        // Графік «Wall Loops»: Blue з 1 стінкою (два проходи по 0.42) — світло-блакитний
        // (на графіку #9EDCFF), з 2 — насичений (#339AFE).
        let b = absorption(parse_hex("#0047BB").unwrap(), ABSORPTION_DISTANCE);
        let w1 = byte(transmitted_color(b, 0.84));
        let w2 = byte(transmitted_color(b, 1.68));
        assert!(w1[0] > 0x80 && w1[1] > 0xC0 && w2[0] < 0x80 && w2[1] < 0xB0, "{w1:?} {w2:?}");
        // Пастельний (Ice Blue) лишається пастельним: на 4 стінках — каталожний.
        let ice = parse_hex("#B8CDE9").unwrap();
        assert!(close(transmitted_color(absorption(ice, ABSORPTION_DISTANCE), ABSORPTION_DISTANCE), ice, 2e-3));
        // Білий (Clear) — безбарвний і майже без поглинання; сірий — лише сірий.
        assert!(absorption([1.0; 3], ABSORPTION_DISTANCE).iter().all(|&a| a < 1e-6));
        let gray = absorption(parse_hex("#8E8E8E").unwrap(), ABSORPTION_DISTANCE);
        assert!((gray[0] - gray[2]).abs() < 1e-6 && gray[0] > 0.2);
        // Непрозорий матеріал: колір як у профілі, поглинання немає.
        let t = MaterialTable::builtin();
        let basic = t.resolve(t.default, ice);
        assert_eq!((basic.shading_color(), basic.absorption()), (printed_color(ice, basic.color_rule), [0.0; 3]));
        let clear = t.resolve(t.index_of("translucent").unwrap(), ice);
        assert!(clear.is_transparent() && close(clear.shading_color(), ice, 2e-3));
    }

    #[test]
    fn preset_follows_name_keywords_then_type_then_default() {
        let t = MaterialTable::builtin();
        assert_eq!(id(&t, "PLA", "Bambu PLA Basic @BBL A1"), "basic");
        assert_eq!(id(&t, "PLA", "Bambu PLA Matte @BBL X1C"), "matte");
        assert_eq!(id(&t, "PLA", "Bambu PLA Silk+ @BBL A1"), "silk");
        assert_eq!(id(&t, "PETG", "Bambu PETG HF @BBL A1"), "petg");
        // «Basic» у назві PETG не робить його PLA Basic.
        assert_eq!(id(&t, "PETG", "Bambu PETG Basic @BBL X1C"), "petg");
        assert_eq!(id(&t, "PCTG", "Bambu PCTG @BBL X1C"), "petg");
        assert_eq!(id(&t, "PLA", "Bambu PLA Translucent @BBL A1"), "translucent");
        assert_eq!(id(&t, "PC", "Bambu PC @BBL X1C"), "abs");
        assert_eq!(id(&t, "PC", "Generic PC Transparent"), "translucent");
        assert_eq!(id(&t, "TPU-AMS", "Bambu TPU for AMS @BBL X1C"), "tpu");
        // Ключове слово сильніше за тип: прозорий PETG — не звичайний PETG.
        assert_eq!(id(&t, "PETG", "Bambu PETG Translucent @BBL X1C"), "translucent");
        assert_eq!(id(&t, "PLA", "Bambu PLA Marble @BBL A1"), "marble");
        assert_eq!(id(&t, "PLA", "Bambu PLA Sparkle @BBL A1"), "sparkle");
        assert_eq!(id(&t, "PLA", "Bambu PLA Galaxy @BBL A1"), "galaxy");
        assert_eq!(id(&t, "PLA", "Panchroma Starlight Mars"), "sparkle");
        assert_eq!(id(&t, "PLA", "Bambu PLA Silk Copper"), "silk");
        assert_eq!(id(&t, "PLA", "Bambu PLA Glow @BBL A1"), "glow");
        assert_eq!(id(&t, "PLA", "Bambu PLA Wood @BBL A1"), "wood");
        assert_eq!(id(&t, "PLA", "Bambu PLA Metal @BBL A1"), "metal");
        assert_eq!(id(&t, "PLA-CF", "Bambu PLA-CF @BBL X1C"), "cf");
        // CF лише в типі.
        assert_eq!(id(&t, "PA6-CF", "Generic PA"), "cf");
        // Інженерні й волокнисті: чотири вигляди — CF, GF, ABS/ASA сатин, ненаповнений нейлон.
        for (kind, name, want) in [
            ("PETG-CF", "Bambu PETG-CF @BBL X1C", "cf"),
            ("PAHT-CF", "Bambu PAHT-CF @BBL X1C", "cf"),
            ("PA6-CF", "Bambu PA6-CF @BBL X1C", "cf"),
            ("ASA-CF", "Bambu ASA-CF @BBL X1C", "cf"),
            ("PET-CF", "Bambu PET-CF @BBL X1C", "cf"),
            ("PPA-CF", "Bambu PPA-CF @BBL X1C", "cf"),
            ("PPS-CF", "Bambu PPS-CF @BBL H2D", "cf"),
            ("PA6-GF", "Bambu PA6-GF @BBL X1C", "gf"),
            ("ABS-GF", "Bambu ABS-GF @BBL X1C", "gf"),
            ("PA", "Polymaker Fiberon PA6-CF20", "cf"),
            ("PA", "Polymaker Fiberon PA6-GF25", "gf"),
            ("ABS", "Bambu ABS @BBL X1C", "abs"),
            ("ASA", "Bambu ASA @BBL X1C", "abs"),
            ("ASA", "Bambu ASA Aero @BBL X1C", "abs"),
            ("PC", "Bambu PC @BBL X1C", "abs"),
            ("PC", "Bambu PC FR @BBL X1C", "abs"),
            ("PC-FR", "Generic PC-FR", "abs"),
            ("PA", "Generic PA", "pa"),
            ("PA12", "Generic PA12", "pa"),
            ("PA11", "Prusament PA11 Natural", "pa"),
            ("PA", "Polymaker PolyMide CoPA Nylon", "pa"),
        ] {
            assert_eq!(id(&t, kind, name), want, "{kind} / {name}");
        }
        // Бренди Fiberlogy / Fiberon без CF чи GF — не вуглеволокно.
        assert_eq!(id(&t, "PLA", "Fiberlogy Easy PLA"), "basic");
        assert_eq!(id(&t, "PETG", "Fiberlogy Easy PETG"), "petg");
        assert_eq!(id(&t, "TPU", "Bambu TPU 95A HF @BBL A1"), "tpu");
        assert_eq!(id(&t, "ABS", "Bambu ABS @BBL A1"), "abs");
        assert_eq!(id(&t, "ASA", "Generic ASA"), "abs");
        assert_eq!(id(&t, "PA", "Generic PA"), "pa");
        assert_eq!(id(&t, "PAHT", "Bambu PAHT"), "pa");
        // Тип без збігу назви; тип із суфіксом порівнюється й за основою.
        assert_eq!(id(&t, "PLA", "Generic PLA"), "basic");
        assert_eq!(id(&t, "petg", ""), "petg");
        assert_eq!(id(&t, "PLA-S", "Bambu Support W"), "basic");
        // Невідомий тип і назва — типовий пресет.
        assert_eq!(id(&t, "PVA", "Mystery"), "basic");
        assert_eq!(id(&t, "", ""), "basic");
        // Частина слова не збігається з коротким ключовим словом: «pace» ≠ pa, «abstract» ≠ abs.
        assert_eq!(id(&t, "", "Space Abstract"), "basic");
        // Довге ключове слово — і як префікс слова.
        assert_eq!(id(&t, "", "Sparkles Red"), "sparkle");
    }

    #[test]
    fn printed_colour_is_never_pure_black_or_white_but_keeps_saturation() {
        let lin = |c: [f32; 3]| c.map(srgb_to_linear);
        let close = |a: f32, b: f32| (a - b).abs() < 2e-3;
        let basic = color_rule("basic");
        let matte = color_rule("matte");
        // Чорний — темно-сірий; Matte Charcoal світліший за Basic Black (фото: ×1.5 у sRGB
        // разом із відбиттям, якого в Basic більше, тож в альбедо різниця більша).
        let black = lin(printed_color([0.0; 3], basic));
        assert!(black.iter().all(|&c| close(c, basic.black)), "{black:?}");
        let charcoal = printed_color([0.0; 3], matte)[0] / printed_color([0.0; 3], basic)[0];
        assert!((1.5..2.0).contains(&charcoal), "{charcoal}");
        // Білий — не 1, сірий того самого відтінку.
        let white = lin(printed_color([1.0; 3], basic));
        assert!(white.iter().all(|&c| close(c, basic.white)), "{white:?}");
        // Насичені кольори не бліднуть: найбільший канал майже той самий, нульові — чорна
        // підлога, що спадає з найбільшим каналом, відтінок той самий.
        for hex in ["#C12E1F", "#0A2989", "#F4EE2A", "#00AE42", "#5498E8"] {
            let c = parse_hex(hex).unwrap();
            let p = printed_color(c, basic);
            let (a, b) = (lin(c), lin(p));
            let max = |v: [f32; 3]| v.iter().copied().fold(0.0, f32::max);
            assert!(max(b) >= max(a) * 0.98 && max(b) <= max(a) + basic.black, "{hex}: {p:?}");
            let sat = |v: [f32; 3]| (max(v) - v.iter().copied().fold(1.0, f32::min)) / max(v);
            assert!(sat(b) > sat(a) - 0.06, "{hex}: насиченість {} → {}", sat(a), sat(b));
        }
        // Червоний Basic: зелений канал (лінійно 0.027) підлога піднімає не більше ніж на 20 %
        // (колишня стала 0.02 — удвічі).
        let red = lin(printed_color(parse_hex("#C12E1F").unwrap(), basic));
        assert!(red[1] < 0.027 * 1.2, "{red:?}");
        // Пастельний беж (#F7E6DE, найменший канал 0.73) — без змін світлоти; монотонно.
        let beige = parse_hex("#F7E6DE").unwrap();
        let b = printed_color(beige, basic);
        assert!(b.iter().zip(beige).all(|(x, y)| (x - y).abs() < 0.01), "{b:?}");
        let mut prev = -1.0;
        for i in 0..=20 {
            let v = printed_color([i as f32 / 20.0; 3], basic)[0];
            assert!(v >= prev, "немонотонно на {i}");
            prev = v;
        }
        // PETG і TPU: чорний — як на фото (PETG HF Black темніший за PLA Basic, TPU — як
        // Basic), насичені кольори правило не приглушує й тут.
        let (petg, tpu) = (color_rule("petg"), color_rule("tpu"));
        assert!(petg.black < basic.black && petg.white == basic.white);
        assert_eq!(tpu, basic);
        // CF і GF — графіт: чорний світліший за Basic (фото зразків CF 29–64 проти Basic Black
        // 25 у тому самому світлі), але не світліший за Matte Charcoal; насичені кольори не
        // приглушуються (PETG-CF Violet і PLA-CF Burgundy на фото насичені).
        for rule in [color_rule("cf"), color_rule("gf")] {
            assert!(rule.black > 1.5 * basic.black && rule.black <= matte.black, "{rule:?}");
            for hex in ["#583061", "#951E23"] {
                let c = parse_hex(hex).unwrap();
                let sat = |v: [f32; 3]| {
                    let v = lin(v);
                    let max = v.iter().copied().fold(0.0, f32::max);
                    (max - v.iter().copied().fold(1.0, f32::min)) / max
                };
                assert!(sat(printed_color(c, rule)) > sat(c) - 0.06, "{hex}");
            }
        }
        // Нейлон: натуральний білий — восковий, помітно темніший за білий PLA; чорний — як Basic.
        let pa = color_rule("pa");
        assert!(pa.white < basic.white - 0.15 && pa.black == basic.black);
        // Прозорі: правило не чіпає колір пропускання.
        let id_rule = color_rule("translucent");
        assert_eq!(id_rule, ColorRule::IDENTITY);
        for hex in ["#EB3A3A", "#0A2989", "#00AE42"] {
            let c = parse_hex(hex).unwrap();
            let p = printed_color(c, petg);
            let sat = |v: [f32; 3]| {
                let v = lin(v);
                let max = v.iter().copied().fold(0.0, f32::max);
                (max - v.iter().copied().fold(1.0, f32::min)) / max
            };
            assert!(sat(p) > sat(c) - 0.03 && p.iter().zip(c).all(|(x, y)| (x - y).abs() < 0.05), "{hex}: {p:?}");
        }
    }

    #[test]
    fn toml_errors_are_reported() {
        let ok = "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\n";
        let t = MaterialTable::parse(ok).unwrap();
        assert_eq!(t.presets[0].roughness, 0.5);
        assert_eq!(t.presets[0].specular, 0.5);
        assert_eq!(t.presets[0].pattern, Pattern::None);
        assert_eq!(t.presets[0].clarity, CLARITY);
        assert_eq!(t.select("PLA", "x"), 0);
        for bad in [
            "default = \"b\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\nroughness = 1.5\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\nshine = 1\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\npattern = \"plaid\"\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\npattern_color = \"red\"\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\n[[preset]]\nid = \"a\"\nlabel = \"B\"\n",
            "default = \"a\"\npreset = []\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\nabsorption_distance = 0.0\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\ntransmission = 2.0\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\nclarity = -0.1\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\nrelief = 5.0\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\npattern_stretch = 0.5\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\nlobe = 1.0\nmetallic = 0.5\n",
            "default = \"a\"\n[[preset]]\nid = \"a\"\nlabel = \"A\"\npattern_density = 1.5\n",
        ] {
            assert!(MaterialTable::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn resolve_applies_tint_and_derived_pattern_color() {
        let t = MaterialTable::builtin();
        let wood = t.resolve(t.index_of("wood").unwrap(), [1.0, 1.0, 1.0]);
        assert!(wood.color[2] < 1.0 && wood.color[0] > wood.color[2]);
        let sparkle = t.resolve(t.index_of("sparkle").unwrap(), [0.0, 0.0, 0.2]);
        assert!(sparkle.pattern_color.iter().all(|&c| c >= 0.55));
        // Мармур: вкраплення темні на кольоровому, сіро-фіолетові на білому (фото White
        // Marble), світлі на чорному й темно-синьому.
        let marble = t.index_of("marble").unwrap();
        let sum = |c: [f32; 3]| c.iter().sum::<f32>();
        assert!((1.2..1.8).contains(&sum(t.resolve(marble, [1.0; 3]).pattern_color)));
        for light in [[0.86, 0.15, 0.15], [0.96, 0.85, 0.35]] {
            assert!(sum(t.resolve(marble, light).pattern_color) < 0.6, "{light:?}");
        }
        for dark in [[0.05; 3], [0.05, 0.08, 0.3]] {
            assert!(sum(t.resolve(marble, dark).pattern_color) > 1.8, "{dark:?}");
        }
        // Мармур: White — довгі штрихи, Red Granite — майже круглі зерна; кольори з фото.
        let (white, red) = (t.resolve(marble, parse_hex("#F7F3F0").unwrap()), t.resolve(marble, parse_hex("#AD4E38").unwrap()));
        // Світлий мармур — той самий білий PLA: тінь біла, а не сіра.
        assert!(white.thin_glow > 0.4 && red.thin_glow < 0.05, "{} {}", white.thin_glow, red.thin_glow);
        assert!(white.pattern_stretch > 2.8 && red.pattern_stretch < 1.6, "{} {}", white.pattern_stretch, red.pattern_stretch);
        assert!(white.pattern_color[2] > white.pattern_color[0] && white.pattern_color[0] > 0.5, "сіро-фіолетові");
        assert!(sum(red.pattern_color) < 0.6 && red.pattern_color[2] > red.pattern_color[0], "темно-сині");
        // Блискітки Sparkle: на червоному — золоті, на зеленому — срібло-шампань (фото), не
        // «срібні» всюди.
        let flake = |id: &str, hex: &str| t.resolve(t.index_of(id).unwrap(), parse_hex(hex).unwrap()).pattern_color;
        let crimson = flake("sparkle", "#792B36");
        let alpine = flake("sparkle", "#3F5443");
        assert!(crimson[0] > crimson[1] + 0.2 && crimson[1] > crimson[2] + 0.2, "{crimson:?}");
        assert!((alpine[0] - alpine[1]).abs() < 0.1 && alpine[2] > 0.5, "{alpine:?}");
        // Galaxy (каталог Bambu): Purple — блакитний шимер, Nebulae — зелений, Brown і Green —
        // золотий.
        let purple = flake("galaxy", "#594177");
        let nebulae = flake("galaxy", "#424379");
        let brown = flake("galaxy", "#684A43");
        let green = flake("galaxy", "#3B665E");
        assert!(purple[2] > purple[0] && purple[1] > purple[0], "{purple:?}");
        assert!(nebulae[1] > nebulae[0] && nebulae[1] > nebulae[2] - 0.05, "{nebulae:?}");
        for gold in [brown, green] {
            assert!(gold[0] > gold[1] && gold[1] > gold[2] + 0.2, "{gold:?}");
        }
        // Нейлон: натуральний просвічує повністю, кольоровий і чорний — третину.
        let pa = t.index_of("pa").unwrap();
        let full = t.presets[pa].translucency;
        let natural = t.resolve(pa, parse_hex("#EAEAE4").unwrap()).translucency;
        assert!(natural > 0.9 * full, "{natural}");
        for hex in ["#000000", "#C12E1F", "#0A2989"] {
            let tr = t.resolve(pa, parse_hex(hex).unwrap()).translucency;
            assert!(tr < 0.45 * full, "{hex}: {tr}");
        }
        // Пресети без світіння тонкого — translucency з таблиці, від кольору не залежить.
        let petg = t.index_of("petg").unwrap();
        assert_eq!(t.presets[petg].thin_glow, 0.0);
        assert_eq!(t.resolve(petg, [0.0; 3]).translucency, t.presets[petg].translucency);
        assert_eq!(t.resolve(petg, [1.0; 3]).thin_glow, 0.0);
        // Світлий PLA (Basic, Matte) проти світла світиться на тонкому, темний — ні: і світіння,
        // і обгортка дифузу — від квадрата світлоти надрукованого кольору (білий — повні).
        for id in ["basic", "matte"] {
            let i = t.index_of(id).unwrap();
            assert!((t.presets[i].thin_glow - 0.5).abs() < 1e-6, "{id}");
        }
        for id in ["basic", "matte"] {
            let i = t.index_of(id).unwrap();
            let p = &t.presets[i];
            assert!(p.thin_glow > 0.0, "{id}");
            let white = t.resolve(i, [1.0; 3]);
            assert!((white.thin_glow - p.thin_glow).abs() < 0.03 && (white.translucency - p.translucency).abs() < 0.01, "{id}");
            let pastel = t.resolve(i, parse_hex("#E8AFCF").unwrap()).thin_glow;
            let blue = t.resolve(i, parse_hex("#5498E8").unwrap()).thin_glow;
            let dark = t.resolve(i, parse_hex("#0A2989").unwrap()).thin_glow;
            assert!(pastel > 0.4 * p.thin_glow && blue < 0.25 * p.thin_glow && dark < 0.01, "{id}: {pastel} {blue} {dark}");
            assert!(t.resolve(i, [0.0; 3]).translucency < 0.001, "{id}");
        }
        // Другий колір задає застосунок (профіль чи панель), не таблиця; пресет лише каже, що
        // його знає.
        assert!(t.presets.iter().filter(|p| p.dual_color).all(|p| p.id == "silk"));
        assert_eq!(t.resolve(t.index_of("silk").unwrap(), [1.0; 3]).color2, None);
        // Дерево: волокна світліші й жовтіші за основу.
        let rose = t.resolve(t.index_of("wood").unwrap(), parse_hex("#4C241C").unwrap());
        assert!(rose.pattern_color.iter().zip(rose.color).all(|(f, c)| *f > c) && rose.pattern_stretch >= 3.0);
        // Хибний каталожний hex Silk Copper → мідний з фото; той самий колір в інших пресетах
        // і сусідні кольори — без змін.
        let copper = parse_hex("#5E4B3C").unwrap();
        let silk = t.resolve(t.index_of("silk").unwrap(), copper);
        assert!(silk.color[0] > 0.7 && silk.color[0] > silk.color[1] + 0.25, "{:?}", silk.color);
        assert_eq!(t.resolve(t.default, copper).color, copper);
        let near = parse_hex("#5E4B40").unwrap();
        assert_eq!(t.resolve(t.index_of("silk").unwrap(), near).color, near);
        let basic = t.resolve(t.default, [0.2, 0.4, 0.6]);
        assert_eq!(basic.color, [0.2, 0.4, 0.6]);
        assert_eq!(parse_hex("#00AE42"), Some([0.0, 174.0 / 255.0, 66.0 / 255.0]));
        assert_eq!(parse_hex("#12"), None);
    }
}
