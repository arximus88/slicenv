//! Налаштування об’єкта з кількома копіями в проєкті, створеному не в Bambu Studio чи OrcaSlicer.
//!
//! Файл без `Application` = «BambuStudio-…» рушії вважають чужим і розкладають копії на окремі
//! об’єкти ще до того, як прочитають налаштування: їх дістає лише перша копія, а решта гублять
//! параметри об’єкта, модифікатори, діапазони висот, змінну висоту шару й вушка країв. Тому копія
//! 3MF для нарізки дістає позначку з версією самого рушія — тоді копії лишаються одним об’єктом, а
//! поправок для старих файлів рушій не вмикає. Проєкт без таких об’єктів іде рушієві як був.
use anyhow::{Context as _, Result};
use quick_xml::events::{BytesStart, Event};
use serde_json::{Map, Value};
use std::{
    collections::HashSet,
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

const MODEL: &str = "3D/3dmodel.model";
const SETTINGS: &str = "Metadata/model_settings.config";
const CONFIG: &str = "Metadata/project_settings.config";
/// Файли, де налаштування об’єктів лежать окремо, і ознака, що там щось є.
const BESIDE: [(&str, &str); 3] = [
    ("Metadata/layer_config_ranges.xml", "<range"),
    ("Metadata/layer_heights_profile.txt", "object_id="),
    ("Metadata/brim_ear_points.txt", "object_id="),
];

type Archive = zip::ZipArchive<std::io::BufReader<fs::File>>;

/// Копія 3MF у `dir`, з якої рушій версії `version` дасть усім копіям об’єкта його налаштування.
/// `profiles` — розгорнуті вибрані профілі з назвами: файлу з позначкою рушій вірить і без повного
/// конфігу аварійно завершується. `None` — губити нічого, нарізати `input`.
pub(crate) fn with_studio_mark(
    input: &Path,
    dir: &Path,
    version: &str,
    profiles: &Map<String, Value>,
) -> Result<Option<PathBuf>> {
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(input)?))
        .with_context(|| format!("{} не є 3MF", input.display()))?;
    let Some(model) = read(&mut archive, MODEL)? else { return Ok(None) };
    let Some(copied) = copied_objects(&model)? else { return Ok(None) };
    let settings = read(&mut archive, SETTINGS)?.unwrap_or_default();
    let mut losing = has_settings(&settings, &copied)?;
    for (name, sign) in BESIDE {
        losing = losing || read(&mut archive, name)?.is_some_and(|text| text.contains(sign));
    }
    // Кольори трикутників чужого файлу рушій читає лише без позначки.
    if !losing || model.contains("colorgroup") {
        return Ok(None);
    }
    let Some(model) = marked(&model, version) else { return Ok(None) };
    let mut config: Map<String, Value> = match read(&mut archive, CONFIG)? {
        Some(text) => serde_json::from_str(&text)?,
        None => Map::new(),
    };
    // Лише те, чого бракує: значення вибраних профілів рушій і так дістає окремими файлами.
    for (key, value) in profiles {
        if !config.contains_key(key) {
            config.insert(key.clone(), value.clone());
        }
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
    for (name, bytes) in [(MODEL, model.into_bytes()), (CONFIG, serde_json::to_vec(&config)?)] {
        writer.start_file(name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?;
    Ok(Some(output))
}

fn read(archive: &mut Archive, name: &str) -> Result<Option<String>> {
    match archive.by_name(name) {
        Ok(mut file) => {
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            Ok(Some(text))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn attr(event: &BytesStart, name: &str) -> Option<String> {
    let found = event.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == name)?;
    Some(found.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned())
}

/// Об’єкти, поставлені на стіл більш як раз. `None` — таких немає.
fn copied_objects(model: &str) -> Result<Option<HashSet<String>>> {
    let Some(build) = model.rfind("<build") else { return Ok(None) };
    let mut reader = quick_xml::Reader::from_str(&model[build..]);
    let (mut seen, mut copied) = (HashSet::new(), HashSet::new());
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "item" => {
                if let Some(id) = attr(&e, "objectid")
                    && !seen.insert(id.clone())
                {
                    copied.insert(id);
                }
            }
            Event::End(e) if e.local_name().as_ref() == "build" => break,
            Event::Eof => break,
            _ => {}
        }
    }
    Ok((!copied.is_empty()).then_some(copied))
}

/// Чи задано щось хоч одному з об’єктів `copied`, крім назв і відомостей про походження сітки.
fn has_settings(settings: &str, copied: &HashSet<String>) -> Result<bool> {
    let mut reader = quick_xml::Reader::from_str(settings);
    let mut inside = false;
    loop {
        match reader.read_event()? {
            Event::Start(e) if e.name().as_ref() == "object" => {
                inside = attr(&e, "id").is_some_and(|id| copied.contains(&id));
            }
            Event::End(e) if e.name().as_ref() == "object" => inside = false,
            Event::Start(e) | Event::Empty(e) if inside => match e.name().as_ref() {
                "part" if attr(&e, "subtype").is_some_and(|s| s != "normal_part") => return Ok(true),
                "metadata" => {
                    let key = attr(&e, "key").unwrap_or_default();
                    let first_slot = key == "extruder" && attr(&e, "value").is_some_and(|v| v == "0" || v == "1");
                    if !(key.is_empty() || first_slot || ["name", "module", "matrix"].contains(&&*key) || key.starts_with("source_")) {
                        return Ok(true);
                    }
                }
                _ => {}
            },
            Event::Eof => return Ok(false),
            _ => {}
        }
    }
}

/// Модель із позначкою Bambu Studio; `None` — позначка рушія вже є.
fn marked(model: &str, version: &str) -> Option<String> {
    let start = model.find("<model")?;
    let head = start + model[start..].find('>')? + 1;
    let end = model[head..].find("<resources").map_or(model.len(), |at| head + at);
    let mark = format!("<metadata name=\"Application\">BambuStudio-{version}</metadata>");
    let Some(old) = model[head..end].find("<metadata name=\"Application\"").map(|at| head + at) else {
        return Some(format!("{}\n {mark}{}", &model[..head], &model[head..]));
    };
    let text = old + model[old..end].find('>')? + 1;
    if ["BambuStudio-", "OrcaSlicer-"].iter().any(|own| model[text..].starts_with(own)) {
        return None;
    }
    let close = "</metadata>";
    // `<metadata name="Application"/>` — теж порожня позначка.
    let after = if model[..text].ends_with("/>") { text } else { text + model[text..end].find(close)? + close.len() };
    Some(format!("{}{mark}{}", &model[..old], &model[after..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pack(dir: &Path, files: &[(&str, &str)]) -> PathBuf {
        let path = dir.join("in.3mf");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn only_copies_that_would_lose_settings_get_the_mark() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let model = |meta: &str, items: &[u32]| {
            let items: String = items.iter().map(|id| format!("<item objectid=\"{id}\"/>")).collect();
            format!("<?xml version=\"1.0\"?>\n<model unit=\"millimeter\">{meta}<resources/><build>{items}</build></model>")
        };
        let object = |inner: &str| {
            format!(r#"<config><object id="1"><metadata key="name" value="а"/><metadata key="extruder" value="1"/><part id="2" subtype="normal_part"><metadata key="matrix" value="1"/><metadata key="source_file" value="а.stl"/></part>{inner}</object><object id="5"><metadata key="wall_loops" value="3"/></object></config>"#)
        };
        let profiles = json!({"printer_settings_id": "A1", "print_settings_id": "0.2", "filament_settings_id": ["PLA"], "layer_height": "0.2"});
        let profiles = profiles.as_object().unwrap();
        let mark = |files: &[(&str, &str)]| {
            let input = pack(dir.path(), files);
            let output = with_studio_mark(&input, &out, "02.07.01.62", profiles).unwrap()?;
            let mut zip = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(output).unwrap())).unwrap();
            assert_eq!(zip.len(), files.len().max(3));
            let config = serde_json::from_str(&read(&mut zip, CONFIG).unwrap().unwrap()).unwrap();
            Some((read(&mut zip, MODEL).unwrap().unwrap(), config))
        };
        let (plain, walls) = (object(""), object(r#"<metadata key="wall_loops" value="3"/>"#));
        let modifier = object(r#"<part id="3" subtype="modifier_part"/>"#);
        let copies = model("", &[1, 1, 5]);
        // Нічого губити: без копій, копії без налаштувань, файл самого рушія, чужі кольори.
        assert!(mark(&[(MODEL, &model("", &[1, 5])), (SETTINGS, &walls), (CONFIG, "{}")]).is_none());
        assert!(mark(&[(MODEL, &copies), (SETTINGS, &plain), (CONFIG, "{}")]).is_none());
        for own in ["BambuStudio-01.10.00.00", "OrcaSlicer-2.5.0"] {
            let model = model(&format!("<metadata name=\"Application\">{own}</metadata>"), &[1, 1]);
            assert!(mark(&[(MODEL, &model), (SETTINGS, &walls), (CONFIG, "{}")]).is_none());
        }
        let coloured = copies.replace("<resources/>", "<resources><m:colorgroup id=\"9\"/></resources>");
        assert!(mark(&[(MODEL, &coloured), (SETTINGS, &walls), (CONFIG, "{}")]).is_none());

        let tag = "<metadata name=\"Application\">BambuStudio-02.07.01.62</metadata>";
        for settings in [&walls, &modifier] {
            let (model, config): (String, Value) = mark(&[(MODEL, &copies), (SETTINGS, settings), (CONFIG, "{}")]).unwrap();
            assert_eq!(model.replace(&format!("\n {tag}"), ""), copies);
            assert_eq!(config.as_object(), Some(profiles));
        }
        let ranges = ("Metadata/layer_config_ranges.xml", r#"<objects><object id="1"><range/></object></objects>"#);
        // Чужа позначка замінюється, а значення проєкту лишаються своїми.
        let other = model("<metadata name=\"Application\">3D Builder</metadata>", &[1, 1]);
        let own = r#"{"printer_settings_id":"A1","print_settings_id":"x","filament_settings_id":["y","z"]}"#;
        let (model, config) = mark(&[(MODEL, &other), (SETTINGS, &plain), ranges, (CONFIG, own)]).unwrap();
        assert_eq!(model, other.replace("<metadata name=\"Application\">3D Builder</metadata>", tag));
        assert_eq!(config["filament_settings_id"], json!(["y", "z"]));
        assert_eq!((&config["print_settings_id"], &config["layer_height"]), (&json!("x"), &json!("0.2")));
    }
}
