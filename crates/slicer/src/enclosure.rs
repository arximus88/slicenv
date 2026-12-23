//! Чи відкритий принтер. Рушій попереджає `bed_temperature_too_high_than_filament` щоразу, коли
//! температура столу не нижча за температуру розм’якшення філаменту (`temperature_vitrification`),
//! і не дивиться на принтер. Порада ж (відчинити дверцята, зняти скло) має сенс лише в закритому.
use std::path::Path;

use serde_json::{Map, Value};

use crate::{SliceWarning, engine::Engine};

const BED_TOO_HOT: &str = "bed_temperature_too_high_than_filament";
/// Коли в рушія немає `resources/printers` (AppImage) чи самої моделі. З тих самих файлів Bambu.
const OPEN: &[&str] = &["Bambu Lab A1", "Bambu Lab A1 mini", "Bambu Lab A2L", "Bambu Lab P1P"];

/// Прибирає попередження про гарячий стіл для принтера, про який відомо, що він відкритий.
/// Невідомий принтер попередження зберігає.
pub(crate) fn drop_irrelevant(warnings: &mut Vec<SliceWarning>, engine: &Engine, settings: &Map<String, Value>) {
    if warnings.iter().any(|w| w.engine_code() == Some(BED_TOO_HOT)) && is_open(engine, settings) {
        warnings.retain(|w| w.engine_code() != Some(BED_TOO_HOT));
    }
}

fn is_open(engine: &Engine, settings: &Map<String, Value>) -> bool {
    let Some(model) = settings.get("printer_model").and_then(Value::as_str).filter(|m| !m.is_empty()) else {
        return false;
    };
    // Там само, де `PresetStore::open_for_engine` шукає `resources/profiles`.
    let binary = std::fs::canonicalize(&engine.path).unwrap_or_else(|_| engine.path.clone());
    let dirs = binary.ancestors().skip(1).take(2);
    dirs.flat_map(|dir| [dir.join("resources/printers"), dir.join("Resources/printers")])
        .find_map(|printers| enclosed(&printers, model))
        .map_or_else(|| OPEN.contains(&model), |enclosed| !enclosed)
}

/// `printer_is_enclosed` моделі з `resources/printers/*.json` рушія; `None` — моделі там немає.
fn enclosed(printers: &Path, model: &str) -> Option<bool> {
    std::fs::read_dir(printers).ok()?.flatten().find_map(|file| {
        let path = file.path();
        if path.extension().is_none_or(|e| e != "json") {
            return None;
        }
        let json: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        // Верхній рівень — версії прошивки; назва й ознака бувають лише в базовій.
        let versions = json.as_object()?;
        versions
            .values()
            .any(|v| v["display_name"] == model)
            .then(|| versions.values().find_map(|v| flag(v, "printer_is_enclosed")))?
    })
}

fn flag(value: &Value, key: &str) -> Option<bool> {
    let map = value.as_object()?;
    map.get(key).and_then(Value::as_bool).or_else(|| map.values().find_map(|v| flag(v, key)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineKind;

    fn kept(engine: &Engine, model: &str) -> bool {
        let settings = serde_json::json!({"printer_model": model});
        let mut warnings = vec![SliceWarning::Engine(BED_TOO_HOT.into()), SliceWarning::Engine("floating cantilever".into())];
        drop_irrelevant(&mut warnings, engine, settings.as_object().unwrap());
        assert!(warnings.iter().any(|w| w.engine_code().is_none()), "інші попередження лишаються");
        warnings.len() == 2
    }

    #[test]
    fn open_printers_do_not_warn_about_a_hot_bed() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine { kind: EngineKind::Orca, path: dir.path().join("AppRun") };
        // Без файлів рушія — вбудований перелік.
        assert!(!kept(&engine, "Bambu Lab A1"));
        assert!(kept(&engine, "Bambu Lab P1S"));
        assert!(kept(&engine, "Невідомий") && kept(&engine, ""));

        let printers = dir.path().join("resources/printers");
        std::fs::create_dir_all(&printers).unwrap();
        for (file, model, enclosed) in [("a.json", "Новий відкритий", false), ("b.json", "Bambu Lab P1S", true)] {
            let json = serde_json::json!({"00.00.00.00": {"display_name": model, "print": {}, "printer_is_enclosed": enclosed}, "01.02.00.00": {}});
            std::fs::write(printers.join(file), json.to_string()).unwrap();
        }
        std::fs::write(printers.join("c.json"), "{").unwrap();
        assert!(!kept(&engine, "Новий відкритий"));
        assert!(kept(&engine, "Bambu Lab P1S"));
        assert!(!kept(&engine, "Bambu Lab A1"), "моделі немає у файлах — вбудований перелік");
    }
}
