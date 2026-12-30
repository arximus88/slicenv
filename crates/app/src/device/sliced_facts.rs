//! Що діалог друку знає про нарізаний `.gcode.3mf`: архів читається один раз.
use std::{collections::BTreeMap, io::Read as _, path::Path};

/// Нечитаний або битий файл — усе порожнє: діалог тоді мовчить, а не вигадує.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SlicedFacts {
    /// Тип столу нарізаної пластини, кодом завдання друку ("textured_plate").
    bed_type: Option<String>,
    /// Код моделі принтера, для якої нарізано (`printer_model_id`), напр. `N2S`.
    pub model_id: Option<String>,
    /// Діаметр сопла (`nozzle_diameters`), напр. `0.4`; у багатосоплових — перше значення рядка.
    pub nozzle: Option<String>,
    /// Типи філаменту по слотах (`filament_type`).
    pub filament_types: Vec<String>,
    /// Найвища температура столу за типом; лише для холодних пластин — меж решти не знаємо.
    bed_temps: BTreeMap<&'static str, f64>,
    /// Скільки слотів філаменту в проєкті (довжина `ams_mapping`), щонайменше один.
    slots: usize,
}

impl SlicedFacts {
    /// Те, що каже про себе готовий файл.
    pub fn of(plate: &slicer::sliced::Plate) -> Self {
        let mut types: Vec<String> = Vec::new();
        for kind in plate.filaments.iter().map(|f| &f.kind).filter(|k| !k.is_empty()) {
            if !types.contains(kind) {
                types.push(kind.clone());
            }
        }
        Self {
            bed_type: plate.bed_type.map(str::to_owned),
            model_id: plate.model.clone(),
            nozzle: plate.nozzle.map(|d| d.to_string()),
            filament_types: types,
            bed_temps: plate.bed_type.zip(plate.bed_temp).into_iter().collect(),
            slots: plate.slots,
        }
    }

    pub fn read(gcode_3mf: &Path, plate: u32) -> Self {
        let Some(mut zip) = std::fs::File::open(gcode_3mf).ok().and_then(|file| zip::ZipArchive::new(file).ok()) else {
            return Self::default();
        };
        let mut entry = |name: &str| {
            let mut text = String::new();
            zip.by_name(name).ok()?.read_to_string(&mut text).ok()?;
            Some(text)
        };
        let json = |text: Option<String>| text.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).unwrap_or_default();
        let plate = json(entry(&format!("Metadata/plate_{plate}.json")));
        let info = entry("Metadata/slice_info.config").unwrap_or_default();
        let settings = json(entry("Metadata/project_settings.config"));
        Self {
            bed_type: plate["bed_type"].as_str().map(str::to_owned),
            model_id: slice_info_value(&info, "printer_model_id"),
            nozzle: slice_info_value(&info, "nozzle_diameters"),
            filament_types: strings(&settings["filament_type"]),
            bed_temps: [
                ("cool_plate", ["cool_plate_temp", "cool_plate_temp_initial_layer"]),
                ("textured_cool_plate", ["textured_cool_plate_temp", "textured_cool_plate_temp_initial_layer"]),
            ]
            .into_iter()
            .filter_map(|(bed, keys)| Some((bed, keys.iter().filter_map(|key| hottest(&settings[*key])).reduce(f64::max)?)))
            .collect(),
            slots: settings["filament_settings_id"].as_array().map_or(0, Vec::len),
        }
    }

    /// Тип столу з файлу; немає — вибраний на «Підготовці» (`bed_code`).
    pub fn bed_type(&self, fallback: &str) -> String {
        self.bed_type.clone().unwrap_or_else(|| super::bed_code(fallback).into())
    }

    pub fn bed_temp(&self, bed_type: &str) -> Option<f64> {
        self.bed_temps.get(bed_type).copied()
    }

    pub fn slots(&self) -> usize {
        self.slots.max(1)
    }
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn hottest(value: &serde_json::Value) -> Option<f64> {
    let number = |v: &serde_json::Value| v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_f64());
    value.as_array()?.iter().filter_map(number).reduce(f64::max)
}

/// Значення метаданих `slice_info.config` нарізаної пластини: `key="…" value="…"`,
/// порожнє — як відсутнє.
fn slice_info_value(text: &str, key: &str) -> Option<String> {
    let rest = &text[text.find(&format!(r#"key="{key}""#))?..];
    let rest = &rest[rest.find("value=\"")? + 7..];
    let value = rest[..rest.find('"')?].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_info_value_reads_any_metadata_key() {
        let text = r#"<config><header/><plate><metadata key="index" value="1"/><metadata key="printer_model_id" value="N2S"/><metadata key="nozzle_diameters" value="0.6"/></plate></config>"#;
        assert_eq!(slice_info_value(text, "nozzle_diameters").as_deref(), Some("0.6"));
        assert_eq!(slice_info_value(text, "printer_model_id").as_deref(), Some("N2S"));
        assert_eq!(slice_info_value(text, "outside"), None);
        assert_eq!(slice_info_value("<config/>", "printer_model_id"), None);
        // Порожнє значення — як відсутнє.
        assert_eq!(slice_info_value(r#"<metadata key="x" value=""/>"#, "x"), None);
    }

    fn archive(path: &Path, files: &[(&str, &str)]) {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn everything_comes_from_one_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plate.gcode.3mf");
        archive(&path, &[
            ("Metadata/plate_2.json", r#"{"bed_type":"cool_plate"}"#),
            (
                "Metadata/slice_info.config",
                r#"<config><plate><metadata key="printer_model_id" value="N2S"/><metadata key="nozzle_diameters" value="0.4"/></plate></config>"#,
            ),
            (
                "Metadata/project_settings.config",
                r#"{"filament_type":["PETG","PLA"],"filament_settings_id":["a","b"],"cool_plate_temp":["65"],"cool_plate_temp_initial_layer":["70"],"textured_plate_temp":["45"]}"#,
            ),
        ]);
        let facts = SlicedFacts::read(&path, 2);
        assert_eq!(facts.model_id.as_deref(), Some("N2S"));
        assert_eq!(facts.nozzle.as_deref(), Some("0.4"));
        assert_eq!(facts.filament_types, ["PETG", "PLA"]);
        assert_eq!(facts.slots(), 2);
        assert_eq!(facts.bed_type("High Temp Plate"), "cool_plate");
        // Температура Cool Plate — максимум звичайної й першого шару.
        assert_eq!(facts.bed_temp("cool_plate"), Some(70.));
        // Не Cool Plate — меж не знаємо, поради про температуру нема.
        assert_eq!(facts.bed_temp("textured_plate"), None);
        assert_eq!(facts.bed_temp("supertack_plate"), None);
        // Іншої пластини у файлі немає — тип столу з вибору людини, решта та сама.
        assert_eq!(SlicedFacts::read(&path, 1).bed_type("High Temp Plate"), "hot_plate");
    }

    #[test]
    fn broken_or_missing_file_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.gcode.3mf");
        std::fs::write(&broken, b"not a zip").unwrap();
        for path in [broken, dir.path().join("missing.3mf")] {
            let facts = SlicedFacts::read(&path, 1);
            assert_eq!(facts, SlicedFacts::default());
            assert_eq!(facts.slots(), 1);
            assert_eq!(facts.bed_type("High Temp Plate"), "hot_plate");
            assert_eq!(facts.bed_type("Custom"), "textured_plate");
        }
    }
}
