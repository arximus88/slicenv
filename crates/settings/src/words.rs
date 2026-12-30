//! Підписи й підказки параметрів мовами, яких немає в самій схемі (усі, крім англійської й
//! української). Ключ — англійський текст рушія, як у gettext. Джерела, від сильнішого до
//! слабшого:
//! 1. каталог `.mo` установленого рушія — слова його власної версії;
//! 2. вшитий `schema/engine-i18n/<код>.json.gz` — вибірка з перекладів OrcaSlicer і Bambu
//!    Studio (`tools/engine_i18n.py`): рушій без каталогу поруч (AppImage) або старіший за схему;
//! 3. власний файл Slicenv `schema/locales/<код>.json`;
//! 4. англійська.
//!
//! Мова читається, коли її вперше показують: решта каталогів лишаються стисненими.
use std::{
    collections::{BTreeMap, HashMap},
    io::Read as _,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context as _, Result};
use serde::Deserialize;

use crate::{Locale, LocalizedOption, mo};

/// Тексти Slicenv однією мовою: ті самі формати, що `uk-slicenv.json` і `plain.json`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Own {
    /// Як `uk-slicenv.json`: те, чого немає в перекладах рушіїв.
    pub options: BTreeMap<String, LocalizedOption>,
    /// Як `plain.json`: коротший підпис і «на що впливає».
    pub plain: BTreeMap<String, Plain>,
    /// Назви сторінок і груп, яких немає в перекладах рушіїв: англійська → переклад.
    pub titles: HashMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plain {
    pub label: String,
    pub effect: String,
}

#[derive(Debug, Default)]
struct Language {
    strings: HashMap<String, String>,
    own: Own,
}

#[derive(Debug, Default)]
pub struct Words {
    binary: Option<PathBuf>,
    languages: [OnceLock<Language>; 5],
}

/// Місце мови в [`Words::languages`], тека `.mo` рушія, вшитий каталог і файл Slicenv.
struct Source {
    index: usize,
    engine: &'static str,
    catalog: &'static [u8],
    own: &'static str,
}

fn source(locale: Locale) -> Option<Source> {
    macro_rules! source {
        ($index:literal, $engine:literal, $code:literal) => {
            Some(Source {
                index: $index,
                engine: $engine,
                catalog: include_bytes!(concat!("../schema/engine-i18n/", $code, ".json.gz")),
                own: include_str!(concat!("../schema/locales/", $code, ".json")),
            })
        };
    }
    match locale {
        Locale::En | Locale::Uk => None,
        Locale::De => source!(0, "de", "de"),
        Locale::Es => source!(1, "es", "es"),
        Locale::Fr => source!(2, "fr", "fr"),
        Locale::PtBr => source!(3, "pt_BR", "pt-BR"),
        Locale::ZhCn => source!(4, "zh_CN", "zh-CN"),
    }
}

impl Source {
    fn read(&self, binary: Option<&Path>) -> Result<Language> {
        let mut json = String::new();
        flate2::read::GzDecoder::new(self.catalog).read_to_string(&mut json)?;
        let mut strings: HashMap<String, String> = serde_json::from_str(&json)?;
        let own: Own = serde_json::from_str(self.own).context("schema/locales")?;
        for (english, title) in &own.titles {
            strings.entry(english.clone()).or_insert_with(|| title.clone());
        }
        if let Some(binary) = binary {
            strings.extend(mo::engine_catalog(binary, self.engine).into_strings());
        }
        // Те саме, що `Schema::unescape_percent`: «100%%» від printf.
        for (english, text) in &mut strings {
            if text.contains("%%") && !english.contains("%%") {
                *text = text.replace("%%", "%");
            }
        }
        Ok(Language { strings, own })
    }
}

impl Words {
    /// Каталоги рушія за шляхом його бінарника, далі — вшиті.
    pub fn for_engine(binary: &Path) -> Self {
        Self { binary: Some(binary.to_owned()), languages: Default::default() }
    }

    fn language(&self, locale: Locale) -> Option<&Language> {
        let source = source(locale)?;
        Some(self.languages[source.index].get_or_init(|| {
            source.read(self.binary.as_deref()).unwrap_or_else(|e| {
                eprintln!("[i18n] {}: {e:#}", source.engine);
                Language::default()
            })
        }))
    }

    /// Переклад англійського тексту рушія. Для англійської й української — `None`.
    pub fn get(&self, locale: Locale, english: &str) -> Option<&str> {
        if english.trim().is_empty() {
            return None;
        }
        self.language(locale)?.strings.get(english).map(String::as_str)
    }

    pub(crate) fn own(&self, locale: Locale, key: &str) -> Option<&LocalizedOption> {
        self.language(locale)?.own.options.get(key)
    }

    pub(crate) fn plain(&self, locale: Locale, key: &str) -> Option<&Plain> {
        self.language(locale)?.own.plain.get(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Schema;

    const FOREIGN: [Locale; 5] = [Locale::De, Locale::Es, Locale::Fr, Locale::PtBr, Locale::ZhCn];

    #[test]
    fn embedded_catalogs_cover_most_of_both_schemas() {
        for schema in [Schema::load().unwrap(), Schema::load_orca().unwrap()] {
            for locale in FOREIGN {
                let named: Vec<_> = schema.options.values().filter(|d| !d.label.trim().is_empty()).collect();
                let known = named.iter().filter(|d| d.words.get(locale, &d.label).is_some()).count();
                assert!(known * 10 > named.len() * 8, "{locale:?}: {known} з {}", named.len());
                // Українська не підставляється замість відсутнього перекладу.
                for def in &named {
                    let shown = [def.label(locale), def.tooltip(locale), def.effect(locale), def.sidetext(locale)];
                    assert!(!shown.concat().contains(|c| ('а'..='я').contains(&c)), "{locale:?}: {}", def.key);
                    assert!(!def.tooltip(locale).contains("%%") || def.tooltip.contains("%%"), "{locale:?}: {}", def.key);
                }
            }
        }
        let schema = Schema::load_orca().unwrap();
        let height = &schema.options["layer_height"];
        assert_eq!(FOREIGN.map(|l| height.label(l)), ["Schichthöhe", "Altura de la capa", "Hauteur de couche", "Altura da camada", "层高"]);
        assert_eq!(height.label(Locale::En), "Layer height");
        let page = &schema.pages(crate::PresetType::Process)[0];
        assert_eq!((page.title(Locale::De), page.groups[0].title(Locale::Fr)), ("Qualität", "Hauteur de couche"));
    }

    #[test]
    fn own_texts_fill_gaps_and_everything_else_stays_english() {
        let mut schema = Schema::load().unwrap();
        let (label, tooltip) = {
            let def = &schema.options["wall_loops"];
            (def.label.clone(), def.tooltip.clone())
        };
        let own: Own = serde_json::from_str(
            r#"{"options": {"wall_loops": {"label": "Eigene", "tooltip": "Eigene Hilfe"}},
                "plain": {"wall_loops": {"label": "Wände", "effect": "Festigkeit"}, "top_shell_layers": {"label": "Oben"}}}"#,
        )
        .unwrap();
        // Каталог рушія знає лише підпис.
        let strings = HashMap::from([(label.clone(), "Wandschleifen".to_owned())]);
        let words = Words::default();
        words.languages[0].set(Language { strings, own }).unwrap();
        schema.set_words(std::sync::Arc::new(words));
        let def = &schema.options["wall_loops"];
        assert_eq!(def.engine_label(Locale::De), "Wandschleifen");
        assert_eq!(def.tooltip(Locale::De), "Eigene Hilfe");
        assert_eq!((def.label(Locale::De), def.effect(Locale::De)), ("Wände", "Festigkeit"));
        assert_eq!((def.tooltip(Locale::En), def.label(Locale::En)), (tooltip.as_str(), label.as_str()));
        let top = &schema.options["top_shell_layers"];
        assert_eq!((top.label(Locale::De), top.effect(Locale::De)), ("Oben", top.effect(Locale::En)));
        assert_eq!(top.tooltip(Locale::De), top.tooltip);
        assert!(!top.effect(Locale::De).is_empty());
    }

    #[test]
    fn own_files_name_existing_options() {
        let (bambu, orca) = (Schema::load().unwrap(), Schema::load_orca().unwrap());
        for locale in FOREIGN {
            let own: Own = serde_json::from_str(source(locale).unwrap().own).unwrap();
            for key in own.options.keys().chain(own.plain.keys()) {
                assert!(bambu.options.contains_key(key) || orca.options.contains_key(key), "{locale:?}: {key}");
            }
            // Назви значень беруться за номером, тож у схемах обох рушіїв під ним має бути те саме.
            for (key, own) in &own.options {
                let (Some(a), Some(b)) = (bambu.options.get(key), orca.options.get(key)) else { continue };
                for i in (0..own.enum_labels.len()).filter(|i| !own.enum_labels[*i].is_empty()) {
                    if let (Some(a), Some(b)) = (a.enum_labels.get(i), b.enum_labels.get(i)) {
                        assert!(a.eq_ignore_ascii_case(b), "{locale:?}: {key}/{i}: {a} — {b}");
                    }
                }
            }
        }
    }
}
