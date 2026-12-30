//! Що діалог друку знає про нарізаний `.gcode.3mf`: архів читається один раз.
use std::path::Path;

/// Нечитаний або битий файл — усе порожнє: діалог тоді мовчить, а не вигадує.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SlicedFacts {
    /// Тип столу нарізаної пластини, кодом завдання друку ("textured_plate").
    bed_type: Option<String>,
    /// Код моделі принтера, для якої нарізано (`printer_model_id`), напр. `N2S`.
    pub model_id: Option<String>,
    /// Діаметр сопла (`nozzle_diameters`), напр. `0.4`; у багатосоплових — перше значення рядка.
    pub nozzle: Option<String>,
    /// Типи філаменту, який витрачає пластина, без повторів.
    pub filament_types: Vec<String>,
    /// Найвища температура столу для цього типу.
    bed_temp: Option<f64>,
    /// Скільки слотів філаменту в проєкті (довжина `ams_mapping`), щонайменше один.
    slots: usize,
}

impl SlicedFacts {
    /// Те, що каже про себе нарізана пластина.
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
            bed_temp: plate.bed_temp,
            slots: plate.slots,
        }
    }

    /// Щойно нарізана пластина `plate`; читає її той самий код, що й готові файли.
    pub fn read(gcode_3mf: &Path, plate: u32) -> Self {
        let package = slicer::sliced::read(gcode_3mf).ok();
        package.as_ref().and_then(|p| p.plate(plate)).map(Self::of).unwrap_or_default()
    }

    /// Тип столу з файлу; немає — вибраний на «Підготовці» (`bed_code`).
    pub fn bed_type(&self, fallback: &str) -> String {
        self.bed_type.clone().unwrap_or_else(|| super::bed_code(fallback).into())
    }

    pub fn bed_temp(&self, bed_type: &str) -> Option<f64> {
        self.bed_temp.filter(|_| self.bed_type.as_deref() == Some(bed_type))
    }

    pub fn slots(&self) -> usize {
        self.slots.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(path: &Path, files: &[(&str, &str)]) {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    /// Дві пластини для різних принтерів: кожна відповідає лише за себе.
    #[test]
    fn every_fact_is_about_the_chosen_plate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plate.gcode.3mf");
        let plate = |n: u32, model: &str, nozzle: &str, kind: &str| {
            format!(
                r#"<plate><metadata key="index" value="{n}"/><metadata key="printer_model_id" value="{model}"/><metadata key="nozzle_diameters" value="{nozzle}"/><filament id="1" type="{kind}"/><filament id="2" type="{kind}"/></plate>"#
            )
        };
        archive(&path, &[
            ("Metadata/plate_1.gcode", "G1"),
            ("Metadata/plate_2.gcode", "G1"),
            ("Metadata/plate_1.json", r#"{"bed_type":"textured_plate"}"#),
            ("Metadata/plate_2.json", r#"{"bed_type":"cool_plate"}"#),
            ("Metadata/slice_info.config", &format!("<config>{}{}</config>", plate(1, "N2S", "0.4", "PLA"), plate(2, "C12", "0.6", "PETG"))),
            (
                "Metadata/project_settings.config",
                r#"{"filament_type":["PETG","PLA"],"filament_settings_id":["a","b"],"cool_plate_temp":["65"],"cool_plate_temp_initial_layer":["70"],"textured_plate_temp":["45"]}"#,
            ),
        ]);
        let facts = |n| {
            let f = SlicedFacts::read(&path, n);
            (f.model_id.clone().unwrap(), f.nozzle.clone().unwrap(), f.filament_types.join(","), f.bed_type("High Temp Plate"), f.slots())
        };
        assert_eq!(facts(1), ("N2S".into(), "0.4".into(), "PLA".into(), "textured_plate".into(), 2));
        assert_eq!(facts(2), ("C12".into(), "0.6".into(), "PETG".into(), "cool_plate".into(), 2));
        // Температура столу — максимум звичайної й першого шару, і лише для столу з файлу.
        let second = SlicedFacts::read(&path, 2);
        assert_eq!((second.bed_temp("cool_plate"), second.bed_temp("textured_plate")), (Some(70.), None));
        // Готовий файл каже те саме.
        let package = slicer::sliced::read(&path).unwrap();
        assert_eq!(SlicedFacts::of(package.plate(2).unwrap()), second);
        // Пластини у файлі немає — чужих фактів вона не отримує.
        let missing = SlicedFacts::read(&path, 3);
        assert_eq!(missing, SlicedFacts::default());
        assert_eq!(missing.bed_type("High Temp Plate"), "hot_plate");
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
