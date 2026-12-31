//! Каталог філаментів Bambu Lab: властивості матеріалів, умови друку й кольори.
//!
//! Властивості — «Bambu Filament Guide» (PDF на сторінках філаментів, редакція листопада 2026),
//! кольори — `filaments_color_codes.json` Bambu Studio 2.7.1 і сторінка магазину (порядок
//! кольорів та кілька новіших без назви). Дані вшиті (`assets/filament-guide.json`): каталог
//! працює без мережі й без рушія Bambu.

use std::sync::LazyLock;

use serde::Deserialize;

use crate::filament_key;

/// Виробник, чиї дані каталог має повністю.
pub const BAMBU: &str = "Bambu Lab";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Glue {
    None,
    Recommended,
    Required,
    /// Не радять (PLA Pure).
    Avoid,
}

/// Колір філаменту. `hex` — `#RRGGBB`, у прозорих `#RRGGBBAA`; кілька — перехідні й
/// двоколірні нитки. Назва порожня, якщо виробник її в даних не дає.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideColor {
    pub name: String,
    pub hex: Vec<String>,
    /// Пресет «Фото», коли поверхня інша, ніж випливає з назви матеріалу (`@metal` у даних).
    pub finish: Option<String>,
}

impl GuideColor {
    pub fn is_clear(&self) -> bool {
        self.hex[0].len() > 7
    }
}

impl<'de> Deserialize<'de> for GuideColor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut parts = Vec::<String>::deserialize(d)?;
        if parts.len() < 2 {
            return Err(serde::de::Error::custom("колір: назва й щонайменше один hex"));
        }
        let finish = parts.pop_if(|p| p.starts_with('@')).map(|p| p[1..].to_owned());
        if parts.len() < 2 {
            return Err(serde::de::Error::custom("колір без hex"));
        }
        Ok(Self { name: parts.remove(0), hex: parts, finish })
    }
}

/// Матеріал каталогу. Чого виробник не наводить — `None`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideFilament {
    /// Виробник; у даних Bambu Lab поля немає.
    #[serde(default = "bambu")]
    pub brand: String,
    /// Загальний профіль рушія («Generic PLA») для виробників, чиїх профілів рушії не мають.
    pub generic: Option<String>,
    pub name: String,
    /// PLA, PETG, ABS…; `Support` — матеріали підтримок.
    pub material: String,
    /// Ударна в’язкість XY, кДж/м².
    pub toughness: Option<f32>,
    /// Міцність на згин XY, МПа.
    pub strength: Option<f32>,
    /// Модуль згину XY, МПа.
    pub stiffness: Option<f32>,
    /// Ударна в’язкість Z (зчеплення шарів), кДж/м².
    pub layer_adhesion: Option<f32>,
    /// Теплостійкість HDT 0.45 МПа, °C.
    pub heat: Option<f32>,
    /// Насичене водопоглинання (25 °C, 55 %), %.
    pub water: Option<f32>,
    /// Твердість за Шором.
    pub shore: Option<String>,
    pub nozzle_temp: Option<[u16; 2]>,
    pub max_speed: Option<u16>,
    /// Обдув деталі, %.
    pub fan: Option<[u8; 2]>,
    /// Пластина й межі температури столу, °C.
    #[serde(default)]
    pub plates: Vec<(String, u16, u16)>,
    pub glue: Option<Glue>,
    /// Сушильна шафа: °C від–до, годин від–до.
    pub drying: Option<[u16; 4]>,
    /// Сушити перед друком обов’язково.
    #[serde(default)]
    pub dry_first: bool,
    /// Потрібна закрита камера.
    pub enclosure: Option<bool>,
    /// Друкувати з осушувачем.
    #[serde(default)]
    pub dry_box: bool,
    pub ams: Option<bool>,
    /// Лише загартоване сопло.
    #[serde(default)]
    pub hardened_nozzle: bool,
    /// Найменше сопло, мм.
    pub min_nozzle: Option<f32>,
    pub colors: Vec<GuideColor>,
}

impl GuideFilament {
    /// Чи профіль `preset` («Bambu PLA Basic @BBL A1») — цей матеріал. Рушії пишуть назви
    /// трохи по-різному: «ASA-Aero», «Support For PLA».
    pub fn matches(&self, preset: &str) -> bool {
        let key = filament_key(preset);
        if let Some(generic) = &self.generic {
            return key == generic;
        }
        key.strip_prefix("Bambu ").is_some_and(|key| plain(key) == plain(&self.name))
    }
}

fn bambu() -> String {
    BAMBU.to_owned()
}

fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric() || *c == '+').flat_map(char::to_lowercase).collect()
}

/// Каталог у порядку довідника.
pub fn filament_guide() -> &'static [GuideFilament] {
    static GUIDE: LazyLock<Vec<GuideFilament>> =
        LazyLock::new(|| {
            [include_str!("../assets/filament-guide.json"), include_str!("../assets/filament-ua.json")]
                .iter()
                .flat_map(|json| serde_json::from_str::<Vec<GuideFilament>>(json).expect("вшитий каталог філаментів"))
                .collect()
        });
    &GUIDE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_is_complete_and_plausible() {
        let guide = filament_guide();
        assert_eq!(guide.len(), 42);
        for f in guide {
            assert!(f.nozzle_temp[0] < f.nozzle_temp[1] && f.nozzle_temp[1] <= 340, "{}", f.name);
            assert!(!f.plates.is_empty() && f.plates.iter().all(|p| p.1 <= p.2 && p.2 <= 120), "{}", f.name);
            assert!(f.fan[0] <= f.fan[1] && f.fan[1] <= 100 && f.drying[0] >= 50, "{}", f.name);
            for c in &f.colors {
                assert!(c.hex.iter().all(|h| h.starts_with('#') && matches!(h.len(), 7 | 9)), "{}: {c:?}", f.name);
            }
        }
        let petg = guide.iter().find(|f| f.name == "PETG Basic").unwrap();
        assert_eq!((petg.toughness, petg.heat, petg.nozzle_temp), (Some(34.2), Some(71.0), [230, 260]));
        assert_eq!((petg.colors[0].name.as_str(), petg.colors[0].hex[0].as_str()), ("Orange", "#FF671F"));
    }

    #[test]
    fn presets_match_by_material_not_by_prefix() {
        let find = |preset: &str| filament_guide().iter().find(|f| f.matches(preset)).map(|f| f.name.as_str());
        assert_eq!(find("Bambu PLA Silk+ @BBL A1"), Some("PLA Silk+"));
        assert_eq!(find("Bambu PLA Silk @BBL A1"), Some("PLA Silk"));
        assert_eq!(find("Bambu ASA-Aero @BBL X1C"), Some("ASA Aero"));
        assert_eq!(find("Bambu Support For PLA-PETG @BBL A1"), Some("Support for PLA/PETG"));
        assert_eq!(find("Generic PLA @BBL A1"), None);
    }
}
