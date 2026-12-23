//! Діапазони висот без висоти шару (`Metadata/layer_config_ranges.xml`).
//!
//! OrcaSlicer 2.4–2.5 і Bambu Studio 2.7 читають `layer_height` кожного діапазону без перевірки
//! і без нього аварійно завершуються (сигнал 11) на всіх стадіях сумісного режиму, навіть коли
//! діапазон вищий за деталь або належить об’єкту іншої пластини. Інші ключі, зокрема
//! `extruder`, не обов’язкові. Тому в копію 3MF для нарізки дописується висота шару, з якою
//! об’єкт друкувався б і без діапазону; файл і проєкт людини не змінюються.
use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use serde_json::{Map, Value};

const RANGES: &str = "Metadata/layer_config_ranges.xml";
const SETTINGS: &str = "Metadata/model_settings.config";
const MODEL: &str = "3D/3dmodel.model";
const KEY: &str = "layer_height";

type Archive = zip::ZipArchive<std::io::BufReader<fs::File>>;

/// Копія 3MF у `dir`, де кожен діапазон висот має `layer_height`: власну висоту об’єкта, інакше
/// з `process` (профіль із правками). `None` — дописувати нічого, нарізати `input`.
pub(crate) fn with_layer_heights(
    input: &Path,
    dir: &Path,
    process: &Map<String, Value>,
) -> Result<Option<PathBuf>> {
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(input)?))
        .with_context(|| format!("{} не є 3MF", input.display()))?;
    let Some(ranges) = read(&mut archive, RANGES)? else { return Ok(None) };
    if fill(&ranges, |_| String::new())?.is_none() {
        return Ok(None);
    }
    let common = match process.get(KEY) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => "0.2".into(),
    };
    let own = own_heights(&mut archive)?;
    let Some(filled) = fill(&ranges, |object| own.get(&object).unwrap_or(&common).clone())? else {
        return Ok(None);
    };
    fs::create_dir_all(dir)?;
    let output = dir.join(input.file_name().unwrap_or("project.3mf".as_ref()));
    let mut writer = zip::ZipWriter::new(fs::File::create(&output)?);
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i)?;
        if file.name().is_ok_and(|name| name == RANGES) {
            drop(file);
            writer.start_file(
                RANGES,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )?;
            writer.write_all(filled.as_bytes())?;
        } else {
            writer.raw_copy_file(file)?;
        }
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

fn attr(event: &BytesStart, name: &str) -> Result<Option<String>> {
    for attr in event.attributes().with_checks(false).flatten() {
        if attr.key.local_name().as_ref() == name {
            return Ok(Some(attr.normalized_value(XmlVersion::Implicit1_0)?.into_owned()));
        }
    }
    Ok(None)
}

/// Дописує `layer_height` у діапазони, де його немає; решта тексту — як була. `height` — за
/// номером об’єкта в моделі (з 1), яким Bambu позначає об’єкт у цьому файлі.
fn fill(xml: &str, height: impl Fn(usize) -> String) -> Result<Option<String>> {
    let mut reader = Reader::from_str(xml);
    let mut out = String::with_capacity(xml.len() + 64);
    let (mut copied, mut object, mut present, mut changed) = (0, 0, false, false);
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        let after = reader.buffer_position() as usize;
        let option = |object| {
            let value = height(object);
            let value: Cow<str> = quick_xml::escape::escape(value.as_str());
            format!("<option opt_key=\"{KEY}\">{value}</option>")
        };
        match &event {
            Event::Start(e) if e.local_name().as_ref() == "object" => {
                object = attr(e, "id")?.and_then(|id| id.trim().parse().ok()).unwrap_or(0);
            }
            Event::Start(e) if e.local_name().as_ref() == "range" => present = false,
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "option" => {
                present |= attr(e, "opt_key")?.as_deref() == Some(KEY);
            }
            Event::End(e) if e.local_name().as_ref() == "range" && !present => {
                out.push_str(&xml[copied..before]);
                out.push_str(&option(object));
                copied = before;
                changed = true;
            }
            // Діапазон без жодного налаштування: `<range min_z="0" max_z="5"/>`.
            Event::Empty(e) if e.local_name().as_ref() == "range" => {
                let tag = xml[copied..after].trim_end_matches('>').trim_end().trim_end_matches('/');
                out.push_str(tag);
                out.push('>');
                out.push_str(&option(object));
                out.push_str(&format!("</{}>", e.name().as_ref()));
                copied = after;
                changed = true;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out.push_str(&xml[copied..]);
    Ok(changed.then_some(out))
}

/// Номер об’єкта в моделі (з 1) → його власна висота шару з `model_settings.config`.
fn own_heights(archive: &mut Archive) -> Result<HashMap<usize, String>> {
    let Some(settings) = read(archive, SETTINGS)? else { return Ok(HashMap::new()) };
    let mut reader = Reader::from_str(&settings);
    let mut heights = HashMap::new();
    // Лише метадані самого об’єкта: у `<part>` висота шару рушієві байдужа.
    let (mut path, mut object) = (Vec::<String>::new(), None);
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_owned();
                if name == "object" {
                    object = attr(&e, "id")?;
                }
                path.push(name);
            }
            Event::End(_) => {
                path.pop();
            }
            Event::Empty(e)
                if e.local_name().as_ref() == "metadata"
                    && path.last().is_some_and(|p| p == "object")
                    && attr(&e, "key")?.as_deref() == Some(KEY) =>
            {
                if let (Some(id), Some(value)) = (&object, attr(&e, "value")?) {
                    heights.insert(id.clone(), value);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if heights.is_empty() {
        return Ok(HashMap::new());
    }
    // Об’єкти нумеруються в порядку першої появи в `<build>` (як у `Project::load_3mf`).
    let model = read(archive, MODEL)?.context("немає 3D/3dmodel.model")?;
    let build = model.rfind("<build").map_or("", |at| &model[at..]);
    let end = build.find("</build>").unwrap_or(build.len());
    let mut reader = Reader::from_str(&build[..end]);
    reader.config_mut().check_end_names = false;
    let mut order: Vec<String> = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "item" => {
                if let Some(id) = attr(&e, "objectid")?.filter(|id| !order.contains(id)) {
                    order.push(id);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(order
        .into_iter()
        .enumerate()
        .filter_map(|(i, id)| Some((i + 1, heights.remove(&id)?)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(path: &Path, ranges: Option<&str>) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        // Другий у `<build>` — об’єкт 3, перший — 7: порядок не за id.
        let model = r#"<model xmlns:p="x"><resources><object id="3"/><object id="7"/></resources><build p:UUID="u"><item objectid="7"/><item objectid="7"/><item objectid="3"/></build></model>"#;
        let settings = r#"<config><object id="3"><metadata key="layer_height" value="0.08"/></object><object id="7"><metadata key="name" value="a"/><part id="1"><metadata key="layer_height" value="0.3"/></part></object></config>"#;
        for (name, text) in [(MODEL, Some(model)), (SETTINGS, Some(settings)), (RANGES, ranges)] {
            let Some(text) = text else { continue };
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    fn sliced(ranges: Option<&str>, process: Value) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("model.3mf");
        project(&input, ranges);
        let before = fs::read(&input).unwrap();
        let copy = with_layer_heights(&input, &dir.path().join("copy"), process.as_object().unwrap()).unwrap();
        assert_eq!(fs::read(&input).unwrap(), before, "файл людини не змінюється");
        let copy = copy?;
        assert_eq!(copy.file_name(), input.file_name());
        let mut archive =
            zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(copy).unwrap())).unwrap();
        assert_eq!(archive.len(), 3);
        read(&mut archive, RANGES).unwrap()
    }

    #[test]
    fn missing_height_comes_from_object_or_process_and_explicit_one_stays() {
        let text = |own: &str, process: &str, empty: &str| {
            format!(
                "<?xml version=\"1.0\"?>\n<objects>\n <object id=\"1\">\n  <range min_z=\"0\" max_z=\"5\">\n   <option opt_key=\"wall_loops\">4</option>\n  {process}</range>\n  \
                 <range min_z=\"5\" max_z=\"9\"><option opt_key=\"layer_height\">0.28</option></range>\n </object>\n \
                 <object id=\"2\"><range min_z=\"0\" max_z=\"3\"><option opt_key=\"extruder\">0</option>{own}</range>{empty}</object>\n</objects>"
            )
        };
        let height = |h: &str| format!("<option opt_key=\"layer_height\">{h}</option>");
        let input = text("", "", "<range min_z=\"3\" max_z=\"4\" />");
        let empty = format!("<range min_z=\"3\" max_z=\"4\" >{}</range>", height("0.08"));
        for (process, value) in [(json!({KEY: "0.16"}), "0.16"), (json!({KEY: 0.24}), "0.24"), (json!({}), "0.2")] {
            assert_eq!(sliced(Some(&input), process).unwrap(), text(&height("0.08"), &height(value), &empty));
        }
    }

    #[test]
    fn complete_or_absent_ranges_need_no_copy() {
        let full = "<objects><object id=\"1\"><range min_z=\"0\" max_z=\"5\"><option opt_key=\"layer_height\">0.1</option></range></object></objects>";
        for ranges in [None, Some("<objects/>"), Some(full)] {
            assert_eq!(sliced(ranges, json!({KEY: "0.2"})), None);
        }
    }
}
