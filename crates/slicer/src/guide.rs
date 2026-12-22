//! Каталог філаментів Bambu Lab: властивості матеріалів, умови друку й кольори.
//!
//! Властивості — «Bambu Filament Guide» (PDF на сторінках філаментів, редакція листопада 2026),
//! кольори — `filaments_color_codes.json` Bambu Studio 2.7.1 і сторінка магазину (порядок
//! кольорів та кілька новіших без назви). Дані вшиті (`assets/filament-guide.json`): каталог
//! працює без мережі й без рушія Bambu.

use std::sync::LazyLock;

use serde::Deserialize;

use crate::filament_key;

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
        Ok(Self { name: parts.remove(0), hex: parts })
    }
}

/// Матеріал каталогу. Чого виробник не наводить — `None`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideFilament {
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
    pub nozzle_temp: [u16; 2],
    pub max_speed: u16,
    /// Обдув деталі, %.
    pub fan: [u8; 2],
    /// Пластина й межі температури столу, °C.
    pub plates: Vec<(String, u16, u16)>,
    pub glue: Glue,
    /// Сушильна шафа: °C від–до, годин від–до.
    pub drying: [u16; 4],
    /// Сушити перед друком обов’язково.
    pub dry_first: bool,
    /// Потрібна закрита камера.
    pub enclosure: bool,
    /// Друкувати з осушувачем.
    pub dry_box: bool,
    pub ams: bool,
    /// Лише загартоване сопло.
    pub hardened_nozzle: bool,
    /// Найменше сопло, мм.
    pub min_nozzle: f32,
    pub colors: Vec<GuideColor>,
}

impl GuideFilament {
    /// Чи профіль `preset` («Bambu PLA Basic @BBL A1») — цей матеріал. Рушії пишуть назви
    /// трохи по-різному: «ASA-Aero», «Support For PLA».
    pub fn matches(&self, preset: &str) -> bool {
        filament_key(preset).strip_prefix("Bambu ").is_some_and(|key| plain(key) == plain(&self.name))
    }
}

fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric() || *c == '+').flat_map(char::to_lowercase).collect()
}

/// Каталог у порядку довідника.
pub fn filament_guide() -> &'static [GuideFilament] {
    static GUIDE: LazyLock<Vec<GuideFilament>> =
        LazyLock::new(|| serde_json::from_str(include_str!("../assets/filament-guide.json")).expect("вшитий каталог філаментів"));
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
