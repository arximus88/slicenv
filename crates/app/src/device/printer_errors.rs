//! Коди помилок принтера людською мовою. Паузи, які поставила людина чи сам файл, — не помилки.
//!
//! Тексти решти кодів Slicenv не має: бере їх з ресурсів установленої Bambu Studio (англійською).

use std::{collections::HashMap, path::Path, sync::OnceLock};

/// Пауза, а не помилка: її пояснення.
pub(super) fn pause(code: i64) -> Option<&'static str> {
    match code as u32 {
        0x0300_8013 => Some("Друк призупинив користувач."),
        0x0300_8001 => Some("Друк призупинила команда паузи у файлі."),
        _ => None,
    }
}

/// Код так, як його показує принтер: `0300-8013`.
pub(super) fn short(code: i64) -> String {
    let code = code as u32;
    format!("{:04X}-{:04X}", code >> 16, code & 0xFFFF)
}

/// Опис коду з ресурсів Bambu Studio, якщо вона встановлена менеджером рушіїв.
pub(super) fn text(code: i64) -> Option<&'static str> {
    static TEXTS: OnceLock<HashMap<u32, String>> = OnceLock::new();
    let texts = TEXTS.get_or_init(|| {
        let versions = std::fs::read_dir(paths::data_dir().join("engines/bambu")).into_iter().flatten().flatten();
        let mut dirs: Vec<_> = versions.map(|e| e.path().join("resources/hms")).filter(|d| d.is_dir()).collect();
        dirs.sort();
        dirs.last().map(|dir| read(dir)).unwrap_or_default()
    });
    texts.get(&(code as u32)).map(String::as_str)
}

/// Файли `hms_en_<серія>.json` різних моделей; той самий код описано в них однаково.
fn read(dir: &Path) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with("hms_en_") {
            continue;
        }
        let Some(json) = std::fs::read(entry.path()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else {
            continue;
        };
        for item in json["data"]["device_error"]["en"].as_array().into_iter().flatten() {
            let code = item["ecode"].as_str().and_then(|c| u32::from_str_radix(c, 16).ok());
            if let (Some(code), Some(text)) = (code, item["intro"].as_str().map(str::trim).filter(|t| !t.is_empty())) {
                out.entry(code).or_insert_with(|| text.to_owned());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_is_not_an_error_and_texts_come_from_the_engine() {
        assert!(pause(0x0300_8013).is_some() && pause(0x0300_800B).is_none());
        assert_eq!(short(0x0300_8013), "0300-8013");
        let dir = tempfile::tempdir().unwrap();
        let body = |intro: &str| format!(r#"{{"data":{{"device_error":{{"en":[{{"ecode":"0300800B","intro":"{intro}"}}]}}}}}}"#);
        std::fs::write(dir.path().join("hms_en_239.json"), body("The cutter is stuck.")).unwrap();
        std::fs::write(dir.path().join("hms_en_093.json"), body("")).unwrap();
        std::fs::write(dir.path().join("hms_de_239.json"), body("nein")).unwrap();
        std::fs::write(dir.path().join("hms_en_bad.json"), "{").unwrap();
        assert_eq!(read(dir.path()).get(&0x0300_800B).map(String::as_str), Some("The cutter is stuck."));
    }
}
