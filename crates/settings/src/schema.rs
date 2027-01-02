use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slicer::Kind;

use crate::words::Words;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum PresetType {
    #[serde(alias = "print")]
    Process,
    Filament,
    #[serde(alias = "printer")]
    Machine,
}

impl From<Kind> for PresetType {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Machine => Self::Machine,
            Kind::Process => Self::Process,
            Kind::Filament => Self::Filament,
        }
    }
}

impl From<PresetType> for Kind {
    fn from(kind: PresetType) -> Self {
        match kind {
            PresetType::Machine => Self::Machine,
            PresetType::Process => Self::Process,
            PresetType::Filament => Self::Filament,
        }
    }
}

impl PresetType {
    pub fn directory(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Process => "process",
            Self::Filament => "filament",
        }
    }

    pub fn settings_id(self) -> &'static str {
        match self {
            Self::Machine => "printer_settings_id",
            Self::Process => "print_settings_id",
            Self::Filament => "filament_settings_id",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OptionType {
    Float,
    Floats,
    Int,
    Ints,
    Bool,
    Bools,
    String,
    Strings,
    Percent,
    Percents,
    FloatOrPercent,
    FloatsOrPercents,
    Enum,
    Enums,
    Point,
    Points,
    Point3,
    PointsGroups,
}

impl OptionType {
    pub fn scalar(self) -> Self {
        match self {
            Self::Floats => Self::Float,
            Self::Ints => Self::Int,
            Self::Bools => Self::Bool,
            Self::Strings => Self::String,
            Self::Percents => Self::Percent,
            Self::FloatsOrPercents => Self::FloatOrPercent,
            Self::Enums => Self::Enum,
            Self::Points => Self::Point,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Simple,
    Advanced,
    Expert,
    Develop,
}

/// Metadata language. Missing strings of every other language fall back to the English source.
/// Українські поля лежать у самій схемі (`uk`), решта мов — у [`Words`], який читає лише
/// вибрану.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    En,
    Uk,
    De,
    Es,
    Fr,
    PtBr,
    ZhCn,
}

/// Smallest config unit that accepts the setting. Region settings can be applied
/// to parts/modifier volumes as well as whole objects; object settings affect a
/// whole object's slicing. Global settings belong to the print/preset.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Object,
    Region,
    #[default]
    Global,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct LocalizedOption {
    pub label: String,
    pub full_label: String,
    pub tooltip: String,
    pub sidetext: String,
    pub category: String,
    pub enum_labels: Vec<String>,
}

/// Ланцюжок мов поля: вивірений переклад схеми → власний переклад Slicenv → англійська.
/// Каталог `.mo` установленого рушія потрапляє в першу ланку: `fill_ukrainian` заповнює
/// лише порожні `uk`-поля, а `own_uk` читається лише тоді, коли `uk` досі порожній.
fn localized<'a>(english: &'a str, ukrainian: &'a str, own: &'a str) -> &'a str {
    if !ukrainian.is_empty() {
        ukrainian
    } else if !own.is_empty() {
        own
    } else {
        english
    }
}

/// Людські слова про параметр: `schema/plain.json`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlainText {
    /// Коротший за переклад рушія: довгий у вузькій панелі обрізався до нерозрізненного.
    pub label_uk: String,
    /// На що впливає: міцність, час, вигляд, чи прилипне деталь.
    pub effect_uk: String,
    pub effect_en: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct OptionDef {
    #[serde(rename = "type")]
    pub kind: OptionType,
    pub label: String,
    pub full_label: String,
    pub tooltip: String,
    pub sidetext: String,
    pub category: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub enum_values: Vec<String>,
    pub enum_labels: Vec<String>,
    pub default: Value,
    pub mode: Mode,
    pub gui_type: String,
    pub multiline: bool,
    pub nullable: bool,
    pub vector: bool,
    pub per_extruder: bool,
    pub per_filament: bool,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub uk: LocalizedOption,
    /// Власний переклад Slicenv (`schema/uk-slicenv.json`): третє джерело української
    /// після вивіреного `uk` схеми й каталогу `.mo` установленого рушія, останнє перед
    /// англійською. `Schema::load*` заповнює його лише там, де `uk` порожній, і лише
    /// з непорожнього англійського джерела (переклад перекладає щось наявне).
    #[serde(default)]
    pub own_uk: LocalizedOption,
    /// Коротший підпис і речення «на що впливає» (`schema/plain.json`), наші слова обома мовами.
    #[serde(skip)]
    pub plain: PlainText,
    /// Ключ параметра: за ним шукаються власні переклади Slicenv у [`Words`].
    #[serde(skip)]
    pub key: String,
    /// Мови, крім української й англійської.
    #[serde(skip)]
    pub words: Arc<Words>,
    /// `print_config_def` or `bambu_compatibility`; the latter is preserved legacy data.
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub source_note: String,
    #[serde(default)]
    pub documentation_url: Option<String>,
}

impl OptionDef {
    pub fn label(&self, locale: Locale) -> &str {
        let short = match locale {
            Locale::En => None,
            Locale::Uk => Some(self.plain.label_uk.as_str()).filter(|s| !s.is_empty()),
            _ => self.words.plain(locale, &self.key).map(|p| p.label.as_str()).filter(|s| !s.is_empty()),
        };
        short.unwrap_or_else(|| self.engine_label(locale))
    }
    /// На що параметр впливає — одне-два речення без термінів; порожньо, якщо ще не написано.
    pub fn effect(&self, locale: Locale) -> &str {
        match locale {
            Locale::En => &self.plain.effect_en,
            Locale::Uk => &self.plain.effect_uk,
            _ => self
                .words
                .plain(locale, &self.key)
                .map(|p| p.effect.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&self.plain.effect_en),
        }
    }
    /// Поле мовою `locale`: українські джерела схеми або [`Words`]; немає — англійська.
    fn field<'a>(
        &'a self,
        locale: Locale,
        english: &'a str,
        pick: impl Fn(&'a LocalizedOption) -> Option<&'a str>,
    ) -> &'a str {
        match locale {
            Locale::En => english,
            Locale::Uk => localized(english, pick(&self.uk).unwrap_or_default(), pick(&self.own_uk).unwrap_or_default()),
            _ if english.is_empty() => english,
            _ => self
                .words
                .get(locale, english)
                .or_else(|| self.words.own(locale, &self.key).and_then(pick).filter(|s| !s.is_empty()))
                .unwrap_or(english),
        }
    }
    /// Підпис, як у самому рушії: за ним параметр шукають ті, хто прийшов з Bambu Studio.
    pub fn engine_label(&self, locale: Locale) -> &str {
        self.field(locale, &self.label, |o| Some(&o.label))
    }
    pub fn full_label(&self, locale: Locale) -> &str {
        self.field(locale, &self.full_label, |o| Some(&o.full_label))
    }
    pub fn tooltip(&self, locale: Locale) -> &str {
        self.field(locale, &self.tooltip, |o| Some(&o.tooltip))
    }
    pub fn sidetext(&self, locale: Locale) -> &str {
        self.field(locale, &self.sidetext, |o| Some(&o.sidetext))
    }
    pub fn category(&self, locale: Locale) -> &str {
        self.field(locale, &self.category, |o| Some(&o.category))
    }
    pub fn enum_label(&self, index: usize, locale: Locale) -> Option<&str> {
        self.enum_labels
            .get(index)
            .map(|english| self.field(locale, english, |o| o.enum_labels.get(index).map(String::as_str)))
    }
    pub fn enum_labels(&self, locale: Locale) -> impl Iterator<Item = &str> {
        (0..self.enum_labels.len()).map(move |i| self.enum_label(i, locale).unwrap())
    }
    pub fn can_override_object(&self) -> bool {
        self.scope != Scope::Global
    }
    pub fn can_override_part(&self) -> bool {
        self.scope == Scope::Region
    }
    pub fn documentation_url(&self) -> Option<&str> {
        self.documentation_url.as_deref()
    }
    /// Returns the localized tooltip if present, otherwise falls back to full_label, then label.
    pub fn description(&self, locale: Locale) -> &str {
        let tt = self.tooltip(locale);
        if !tt.is_empty() {
            tt
        } else {
            let fl = self.full_label(locale);
            if !fl.is_empty() {
                fl
            } else {
                self.label(locale)
            }
        }
    }
    /// Returns a bounded description clamped to `max_chars`, respecting UTF-8 boundaries.
    pub fn bounded_description(&self, max_chars: usize, locale: Locale) -> &str {
        let text = self.description(locale);
        if text.chars().count() <= max_chars {
            return text;
        }
        let boundary = text
            .char_indices()
            .take(max_chars)
            .last()
            .map(|(idx, c)| idx + c.len_utf8())
            .unwrap_or(text.len());
        &text[..boundary]
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Page {
    pub title: String,
    #[serde(default)]
    pub title_uk: String,
    pub icon: String,
    pub groups: Vec<Group>,
    #[serde(skip)]
    pub words: Arc<Words>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Group {
    pub title: String,
    #[serde(default)]
    pub title_uk: String,
    pub icon: String,
    pub lines: Vec<Line>,
    #[serde(skip)]
    pub words: Arc<Words>,
}

/// Назва сторінки чи групи: мови, крім української, — з каталогів [`Words`].
fn title<'a>(english: &'a str, ukrainian: &'a str, words: &'a Words, locale: Locale) -> &'a str {
    match locale {
        Locale::En => english,
        Locale::Uk => localized(english, ukrainian, ""),
        _ => words.get(locale, english).unwrap_or(english),
    }
}

impl Page {
    pub fn title(&self, locale: Locale) -> &str {
        title(&self.title, &self.title_uk, &self.words, locale)
    }
}

impl Group {
    pub fn title(&self, locale: Locale) -> &str {
        title(&self.title, &self.title_uk, &self.words, locale)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Line {
    pub options: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Schema {
    pub options: BTreeMap<String, OptionDef>,
    pub layout: BTreeMap<PresetType, Vec<Page>>,
}

impl Schema {
    pub fn load() -> Result<Self> {
        Self::build(
            serde_json::from_str(include_str!("../schema/options.json"))?,
            serde_json::from_str(include_str!("../schema/layout.json"))?,
        )
    }

    pub fn load_orca() -> Result<Self> {
        let mut options: BTreeMap<String, OptionDef> =
            serde_json::from_str(include_str!("../schema-orca/options.json"))?;
        add_orca_legacy_filament_keys(&mut options);
        Self::build(
            options,
            serde_json::from_str(include_str!("../schema-orca/layout.json"))?,
        )
    }

    /// Параметри OrcaSlicer і ті, які має лише програма Blood власного рушія
    /// ([`slicer::own_engine::BLOOD_ONLY`]): у профілях і в самому OrcaSlicer їх немає.
    pub fn load_blood() -> Result<Self> {
        let mut options: BTreeMap<String, OptionDef> =
            serde_json::from_str(include_str!("../schema-orca/options.json"))?;
        add_orca_legacy_filament_keys(&mut options);
        options.extend(serde_json::from_str::<BTreeMap<String, OptionDef>>(include_str!("../schema-blood/options.json"))?);
        let mut layout: BTreeMap<PresetType, Vec<Page>> =
            serde_json::from_str(include_str!("../schema-orca/layout.json"))?;
        for (key, after) in [("roof_span", "sparse_infill_pattern"), ("travel_around", "max_travel_detour_distance")] {
            let mut groups = layout.values_mut().flatten().flat_map(|page| &mut page.groups);
            let place = groups.find_map(|group| {
                let line = group.lines.iter().position(|line| line.options.iter().any(|o| o == after))?;
                Some((group, line + 1))
            });
            let (group, at) = place.with_context(|| format!("no {after} in the OrcaSlicer layout"))?;
            group.lines.insert(at, Line { options: vec![key.into()] });
        }
        Self::build(options, layout)
    }

    /// Українські джерела поля, від сильнішого до слабшого:
    /// 1. вивірений `uk` схеми (BambuStudio_uk.po, `tools/generate.py`);
    /// 2. каталог `.mo` установленого рушія (`fill_ukrainian`) — слова самого рушія
    ///    його власної версії, тому він вище за наш файл;
    /// 3. власний файл Slicenv `schema/uk-slicenv.json` → `own_uk`;
    /// 4. англійська.
    fn build(
        mut options: BTreeMap<String, OptionDef>,
        layout: BTreeMap<PresetType, Vec<Page>>,
    ) -> Result<Self> {
        let own: BTreeMap<String, LocalizedOption> =
            serde_json::from_str(include_str!("../schema/uk-slicenv.json"))
                .context("schema/uk-slicenv.json — власний файл перекладів Slicenv")?;
        for (key, entry) in &own {
            let Some(def) = options.get_mut(key) else { continue };
            take_own(&mut def.own_uk.label, &def.label, &def.uk.label, &entry.label);
            take_own(&mut def.own_uk.full_label, &def.full_label, &def.uk.full_label, &entry.full_label);
            take_own(&mut def.own_uk.tooltip, &def.tooltip, &def.uk.tooltip, &entry.tooltip);
            take_own(&mut def.own_uk.sidetext, &def.sidetext, &def.uk.sidetext, &entry.sidetext);
            take_own(&mut def.own_uk.category, &def.category, &def.uk.category, &entry.category);
            if def.own_uk.enum_labels.len() < def.enum_labels.len() {
                def.own_uk.enum_labels.resize(def.enum_labels.len(), String::new());
            }
            for (i, english) in def.enum_labels.iter().enumerate() {
                let uk = def.uk.enum_labels.get(i).map(String::as_str).unwrap_or_default();
                if let Some(translated) = entry.enum_labels.get(i) {
                    take_own(&mut def.own_uk.enum_labels[i], english, uk, translated);
                }
            }
        }
        let plain: BTreeMap<String, PlainText> =
            serde_json::from_str(include_str!("../schema/plain.json")).context("schema/plain.json — людські слова про параметри")?;
        for (key, text) in plain {
            if let Some(def) = options.get_mut(&key) {
                def.plain = text;
            }
        }
        for (key, def) in &mut options {
            def.key.clone_from(key);
        }
        let mut schema = Self { options, layout };
        schema.set_words(Arc::new(Words::default()));
        schema.unescape_percent();
        Ok(schema)
    }

    /// Каталоги решти мов: свої для кожного встановленого рушія ([`Words::for_engine`]).
    pub fn set_words(&mut self, words: Arc<Words>) {
        for def in self.options.values_mut() {
            def.words = words.clone();
        }
        for page in self.layout.values_mut().flatten() {
            page.words = words.clone();
            for group in &mut page.groups {
                group.words = words.clone();
            }
        }
    }

    /// Частина перекладів рушія зберігає `%%` від printf, хоча англійський текст уже має `%`:
    /// людина бачила «100%%».
    pub(crate) fn unescape_percent(&mut self) {
        for def in self.options.values_mut() {
            for (english, uk) in [
                (&def.label, &mut def.uk.label),
                (&def.full_label, &mut def.uk.full_label),
                (&def.tooltip, &mut def.uk.tooltip),
            ] {
                if uk.contains("%%") && !english.contains("%%") {
                    *uk = uk.replace("%%", "%");
                }
            }
        }
    }

    /// Вид профілю, на сторінках якого стоїть параметр. `None` — у вікні його немає.
    pub fn owner(&self, key: &str) -> Option<PresetType> {
        self.layout.iter().find_map(|(kind, pages)| {
            let mut lines = pages.iter().flat_map(|p| &p.groups).flat_map(|g| &g.lines);
            lines.any(|line| line.options.iter().any(|o| o == key)).then_some(*kind)
        })
    }

    pub fn pages(&self, kind: PresetType) -> &[Page] {
        self.layout
            .get(&kind)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn documentation_url(&self, key: &str) -> Option<&str> {
        self.options
            .get(key)
            .and_then(|opt| opt.documentation_url.as_deref())
    }

    pub fn help_url(&self, key: &str) -> Option<&str> {
        self.documentation_url(key)
    }

    pub fn missing_layout_keys(&self) -> Vec<&str> {
        let mut keys: Vec<_> = self
            .layout
            .values()
            .flatten()
            .flat_map(|p| &p.groups)
            .flat_map(|g| &g.lines)
            .flat_map(|l| &l.options)
            .filter(|key| !self.options.contains_key(*key))
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }
}

/// Заповнює поле `own_uk` з власного файла Slicenv лише там, де вивіреного `uk` немає,
/// і лише з непорожнього англійського джерела: переклад без джерела ніколи не показався б.
fn take_own(slot: &mut String, english: &str, uk: &str, translated: &str) {
    if !english.is_empty() && uk.is_empty() && !translated.is_empty() {
        *slot = translated.to_owned();
    }
}

/// Каталог Orca згенеровано з гілки, де `wall_filament`, `sparse_infill_filament` і
/// `solid_infill_filament` уже перейменовано на `*_filament_id` (min 0). Але проєкти Bambu Studio
/// приносять саме старі ключі, а OrcaSlicer ≤ 2.3 (стабільні збірки 2025 року) приймає їх лише
/// з min 1 — без цих описів перевірка сумісності вважала б їх «невідомими» й пропускала нуль,
/// на якому рушій падає з −18. Опис береться з нового ключа, межа — від Orca ≤ 2.3; значення 1
/// коректне для всіх версій (див. `slicer::ORCA_LEGACY_FILAMENT_KEYS`). У layout їх немає.
fn add_orca_legacy_filament_keys(options: &mut BTreeMap<String, OptionDef>) {
    for (legacy, current) in slicer::ORCA_LEGACY_FILAMENT_KEYS {
        let Some(def) = options.get(*current) else {
            continue;
        };
        let mut def = def.clone();
        def.min = Some(1.);
        def.default = Value::from(1);
        def.origin = "orca_legacy".into();
        def.source_note = format!(
            "OrcaSlicer ≤ 2.3: ціле ≥ 1, 1 — типовий філамент; з 2.4 `handle_legacy` переносить у {current} (1 → 0)."
        );
        options.entry((*legacy).into()).or_insert(def);
    }
}
