//! Паузи й зміни філаменту на шарі (`Metadata/custom_gcode_per_layer.xml`) для Bambu Studio.
//!
//! CLI Bambu Studio 02.07 читає цей файл лише з 3MF, який вважає своїм: `Application` починається
//! з «BambuStudio-». З проєкту, збереженого Slicenv чи OrcaSlicer, пауза зникала без жодного
//! повідомлення. Тому копія 3MF для нарізки отримує цю позначку, але тільки коли події шарів є.
//! Рухи в G-code від позначки не змінюються (звірено нарізкою з профілем A1). З нею рушій бере й конфіг проєкту, а на
//! неповному аварійно завершується, тож бракує ключів — вони з вибраних профілів. OrcaSlicer 2.4.2
//! і 2.5.0 читають події з будь-якого 3MF. Файл і проєкт людини не змінюються.
use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use serde_json::{Map, Value};

const EVENTS: &str = "Metadata/custom_gcode_per_layer.xml";
const CONFIG: &str = "Metadata/project_settings.config";
const MODEL: &str = "3D/3dmodel.model";

/// Копія 3MF у `dir` з позначкою Bambu Studio версії `version`; `profiles` — значення для ключів,
/// яких у конфігу проєкту немає. `None` — подій немає або 3MF і так від Bambu Studio.
pub(crate) fn as_bambu_project(
    input: &Path,
    dir: &Path,
    version: &str,
    profiles: &Map<String, Value>,
) -> Result<Option<PathBuf>> {
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(input)?))
        .with_context(|| format!("{} не є 3MF", input.display()))?;
    let mut read = |name: &str| -> Result<Option<String>> {
        match archive.by_name(name) {
            Ok(mut file) => {
                let mut text = String::new();
                file.read_to_string(&mut text)?;
                Ok(Some(text))
            }
            Err(zip::result::ZipError::FileNotFound) => Ok(None),
            Err(e) => Err(e.into()),
        }
    };
    if !read(EVENTS)?.is_some_and(|xml| xml.contains("<layer ")) {
        return Ok(None);
    }
    let Some(model) = read(MODEL)?.and_then(|xml| marked(&xml, version)) else { return Ok(None) };
    let mut config = profiles.clone();
    if let Some(own) = read(CONFIG)?.and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok()) {
        config.extend(own);
    }
    fs::create_dir_all(dir)?;
    let output = dir.join(input.file_name().unwrap_or("project.3mf".as_ref()));
    let mut writer = zip::ZipWriter::new(fs::File::create(&output)?);
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i)?;
        if !file.name().is_ok_and(|name| name == MODEL || name == CONFIG) {
            writer.raw_copy_file(file)?;
        }
    }
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in [(MODEL, model.into_bytes()), (CONFIG, serde_json::to_vec_pretty(&config)?)] {
        writer.start_file(name, options.large_file(bytes.len() >= u32::MAX as usize))?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?;
    Ok(Some(output))
}

/// Модель з `Application` = «BambuStudio-<версія>»; `None` — вона вже така або це не модель 3MF.
fn marked(model: &str, version: &str) -> Option<String> {
    const OPEN: &str = "<metadata name=\"Application\">";
    let head = model.find("<resources")?;
    let digits = version.split(|c: char| !c.is_ascii_digit() && c != '.').find(|v| v.contains('.')).unwrap_or("02.07.01.62");
    let mark = format!("{OPEN}BambuStudio-{digits}</metadata>");
    let Some(from) = model[..head].find(OPEN) else {
        return Some(format!("{}{mark}{}", &model[..head], &model[head..]));
    };
    if model[from + OPEN.len()..].starts_with("BambuStudio-") {
        return None;
    }
    let close = "</metadata>";
    let to = from + model[from..head].find(close)? + close.len();
    Some(format!("{}{mark}{}", &model[..from], &model[to..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_foreign_project_is_marked() {
        let plain = "<model><resources/></model>";
        let mark = "<metadata name=\"Application\">BambuStudio-02.07.01.62</metadata>";
        assert_eq!(marked(plain, "02.07.01.62-2026").unwrap(), format!("<model>{mark}<resources/></model>"));
        let orca = "<model><metadata name=\"Application\">OrcaSlicer-2.4.2</metadata><metadata name=\"Title\">a</metadata><resources/></model>";
        assert_eq!(
            marked(orca, "BambuStudio-02.07.01.62").unwrap(),
            format!("<model>{mark}<metadata name=\"Title\">a</metadata><resources/></model>")
        );
        assert_eq!(marked(&marked(plain, "02.07.01.62").unwrap(), "02.07.01.62"), None);
    }

    #[test]
    fn the_copy_keeps_events_and_the_project_config_wins() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("a.3mf");
        let write = |events: &str| {
            let mut zip = zip::ZipWriter::new(fs::File::create(&input).unwrap());
            for (name, text) in [(MODEL, "<model><resources/></model>"), (CONFIG, r#"{"a":"own"}"#), (EVENTS, events)] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        };
        let profiles = json!({"a": "profile", "b": "profile"}).as_object().unwrap().clone();
        let copy = |sub: &str| as_bambu_project(&input, &dir.path().join(sub), "02.07.01.62", &profiles).unwrap();
        write("<custom_gcodes_per_layer/>");
        assert_eq!(copy("none"), None);
        let events = "<custom_gcodes_per_layer><plate><layer top_z=\"3\"/></plate></custom_gcodes_per_layer>";
        write(events);
        let mut zip = zip::ZipArchive::new(fs::File::open(copy("some").unwrap()).unwrap()).unwrap();
        let mut text = |name: &str| {
            let mut out = String::new();
            zip.by_name(name).unwrap().read_to_string(&mut out).unwrap();
            out
        };
        assert_eq!(text(EVENTS), events);
        assert!(text(MODEL).contains("BambuStudio-02.07.01.62"));
        assert_eq!(serde_json::from_str::<Value>(&text(CONFIG)).unwrap(), json!({"a": "own", "b": "profile"}));
    }
}
