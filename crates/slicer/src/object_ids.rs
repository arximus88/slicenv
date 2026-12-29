//! Номери об’єктів у нарізаному файлі. Принтер пропускає деталь за номером (`identify_id`), і він
//! має бути той самий у мітках G-code, у `slice_info.config` і в кольорах `pick_N.png`
//! (`R + G·256 + B·65536`).
//!
//! OrcaSlicer 2.5.0 CLI малює `pick_N.png` з освітленням: номер 67 стає кольором 60, а на похилих
//! гранях — ще іншим. Такий колір означає чужу деталь або жодну, тож картинка перемальовується за
//! геометрією проєкту ([`repair_pick`]).
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek, Write as _},
    path::Path,
};

/// Сторона `pick_N.png`, пікселів.
pub const PICK_SIZE: u32 = 512;

fn read(archive: &mut zip::ZipArchive<impl Read + Seek>, name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    archive.by_name(name).with_context(|| name.to_owned())?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn attributes(event: &quick_xml::events::BytesStart) -> Vec<(String, String)> {
    event
        .attributes()
        .with_checks(false)
        .flatten()
        .filter_map(|a| {
            let value = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned();
            Some((a.key.as_ref().to_owned(), value))
        })
        .collect()
}

fn attribute<'a>(attributes: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attributes.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Номери, за якими принтер може пропустити деталь пластини; порожньо — пропуск у файлі вимкнено.
pub fn labelled_ids(archive: &Path, plate: u32) -> Result<BTreeSet<u32>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(archive)?)?;
    labelled(&String::from_utf8(read(&mut archive, "Metadata/slice_info.config")?)?, plate)
}

fn labelled(xml: &str, plate: u32) -> Result<BTreeSet<u32>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut index, mut enabled, mut ids) = (None, false, BTreeSet::new());
    loop {
        match reader.read_event()? {
            Event::Start(e) if e.name().as_ref() == "plate" => {
                (index, enabled, ids) = (None, false, BTreeSet::new());
            }
            Event::End(e) if e.name().as_ref() == "plate" && index == Some(plate) => {
                return Ok(if enabled { ids } else { BTreeSet::new() });
            }
            Event::Start(e) | Event::Empty(e) => {
                let attributes = attributes(&e);
                let value = attribute(&attributes, "value");
                match (e.name().as_ref(), attribute(&attributes, "key")) {
                    ("metadata", Some("index")) => index = value.and_then(|v| v.parse().ok()),
                    ("metadata", Some("label_object_enabled")) => enabled = value == Some("true"),
                    ("object", _) => {
                        ids.extend(attribute(&attributes, "identify_id").and_then(|v| v.parse::<u32>().ok()));
                    }
                    _ => {}
                }
            }
            Event::Eof => return Ok(BTreeSet::new()),
            _ => {}
        }
    }
}

/// Номери з шапки G-code (`; model label id: 1,2,3`); рушій пише їх, лише коли ставить мітки.
pub(crate) fn header_ids(head: &str) -> Vec<u32> {
    head.lines()
        .find_map(|l| l.strip_prefix("; model label id:"))
        .and_then(|list| list.split(',').map(|v| v.trim().parse().ok()).collect::<Option<Vec<_>>>())
        .unwrap_or_default()
}

/// Назви об’єктів із `model_settings.config` вхідного 3MF для номерів `ids` пластини `plate`.
/// `None` — хоч один номер у файлі не знайдено або він не один: чий він, невідомо.
pub(crate) fn names_of(input: &Path, plate: u32, ids: &[u32]) -> Option<Vec<(u32, String)>> {
    use quick_xml::events::Event;
    let mut archive = zip::ZipArchive::new(fs::File::open(input).ok()?).ok()?;
    let xml = String::from_utf8(read(&mut archive, "Metadata/model_settings.config").ok()?).ok()?;
    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut path: Vec<String> = Vec::new();
    let mut names = std::collections::HashMap::new();
    let (mut object, mut number) = (None, None);
    let mut instance = (None, None);
    let (mut current, mut found) = (Vec::new(), Vec::new());
    loop {
        let event = reader.read_event().ok()?;
        let (start, empty) = match &event {
            Event::Start(e) => (Some(e), false),
            Event::Empty(e) => (Some(e), true),
            Event::End(e) => {
                match e.name().as_ref() {
                    "model_instance" => current.push(std::mem::take(&mut instance)),
                    "plate" => {
                        let instances = std::mem::take(&mut current);
                        if number.take() == Some(plate) {
                            found.extend(instances);
                        }
                    }
                    _ => {}
                }
                path.pop();
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        let Some(e) = start else { continue };
        let attributes = attributes(e);
        let name = e.name().as_ref().to_owned();
        let parents: Vec<&str> = path.iter().map(String::as_str).collect();
        let (key, value) = (attribute(&attributes, "key"), attribute(&attributes, "value"));
        let parsed = || value.and_then(|v| v.parse::<u32>().ok());
        match (parents.as_slice(), name.as_str(), key) {
            (["config"], "object", _) => object = attribute(&attributes, "id").and_then(|v| v.parse::<u32>().ok()),
            (["config", "object"], "metadata", Some("name")) => {
                names.insert(object?, value?.to_owned());
            }
            (["config", "plate"], "metadata", Some("plater_id")) => number = parsed(),
            (["config", "plate", "model_instance"], "metadata", Some("object_id")) => instance.0 = parsed(),
            (["config", "plate", "model_instance"], "metadata", Some("identify_id")) => instance.1 = parsed(),
            _ => {}
        }
        if !empty {
            path.push(name);
        }
    }
    ids.iter()
        .map(|id| {
            let mut owners = found.iter().filter(|(_, i)| *i == Some(*id));
            let (object, None) = (owners.next()?.0?, owners.next()) else { return None };
            Some((*id, names.get(&object).cloned().unwrap_or_default()))
        })
        .collect()
}

/// Картинка номерів: колір пікселя — номер, 0 — прозоро.
pub fn pick_png(map: &[u32]) -> Result<Vec<u8>> {
    ensure!(map.len() == (PICK_SIZE * PICK_SIZE) as usize, "розмір карти номерів");
    let mut pixels = Vec::with_capacity(map.len() * 4);
    for id in map {
        let [r, g, b, over] = id.to_le_bytes();
        ensure!(over == 0, "номер {id} не вміщується в колір");
        pixels.extend([r, g, b, if *id == 0 { 0 } else { 255 }]);
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, PICK_SIZE, PICK_SIZE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(out)
}

/// Номери з `pick_N.png`: 0 — порожньо.
pub fn read_pick(archive: &Path, plate: u32) -> Result<Vec<u32>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(archive)?)?;
    let bytes = read(&mut archive, &format!("Metadata/pick_{plate}.png"))?;
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().context("розмір картинки")?];
    let info = reader.next_frame(&mut pixels)?;
    ensure!(
        (info.width, info.height, info.color_type, info.bit_depth)
            == (PICK_SIZE, PICK_SIZE, png::ColorType::Rgba, png::BitDepth::Eight),
        "незвичний формат картинки"
    );
    let ids = pixels.as_chunks::<4>().0.iter();
    Ok(ids.map(|[r, g, b, a]| if *a == 0 { 0 } else { u32::from_le_bytes([*r, *g, *b, 0]) }).collect())
}

/// Перемальовує `pick_N.png` в архіві рушія за картою `map` — видом рушія з номерами проєкту.
/// Контур лишається рушія. `false` — картинки немає, вона вже правильна або не збіглася з картою
/// чи списком номерів: тоді архів не змінюється, бо чия це деталь — невідомо.
pub fn repair_pick(path: &Path, plate: u32, map: &[u32]) -> Result<bool> {
    let name = format!("Metadata/pick_{plate}.png");
    {
        let archive = zip::ZipArchive::new(fs::File::open(path)?)?;
        if !archive.file_names().any(|n| n.is_ok_and(|n| n == name)) {
            return Ok(false);
        }
    }
    let ids = labelled_ids(path, plate)?;
    if !map.iter().all(|id| *id == 0 || ids.contains(id)) {
        return Ok(false);
    }
    let drawn = read_pick(path, plate)?;
    let Some(fixed) = recoloured(&drawn, map) else { return Ok(false) };
    if fixed == drawn {
        return Ok(false);
    }
    let png = pick_png(&fixed)?;
    let mut source = zip::ZipArchive::new(fs::File::open(path)?)?;
    let partial = path.with_extension("partial");
    let mut zip = zip::ZipWriter::new(fs::File::create(&partial)?);
    for i in 0..source.len() {
        let entry = source.by_index_raw(i)?;
        if entry.name()? == name {
            drop(entry);
            zip.start_file(name.as_str(), zip::write::SimpleFileOptions::default())?;
            zip.write_all(&png)?;
        } else {
            zip.raw_copy_file(entry)?;
        }
    }
    zip.finish()?;
    drop(source);
    fs::rename(&partial, path)?;
    Ok(true)
}

/// Контур `drawn` з номерами `map`. Межі двох растеризацій можуть різнитися на піксель; більша
/// різниця — інша камера чи інша геометрія, і тоді `None`.
fn recoloured(drawn: &[u32], map: &[u32]) -> Option<Vec<u32>> {
    let size = PICK_SIZE as usize;
    if drawn.len() != size * size || map.len() != drawn.len() {
        return None;
    }
    let near = |source: &[u32], at: usize| {
        let (x, y) = (at % size, at / size);
        let around = (y.saturating_sub(1)..=(y + 1).min(size - 1))
            .flat_map(|y| (x.saturating_sub(1)..=(x + 1).min(size - 1)).map(move |x| y * size + x));
        std::iter::once(at).chain(around).map(|i| source[i]).find(|id| *id != 0)
    };
    let mut out = vec![0; drawn.len()];
    for at in 0..drawn.len() {
        if drawn[at] != 0 {
            out[at] = near(map, at)?;
        } else if map[at] != 0 {
            near(drawn, at)?;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(map: &mut [u32], x: usize, y: usize, side: usize, id: u32) {
        for row in y..y + side {
            map[row * PICK_SIZE as usize + x..][..side].fill(id);
        }
    }

    fn package(path: &Path, objects: &str, pick: &[u32]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let info = format!(
            r#"<config><plate><metadata key="index" value="1"/><metadata key="label_object_enabled" value="true"/>{objects}</plate></config>"#
        );
        for (name, bytes) in [
            ("Metadata/slice_info.config", info.into_bytes()),
            ("Metadata/pick_1.png", pick_png(pick).unwrap()),
            ("Metadata/plate_1.gcode", b"G1".to_vec()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn lit_colours_become_ids_again_or_the_file_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        let empty = vec![0; (PICK_SIZE * PICK_SIZE) as usize];
        let (mut drawn, mut map) = (empty.clone(), empty.clone());
        // Освітлений 67 → 60, а 0x10103 — відблиск; контур рушія на піксель більший.
        square(&mut drawn, 100, 100, 41, 60);
        square(&mut drawn, 200, 100, 40, 0x10103);
        square(&mut map, 100, 100, 40, 67);
        square(&mut map, 200, 100, 40, 300);
        let objects = r#"<object identify_id="67" name="a"/><object identify_id="300" name="a"/>"#;
        package(&path, objects, &drawn);
        assert_eq!(labelled_ids(&path, 1).unwrap(), BTreeSet::from([67, 300]));
        assert!(labelled_ids(&path, 2).unwrap().is_empty());
        assert!(repair_pick(&path, 1, &map).unwrap());
        let fixed = read_pick(&path, 1).unwrap();
        assert_eq!(fixed.iter().filter(|v| **v == 67).count(), 41 * 41);
        assert_eq!(fixed.iter().filter(|v| **v == 300).count(), 1600);
        assert!(!repair_pick(&path, 1, &map).unwrap(), "вже правильна");
        // Інша геометрія, номер поза списком — без змін.
        for (x, id) in [(110, 67), (100, 68)] {
            package(&path, objects, &drawn);
            let mut other = map.clone();
            square(&mut other, 100, 100, 41, 0);
            square(&mut other, x, 100, 40, id);
            let before = fs::read(&path).unwrap();
            assert!(!repair_pick(&path, 1, &other).unwrap());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    #[test]
    fn names_belong_to_ids_of_the_plate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("in.3mf");
        let instance = |object: u32, id: u32| {
            format!(r#"<model_instance><metadata key="object_id" value="{object}"/><metadata key="identify_id" value="{id}"/></model_instance>"#)
        };
        let xml = format!(
            r#"<config><object id="1"><metadata key="name" value="А &amp; Б"/><part id="3"><metadata key="name" value="частина"/></part></object><object id="2"/><plate><metadata key="plater_id" value="1"/>{}{}</plate><plate><metadata key="plater_id" value="2"/>{}{}</plate></config>"#,
            instance(1, 5), instance(2, 6), instance(1, 7), instance(2, 7),
        );
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        zip.start_file("Metadata/model_settings.config", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
        assert_eq!(names_of(&path, 1, &[5, 6]), Some(vec![(5, "А & Б".into()), (6, String::new())]));
        assert_eq!(names_of(&path, 1, &[5, 9]), None, "номер рушія не з файлу");
        assert_eq!(names_of(&path, 2, &[7]), None, "номер у двох об’єктів");
        assert_eq!(header_ids("; x\n; model label id: 1,20\nG1"), [1, 20]);
        assert!(header_ids("; x\nG1").is_empty());
    }
}
