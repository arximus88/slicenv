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
///
/// Насичені кольори правило не приглушує в жодному сімействі: підлога спадає як
/// (1 − найбільший канал)².
///
/// Числа чорного залежать від експозиції студії: з яскравішим ключовим світлом (docs/
/// PHOTO-MODE.md, «Освітлення») колишні 0.02 / 0.045 давали чорний зразок 60 замість 25–37.
pub fn color_rule(preset: &str) -> ColorRule {
    match preset {
        "matte" => ColorRule { black: 0.027, white: 0.82 },
        "petg" => ColorRule { black: 0.004, white: 0.80 },
        _ => ColorRule { black: 0.009, white: 0.80 },
    }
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
    let lift = rule.black * (1.0 - max) * (1.0 - max);
    let lin = lin.map(|c| lift + c * (1.0 - lift));
    let whiteness = lin.iter().copied().fold(f32::INFINITY, f32::min);
    let k = if whiteness > rule.white { rule.white / whiteness } else { 1.0 };
    lin.map(|c| linear_to_srgb(c * k))
}

/// Колір вкраплень мармуру (sRGB): на світлому філаменті — майже чорний з теплим відтінком,
/// на темному — сірий. Межа — відносна яскравість ~0.3.
pub fn marble_speck(color: [f32; 3]) -> [f32; 3] {
    let luma = 0.2126 * srgb_to_linear(color[0])
        + 0.7152 * srgb_to_linear(color[1])
        + 0.0722 * srgb_to_linear(color[2]);
    if luma > 0.06 {
        [0x2e as f32 / 255.0, 0x2b as f32 / 255.0, 0x29 as f32 / 255.0]
    } else {
        [0xa8 as f32 / 255.0, 0xa4 as f32 / 255.0, 0x9c as f32 / 255.0]
    }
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
            ] {
                anyhow::ensure!(
                    (0.0..=1.0).contains(&v),
                    "пресет «{}»: {name} = {v} поза 0…1",
                    p.id
                );
            }
            anyhow::ensure!(
                p.pattern_scale > 0.0 && p.pattern_scale.is_finite(),
                "пресет «{}»: pattern_scale має бути > 0",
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
    word == keyword || (keyword.chars().count() >= 4 && word.starts_with(&keyword))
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
            transmitted_color(self.absorption(), self.absorption_distance)
        } else {
            printed_color(self.color, self.color_rule)
        }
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
        let color = match p.tint {
            Some(t) => std::array::from_fn(|i| color[i] + (t[i] - color[i]) * p.tint_amount),
            None => color,
        };
        // Без явного другого кольору: вкраплення мармуру — контрастні (темні на світлому,
        // світлі на темному), блискітки — світліший тон, решта — темніший.
        let pattern_color = p.pattern_color.unwrap_or(match p.pattern {
            Pattern::Marble => marble_speck(color),
            Pattern::Sparkle => color.map(|c| 0.55 + c * 0.45),
            _ => color.map(|c| c * 0.4),
        });
        PhotoMaterial {
            color,
            roughness: p.roughness,
            metallic: p.metallic,
            specular: p.specular,
            clearcoat: p.clearcoat,
            clearcoat_roughness: p.clearcoat_roughness,
            sheen: p.sheen,
            anisotropy: p.anisotropy,
            translucency: p.translucency,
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
            "basic", "matte", "silk", "petg", "translucent", "marble", "sparkle", "glow", "wood",
            "metal", "cf", "tpu", "abs", "pa",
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
        assert!(p("basic").roughness + 0.4 < p("cf").roughness);
        assert!(p("cf").roughness < p("matte").roughness);
        assert!(p("petg").specular >= p("basic").specular && p("petg").clearcoat == 0.0);
        assert!(p("basic").roughness < p("tpu").roughness && p("tpu").roughness < p("cf").roughness);
        assert!(p("silk").anisotropy >= 0.7);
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
        assert_eq!(id(&t, "PLA", "Bambu PLA Galaxy @BBL A1"), "sparkle");
        assert_eq!(id(&t, "PLA", "Bambu PLA Glow @BBL A1"), "glow");
        assert_eq!(id(&t, "PLA", "Bambu PLA Wood @BBL A1"), "wood");
        assert_eq!(id(&t, "PLA", "Bambu PLA Metal @BBL A1"), "metal");
        assert_eq!(id(&t, "PLA-CF", "Bambu PLA-CF @BBL X1C"), "cf");
        // CF лише в типі.
        assert_eq!(id(&t, "PA6-CF", "Generic PA"), "cf");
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
        // Мармур: вкраплення темні на білому й червоному, світлі на чорному й темно-синьому.
        let marble = t.index_of("marble").unwrap();
        let sum = |c: [f32; 3]| c.iter().sum::<f32>();
        for light in [[1.0; 3], [0.86, 0.15, 0.15], [0.96, 0.85, 0.35]] {
            assert!(sum(t.resolve(marble, light).pattern_color) < 0.6, "{light:?}");
        }
        for dark in [[0.05; 3], [0.05, 0.08, 0.3]] {
            assert!(sum(t.resolve(marble, dark).pattern_color) > 1.8, "{dark:?}");
        }
        let basic = t.resolve(t.default, [0.2, 0.4, 0.6]);
        assert_eq!(basic.color, [0.2, 0.4, 0.6]);
        assert_eq!(parse_hex("#00AE42"), Some([0.0, 174.0 / 255.0, 66.0 / 255.0]));
        assert_eq!(parse_hex("#12"), None);
    }
}
