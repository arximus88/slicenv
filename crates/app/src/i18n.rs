//! App labels are source-keyed: selected language → English → Ukrainian source. Engine metadata
//! picks its own language by [`locale`].
//! Extra UTF-8 packs live in $XDG_CONFIG_HOME/slicenv/locales/<code>.json; a pack with the code
//! of an embedded language overrides it key by key.
use settings::Locale;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};

/// Вшита мова. Каталог розбирається лише для вибраної.
struct Language {
    code: &'static str,
    /// Те саме, що `_language_name` каталогу: список мов не розбирає каталогів.
    name: &'static str,
    locale: Locale,
    catalog: &'static str,
}
const LANGUAGES: [Language; 7] = [
    Language { code: "uk", name: "Українська", locale: Locale::Uk, catalog: "{}" },
    Language { code: "en", name: "English", locale: Locale::En, catalog: "{}" },
    Language { code: "de", name: "Deutsch", locale: Locale::De, catalog: include_str!("../locales/de.json") },
    Language { code: "es", name: "Español", locale: Locale::Es, catalog: include_str!("../locales/es.json") },
    Language { code: "fr", name: "Français", locale: Locale::Fr, catalog: include_str!("../locales/fr.json") },
    Language { code: "pt-BR", name: "Português (Brasil)", locale: Locale::PtBr, catalog: include_str!("../locales/pt-BR.json") },
    Language { code: CHINESE, name: "简体中文", locale: Locale::ZhCn, catalog: include_str!("../locales/zh-CN.json") },
];
const CHINESE: &str = "zh-CN";
fn embedded(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.code == code)
}

/// Вибрана мова: рядки вже злиті за ланцюжком «пакет користувача → вшитий каталог → англійська».
struct Current {
    code: String,
    locale: Locale,
    strings: HashMap<String, String>,
}
impl Current {
    /// Мова `code`; пакети користувача — у `packs`.
    fn load(code: &str, packs: &Path) -> anyhow::Result<Self> {
        let Some(language) = embedded(code) else {
            let pack = read_pack(packs, code)?;
            return Ok(Self { code: code.into(), locale: Locale::En, strings: over_english([pack]) });
        };
        if language.locale == Locale::Uk {
            return Ok(Self::ukrainian());
        }
        let pack = match read_pack(packs, code) {
            Ok(pack) => pack,
            Err(e) => {
                if packs.join(format!("{code}.json")).exists() {
                    eprintln!("Language pack {code}: {e:#}");
                }
                HashMap::new()
            }
        };
        let catalog = serde_json::from_str(language.catalog)?;
        Ok(Self { code: code.into(), locale: language.locale, strings: over_english([catalog, pack]) })
    }
    fn ukrainian() -> Self {
        Self { code: "uk".into(), locale: Locale::Uk, strings: HashMap::new() }
    }
    fn tr(&self, source: &str) -> String {
        self.strings.get(source).map_or_else(|| source.into(), Clone::clone)
    }
    fn formatted(&self, source: &str, rendered: &str) -> String {
        let target = self.strings.get(source).map_or(source, String::as_str);
        if target == source && !(self.decimal_comma() && source.contains(":.")) {
            return rendered.into();
        }
        format_with(source, target, rendered, |v| self.decimal(v)).unwrap_or_else(|| rendered.into())
    }
    fn rendered(&self, rendered: &str) -> String {
        if self.locale == Locale::Uk {
            return rendered.into();
        }
        self.strings
            .get(rendered)
            .cloned()
            // Українська кома в дробах стає роздільником вибраної мови.
            .or_else(|| match_template(&self.strings, rendered, |v| self.decimal(&v.replace(',', "."))))
            .unwrap_or_else(|| rendered.into())
    }
    fn decimal_comma(&self) -> bool {
        !matches!(self.locale, Locale::En | Locale::ZhCn)
    }
    fn decimal(&self, number: &str) -> String {
        if self.decimal_comma() { with_comma(number) } else { number.into() }
    }
    fn percent(&self, number: &str) -> String {
        let space = matches!(self.locale, Locale::Uk | Locale::De | Locale::Es | Locale::Fr);
        format!("{}{}%", self.decimal(number), if space { " " } else { "" })
    }
    fn plural<'a>(&self, n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
        match self.locale {
            // Пакети користувача перекладають українські форми числа.
            _ if self.locale == Locale::Uk || embedded(&self.code).is_none() => match (n % 10, n % 100) {
                (1, r) if r != 11 => one,
                (2..=4, r) if !(12..=14).contains(&r) => few,
                _ => many,
            },
            Locale::Fr | Locale::PtBr if n <= 1 => one,
            Locale::ZhCn => many,
            _ if n == 1 => one,
            _ => many,
        }
    }
}
/// Англійська, поверх якої лягають каталоги — пізніший має перевагу.
fn over_english<const N: usize>(catalogs: [HashMap<String, String>; N]) -> HashMap<String, String> {
    let mut strings: HashMap<String, String> =
        serde_json::from_str(include_str!("../locales/en.json")).expect("valid embedded English catalog");
    for catalog in catalogs {
        strings.extend(catalog.into_iter().filter(|(_, text)| !text.is_empty()));
    }
    strings
}

fn current() -> &'static RwLock<Current> {
    static CURRENT: OnceLock<RwLock<Current>> = OnceLock::new();
    CURRENT.get_or_init(|| RwLock::new(Current::ukrainian()))
}
fn pack_root() -> PathBuf {
    paths::config_dir().join("locales")
}
fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 35
        && code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
fn read_pack(root: &Path, code: &str) -> anyhow::Result<HashMap<String, String>> {
    anyhow::ensure!(valid_code(code), "Invalid language code");
    Ok(serde_json::from_slice(&std::fs::read(
        root.join(format!("{code}.json")),
    )?)?)
}
pub fn set_language(code: &str) -> anyhow::Result<()> {
    if code == CHINESE && chinese_font_missing() {
        anyhow::bail!(tr(CHINESE_FONT_HINT));
    }
    let language = Current::load(code, &pack_root())?;
    *current().write().unwrap() = language;
    Ok(())
}
/// Мова, якою інтерфейс справді показано (без китайського шрифту вона не та, що вибрана).
pub fn language() -> String {
    current().read().unwrap().code.clone()
}

pub const CHINESE_FONT_HINT: &str = "Для китайської мови потрібен шрифт із китайськими ієрогліфами, наприклад Noto Sans CJK SC. Встановіть його й перезапустіть Slicenv.";
static CHINESE_FONT: OnceLock<bool> = OnceLock::new();
/// Чи перевірено, що показати ієрогліфи нічим.
pub fn chinese_font_missing() -> bool {
    CHINESE_FONT.get() == Some(&false)
}
/// Шукає системний шрифт з ієрогліфами — один раз і лише коли питання постало: без такого
/// шрифту cosmic-text перебирає всі встановлені. Windows (Microsoft YaHei) і macOS (PingFang)
/// мають його завжди.
pub fn find_chinese_font(cx: &gpui::App) {
    CHINESE_FONT.get_or_init(|| !cfg!(target_os = "linux") || has_glyphs(cx, "简体中文"));
}
/// Старт із вибраною китайською: без шрифту — англійська до встановлення шрифту; вибір у
/// налаштуваннях лишається.
pub fn check_chinese_font(cx: &gpui::App) {
    if language() != CHINESE {
        return;
    }
    find_chinese_font(cx);
    if chinese_font_missing() {
        eprintln!("[i18n] no font with Chinese glyphs; the interface stays in English");
        let _ = set_language("en");
    }
}
fn has_glyphs(cx: &gpui::App, sample: &'static str) -> bool {
    let text = gpui::WindowTextSystem::new(cx.text_system().clone());
    let run = gpui::TextRun {
        len: sample.len(),
        font: gpui::font(crate::theme::UI_FONT),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = text.shape_line(sample.into(), gpui::px(14.), &[run], None);
    // Гліф 0 — «немає такого знака», квадратик.
    let mut glyphs = line.runs.iter().flat_map(|run| &run.glyphs).peekable();
    glyphs.peek().is_some() && glyphs.all(|glyph| glyph.id.0 != 0)
}

/// Шрифт вікна. Для китайської резерв названо явно: cosmic-text шукає шрифт рівно тієї
/// насиченості, якої просить текст, і без цього напівжирний підпис показав би ієрогліфи
/// першим-ліпшим шрифтом із зарубками.
pub fn ui_font() -> gpui::Font {
    let mut font = gpui::font(crate::theme::UI_FONT);
    if cfg!(target_os = "linux") && locale() == Locale::ZhCn {
        let families = ["Noto Sans CJK SC", "Noto Sans SC", "Source Han Sans SC", "WenQuanYi Micro Hei"];
        font.fallbacks = Some(gpui::FontFallbacks::from_fonts(families.map(str::to_owned).into()));
    }
    font
}

/// Interface language for a system locale (`uk-UA`, `de_AT.UTF-8`): the embedded language it
/// belongs to, English for every other one and when the system reports none. Traditional
/// Chinese has no catalog, so it is not offered the simplified one.
fn language_for(locale: Option<&str>) -> &'static str {
    let locale = locale.unwrap_or_default().split(['.', '@']).next().unwrap_or_default().to_ascii_lowercase();
    let mut parts = locale.split(['-', '_']);
    let primary = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    match primary {
        "uk" => "uk",
        "de" => "de",
        "es" => "es",
        "fr" => "fr",
        "pt" => "pt-BR",
        "zh" if rest.contains(&"hans") => CHINESE,
        "zh" if ["hant", "tw", "hk", "mo"].iter().any(|region| rest.contains(region)) => "en",
        "zh" => CHINESE,
        _ => "en",
    }
}
/// Language of a first start, before the user has chosen one in the preferences.
pub fn system_language() -> &'static str {
    language_for(sys_locale::get_locale().as_deref())
}
pub fn locale() -> Locale {
    current().read().unwrap().locale
}
pub fn tr(source: &str) -> String {
    current().read().unwrap().tr(source)
}
pub fn languages() -> Vec<(String, String)> {
    languages_in(&pack_root())
}
fn languages_in(packs: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = LANGUAGES
        .iter()
        .map(|language| {
            let missing = language.code == CHINESE && chinese_font_missing();
            // Власна назва була б квадратиками.
            (language.code.into(), if missing { "Chinese (Simplified)" } else { language.name }.into())
        })
        .collect();
    if let Ok(entries) = std::fs::read_dir(packs) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|v| v != "json") {
                continue;
            }
            let Some(code) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if embedded(code).is_some() || !valid_code(code) {
                continue;
            }
            if let Ok(pack) = read_pack(packs, code) {
                out.push((
                    code.into(),
                    pack.get("_language_name")
                        .cloned()
                        .unwrap_or_else(|| code.into()),
                ));
            }
        }
    }
    out[LANGUAGES.len()..].sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub fn plate_title(plate: &viewer::Plate) -> String {
    if plate.number == 0 {
        return tr("Поза пластинами");
    }
    match &plate.name {
        Some(name) => format!("{} · {name}", plate.number),
        None => crate::tr_format!("Пластина {}", plate.number),
    }
}

// Extract already-formatted placeholders so Rust keeps formatting precision and
// implicit captures. Only declared UI templates use this path; user values are
// never passed through dictionary matching. Unsupported templates stay intact.
#[derive(Debug)]
enum Token {
    Text(String),
    /// Назва й чи просить шаблон десяткові знаки (`{:.2}`).
    Field(String, bool),
}
fn tokens(template: &str) -> Option<Vec<Token>> {
    let mut chars = template.chars().peekable();
    let mut text = String::new();
    let mut out = Vec::new();
    let mut index = 0;
    while let Some(c) = chars.next() {
        if c == '{' {
            if chars.peek() == Some(&'{') {
                chars.next();
                text.push('{');
                continue;
            }
            if !text.is_empty() {
                out.push(Token::Text(std::mem::take(&mut text)));
            }
            let mut field = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some('{') | None => return None,
                    Some(c) => field.push(c),
                }
            }
            let name = field.split(':').next()?;
            let key = if name.is_empty() {
                let key = index.to_string();
                index += 1;
                key
            } else {
                name.into()
            };
            let decimals = field.split_once(":.").is_some_and(|(_, spec)| spec.starts_with(|c: char| ('1'..='9').contains(&c)));
            out.push(Token::Field(key, decimals));
        } else if c == '}' {
            if chars.next() != Some('}') {
                return None;
            }
            text.push('}');
        } else {
            text.push(c);
        }
    }
    if !text.is_empty() {
        out.push(Token::Text(text));
    }
    Some(out)
}
/// `decimal` дістає значення полів із десятковими знаками (`{:.2}`).
fn format_with(source: &str, translated: &str, rendered: &str, decimal: impl Fn(&str) -> String) -> Option<String> {
    let source = tokens(source)?;
    let target = tokens(translated)?;
    let mut values = HashMap::new();
    let mut rest = rendered;
    for (i, token) in source.iter().enumerate() {
        match token {
            Token::Text(text) => rest = rest.strip_prefix(text)?,
            Token::Field(key, decimals) => {
                let end = match source.get(i + 1) {
                    // Хвіст шаблону («.» після назви рушія «OrcaSlicer 2.5.0») — з кінця: значення
                    // саме може містити цей текст, і перший збіг обрізав би його.
                    Some(Token::Text(next)) if i + 2 == source.len() => rest.strip_suffix(next.as_str())?.len(),
                    Some(Token::Text(next)) => rest.find(next)?,
                    Some(Token::Field(..)) => return None,
                    None => rest.len(),
                };
                let value = if *decimals { decimal(&rest[..end]) } else { rest[..end].to_owned() };
                if values.insert(key, value.clone()).is_some_and(|old| old != value) {
                    return None;
                }
                rest = &rest[end..];
            }
        }
    }
    if !rest.is_empty() {
        return None;
    }
    let mut result = String::new();
    for token in target {
        match token {
            Token::Text(text) => result.push_str(&text),
            Token::Field(key, _) => result.push_str(values.get(&key)?),
        }
    }
    Some(result)
}
/// Число для показу з роздільником мови: «3,7» українською, німецькою, іспанською, французькою
/// й португальською, «3.7» англійською й китайською. Усе, що не є одним числом (назва, версія,
/// «0.4;0.6»), лишається як є. Не для полів введення, буфера обміну й відповідей MCP.
pub fn decimal(number: &str) -> String {
    current().read().unwrap().decimal(number)
}
fn with_comma(number: &str) -> String {
    if number.trim().parse::<f64>().is_ok() { number.replace('.', ",") } else { number.into() }
}
/// Частка для показу: «12,5 %» українською, німецькою, іспанською й французькою, «12,5%»
/// португальською, «12.5%» англійською й китайською.
pub fn percent(number: impl std::fmt::Display) -> String {
    current().read().unwrap().percent(&number.to_string())
}
/// Форма числа мовою інтерфейсу: українською 1 — `one`, 2–4 — `few`, решта — `many`; іншими
/// мовами лише `one` і `many`.
pub fn plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    current().read().unwrap().plural(n, one, few, many)
}
pub fn formatted(source: &str, rendered: &str) -> String {
    current().read().unwrap().formatted(source, rendered)
}
/// Переклад уже відформатованого тексту з інших крейтів (помилки `cloud`, `lan`): точний ключ
/// або шаблон з `{полями}` зі словника. Не знайшлося — текст лишається як є.
pub fn tr_rendered(rendered: &str) -> String {
    current().read().unwrap().rendered(rendered)
}
/// Найдовший шаблон словника, під який підходить текст. Шаблони майже без сталого тексту
/// (`{}`, `{a}: {b}`) не розглядаються — вони підійшли б до будь-чого.
fn match_template(strings: &HashMap<String, String>, rendered: &str, decimal: impl Fn(&str) -> String) -> Option<String> {
    strings
        .iter()
        .filter(|(source, _)| source.contains('{') && source.chars().count() >= 24)
        .filter_map(|(source, translated)| Some((source.len(), format_with(source, translated, rendered, &decimal)?)))
        .max_by_key(|(len, _)| *len)
        .map(|(_, text)| text)
}
/// Ланцюжок помилки мовою інтерфейсу: кожна ланка перекладається окремо.
pub fn tr_error(error: &anyhow::Error) -> String {
    error.chain().map(|link| tr_rendered(&link.to_string())).collect::<Vec<_>>().join(": ")
}
#[macro_export]
macro_rules! tr_format {
    ($template:literal $(, $($args:tt)*)?) => {{
        $crate::i18n::formatted($template, &format!($template $(, $($args)*)?))
    }};
}
#[cfg(test)]
mod tests {
    use super::*;
    fn format_into(source: &str, translated: &str, rendered: &str) -> Option<String> {
        format_with(source, translated, rendered, str::to_owned)
    }
    fn language(code: &str) -> Current {
        Current::load(code, Path::new("/nonexistent")).unwrap()
    }
    #[test]
    fn rendered_errors_match_the_longest_template_and_ignore_bare_fields() {
        let strings: HashMap<String, String> = [
            ("{}", "{}"),
            ("Камера через хмару недоступна{detail}. Перевірте принтер.", "Camera unavailable{detail}. Check the printer."),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
        assert_eq!(
            match_template(&strings, "Камера через хмару недоступна (Bambu 403). Перевірте принтер.", str::to_owned).unwrap(),
            "Camera unavailable (Bambu 403). Check the printer."
        );
        assert_eq!(match_template(&strings, "Невідомий текст", str::to_owned), None);
    }
    #[test]
    fn templates_preserve_values_precision_and_escaped_braces() {
        assert_eq!(
            format_into(
                "Шар {n} · {z:.2} мм",
                "Layer {n} · {z:.2} mm",
                "Шар 12 · 0.25 мм"
            )
            .unwrap(),
            "Layer 12 · 0.25 mm"
        );
        assert_eq!(
            format_into("{count} з {}", "{} of {count}", "5 з 20").unwrap(),
            "20 of 5"
        );
        assert_eq!(
            format_into("{{{name}}}", "Name: {name}", "{my Ukrainian файл}").unwrap(),
            "Name: my Ukrainian файл"
        );
        assert!(format_into("{a}{b}", "{b}{a}", "ab").is_none());
        // Значення з крапкою перед крапкою в кінці шаблону.
        assert_eq!(
            format_into(
                "Файл створено в {}, а нарізатиме {}.",
                "The file was made in {}, but {} will slice it.",
                "Файл створено в BambuStudio-02.07.01.62, а нарізатиме OrcaSlicer 2.5.0."
            )
            .unwrap(),
            "The file was made in BambuStudio-02.07.01.62, but OrcaSlicer 2.5.0 will slice it."
        );
        assert_eq!(
            format_into("профілів: {}.", "profiles: {}.", "профілів: Bambu Lab A1 0.4 nozzle, 0.20mm Standard @BBL A1.").unwrap(),
            "profiles: Bambu Lab A1 0.4 nozzle, 0.20mm Standard @BBL A1."
        );
        assert!(format_into("{x}", "{unknown}", "user filename").is_none());
        assert_eq!(
            format_into("Модуль {other:02X}", "Module {other:02X}", "Модуль 0A").unwrap(),
            "Module 0A"
        );
    }
    #[test]
    fn ukrainian_decimals_use_a_comma_only_in_fields_that_ask_for_decimals() {
        let uk = |source: &str, rendered: &str| format_with(source, source, rendered, with_comma).unwrap();
        assert_eq!(uk("{time} · {grams:.1} г · {filament}", "20 хв · 3.7 г · PLA 1.75"), "20 хв · 3,7 г · PLA 1.75");
        assert_eq!(uk("{:.2}×{:.2} мм", "0.42×0.20 мм"), "0,42×0,20 мм");
        assert_eq!(uk("Рушій {name}: {p:.0} %", "Рушій Orca 2.4.2: 40 %"), "Рушій Orca 2.4.2: 40 %");
        assert_eq!(with_comma("0.4"), "0,4");
        assert_eq!(with_comma("02.07.01"), "02.07.01");
        assert_eq!(with_comma("0.4;0.6"), "0.4;0.6");
    }
    #[test]
    fn system_locale_selects_the_embedded_language_or_english() {
        for (locale, code) in [
            ("uk", "uk"), ("uk-UA", "uk"), ("uk_UA.UTF-8", "uk"), ("UK-ua", "uk"),
            ("de-DE", "de"), ("de-AT", "de"), ("de_CH.UTF-8@euro", "de"), ("es-419", "es"), ("fr_CA", "fr"),
            ("pt-BR", "pt-BR"), ("pt-PT", "pt-BR"),
            ("zh-CN", "zh-CN"), ("zh-SG", "zh-CN"), ("zh-Hans", "zh-CN"), ("zh-Hans-HK", "zh-CN"), ("zh", "zh-CN"),
            ("zh-TW", "en"), ("zh_HK.UTF-8", "en"), ("zh-MO", "en"), ("zh-Hant", "en"), ("zh-Hant-CN", "en"),
            ("en-US", "en"), ("ru-UA", "en"), ("ru-RU", "en"), ("ukx", "en"), ("dex", "en"), ("C", "en"), ("", "en"),
        ] {
            assert_eq!(language_for(Some(locale)), code, "{locale}");
        }
        assert_eq!(language_for(None), "en");
    }
    #[test]
    fn embedded_catalogs_name_themselves_and_translate_known_keys() {
        let english: HashMap<String, String> = serde_json::from_str(include_str!("../locales/en.json")).unwrap();
        assert_eq!(language("en").tr("Головна"), "Home");
        assert_eq!(language("uk").tr("Головна"), "Головна");
        for Language { code, name, catalog, .. } in &LANGUAGES[2..] {
            let catalog: HashMap<String, String> = serde_json::from_str(catalog).unwrap();
            assert_eq!(catalog["_language_name"], *name, "{code}");
            assert_ne!(catalog["Підготовка"], english["Підготовка"], "{code}");
            for (key, text) in catalog.iter().filter(|(key, _)| *key != "_language_name") {
                assert!(english.contains_key(key), "{code}: зайвий ключ {key}");
                assert!(!text.trim().is_empty(), "{code}: порожній переклад {key}");
                let fields = |text: &str| {
                    let mut fields: Vec<_> = tokens(text)
                        .unwrap_or_else(|| panic!("{code}: {text}"))
                        .into_iter()
                        .filter_map(|t| match t { Token::Field(name, _) => Some(name), Token::Text(_) => None })
                        .collect();
                    fields.sort();
                    fields.dedup();
                    fields
                };
                if key.contains('{') {
                    assert_eq!(fields(key), fields(text), "{code}: {key}");
                }
            }
        }
    }
    #[test]
    fn missing_strings_fall_back_to_english_and_packs_override_key_by_key() {
        let packs = std::env::temp_dir().join(format!("slicenv-packs-{}", std::process::id()));
        std::fs::create_dir_all(&packs).unwrap();
        std::fs::write(packs.join("de.json"), r#"{"Головна": "Zuhause", "Готово": ""}"#).unwrap();
        std::fs::write(packs.join("ru.json"), r#"{"_language_name": "Тест", "Головна": "Тест"}"#).unwrap();
        std::fs::write(packs.join("es.json"), "не JSON").unwrap();
        let german = Current::load("de", &packs).unwrap();
        assert_eq!(german.tr("Головна"), "Zuhause");
        assert_eq!(german.tr("Підготовка"), language("de").tr("Підготовка"));
        // Порожнє в пакеті — як відсутнє.
        assert_eq!(german.tr("Готово"), language("de").tr("Готово"));
        assert_eq!(german.tr("Рядок без перекладу"), "Рядок без перекладу");
        // Зламаний пакет не забирає вшитої мови.
        assert_eq!(Current::load("es", &packs).unwrap().tr("Підготовка"), language("es").tr("Підготовка"));
        let own = Current::load("ru", &packs).unwrap();
        assert_eq!((own.tr("Головна"), own.tr("Підготовка")), ("Тест".into(), language("en").tr("Підготовка")));
        assert!(Current::load("it", &packs).is_err());
        let codes: Vec<_> = languages_in(&packs).into_iter().map(|(code, _)| code).collect();
        assert_eq!(codes, ["uk", "en", "de", "es", "fr", "pt-BR", "zh-CN", "ru"]);
        assert!(!languages_in(Path::new("/nonexistent")).iter().any(|(code, _)| code == "ru"));
        std::fs::remove_dir_all(&packs).unwrap();
        // Ланцюжок: ключа немає в каталозі мови — англійська.
        let english = language("en");
        let catalog: HashMap<String, String> = serde_json::from_str(embedded("fr").unwrap().catalog).unwrap();
        if let Some(key) = english.strings.keys().find(|key| !catalog.contains_key(*key)) {
            assert_eq!(language("fr").tr(key), english.tr(key));
        }
    }
    #[test]
    fn numbers_percents_and_plurals_follow_the_language() {
        for (code, number, percent) in [
            ("uk", "3,7", "12,5 %"), ("de", "3,7", "12,5 %"), ("es", "3,7", "12,5 %"), ("fr", "3,7", "12,5 %"),
            ("pt-BR", "3,7", "12,5%"), ("en", "3.7", "12.5%"), ("zh-CN", "3.7", "12.5%"),
        ] {
            let language = language(code);
            assert_eq!(language.decimal("3.7"), number, "{code}");
            assert_eq!(language.decimal("2.5.0"), "2.5.0", "{code}");
            assert_eq!(language.percent("12.5"), percent, "{code}");
        }
        let forms = |code| [0, 1, 2, 5, 21].map(|n| language(code).plural(n, "one", "few", "many"));
        assert_eq!(forms("uk"), ["many", "one", "few", "many", "one"]);
        for code in ["en", "de", "es"] {
            assert_eq!(forms(code), ["many", "one", "many", "many", "many"], "{code}");
        }
        for code in ["fr", "pt-BR"] {
            assert_eq!(forms(code), ["one", "one", "many", "many", "many"], "{code}");
        }
        assert_eq!(forms("zh-CN"), ["many"; 5]);
    }
    #[test]
    fn templates_and_rendered_errors_use_the_decimal_mark_of_the_language() {
        let template = "Шар {n} · {z:.2} мм";
        let error = "Вимірювальний шаблон {n} на висоті {z:.2} мм";
        for (code, layer) in [("de", "Schicht 1.5 · 0,25 mm"), ("zh-CN", "第 1.5 层 · 0.25 mm")] {
            let mut language = language(code);
            let target = layer.replace("1.5", "{n}").replace("0,25", "{z:.2}").replace("0.25", "{z:.2}");
            language.strings.insert(template.into(), target.clone());
            language.strings.insert(error.into(), target);
            // {n} без десяткових знаків — чужий текст, не число.
            assert_eq!(language.formatted(template, "Шар 1.5 · 0.25 мм"), layer, "{code}");
            for z in ["0.25", "0,25"] {
                assert_eq!(language.rendered(&format!("Вимірювальний шаблон 1.5 на висоті {z} мм")), layer, "{code}");
            }
            assert_eq!(language.rendered("Невідомий текст"), "Невідомий текст");
        }
        // Шаблон без перекладу: число все одно з комою.
        assert_eq!(language("de").formatted("{:.1} кг тесту", "3.7 кг тесту"), "3,7 кг тесту");
        assert_eq!(language("en").formatted("{:.1} кг тесту", "3.7 кг тесту"), "3.7 кг тесту");
    }
    #[test]
    fn language_paths_are_valid() {
        for invalid in ["../en", "/tmp/en", "", "a/b", "."] {
            assert!(!valid_code(invalid));
        }
        assert!(valid_code("pt-BR"));
    }
}
