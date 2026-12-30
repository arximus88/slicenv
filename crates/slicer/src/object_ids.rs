//! Номери об’єктів у нарізаному файлі. Принтер пропускає деталь за номером, і він має бути той
//! самий у мітках G-code, у `slice_info.config` і в кольорах `pick_N.png` (`R + G·256 + B·65536`).
//!
//! Номер копії з файла проєкту рушій не зберігає: `identify_id` він веде за номером об’єкта, тож
//! усі копії, крім однієї, дістають випадкові. А OrcaSlicer 2.5.0 CLI ще й малює `pick_N.png` з
//! освітленням (67 стає 60). Тому чий номер, видно лише з того, де він друкується ([`Traces`]), і
//! картинка малюється наново за геометрією проєкту ([`attach_parts`]).
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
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

/// Скільки деталей має бути на пластині для пропуску: єдину не пропускають, а більш як 64 маска
/// `M624` не вміщує. OrcaSlicer 2.5.0 мітки ставить і тоді.
pub(crate) const PARTS: std::ops::RangeInclusive<usize> = 2..=64;

/// Клітинка сліду, мм, і їх на сторону: від −64 до 448 мм за кожною віссю.
const CELL: f64 = 0.5;
const CELLS: usize = 1024;
const FROM: f64 = -64.0;

/// Де справді друкується кожна позначена деталь: клітинки столу із зовнішніми стінками. Кайма,
/// підтримки й вежа сюди не входять — вони бувають і під чужою деталлю.
#[derive(Default)]
pub struct Traces {
    cells: BTreeMap<u32, Vec<u64>>,
    /// Номери з шапки (`; model label id: 1,2,3`); рушій пише їх, лише коли ставить мітки.
    header: BTreeSet<u32>,
    /// Зсув сопла, який рушій уже відняв від координат; у моделей X1 і P1 — 2 мм.
    offset: [f64; 2],
}

impl Traces {
    /// `None` — міток немає, вони не збігаються з шапкою або координати не звести до столу.
    pub fn read(gcode: impl Read) -> Result<Option<Self>> {
        let mut traces = Self::default();
        let mut clear = true;
        let (mut label, mut outer) = (None::<Vec<u64>>, false);
        let mut id = 0;
        let mut at = [f64::NAN; 2];
        for_lines(gcode, |line| match line.first() {
            Some(b'G') if outer && matches!(line.get(1), Some(b'0'..=b'3')) && line.get(2) == Some(&b' ') => {
                let Some(cells) = &mut label else { return };
                let (to, extruding) = target(line, at);
                let moved = to != at;
                let from = std::mem::replace(&mut at, to);
                if extruding && moved {
                    for [x, y] in [from, to] {
                        // Перша точка після мітки може бути ще невідома.
                        if x.is_nan() || y.is_nan() {
                            continue;
                        }
                        let (x, y) = ((x - FROM) / CELL, (y - FROM) / CELL);
                        let size = CELLS as f64;
                        if (0.0..size).contains(&x) && (0.0..size).contains(&y) {
                            let cell = y as usize * CELLS + x as usize;
                            cells[cell / 64] |= 1 << (cell % 64);
                        } else {
                            clear = false;
                        }
                    }
                }
            }
            Some(b';') => {
                let text = line.strip_prefix(b"; ").unwrap_or(&line[1..]);
                let number = |bytes: &[u8]| std::str::from_utf8(bytes).ok()?.trim().parse::<u32>().ok();
                if let Some(kind) = text.strip_prefix(b"FEATURE: ").or_else(|| text.strip_prefix(b"TYPE:")) {
                    outer = kind.trim_ascii() == b"Outer wall";
                    at = [f64::NAN; 2];
                } else if let Some(n) = text.strip_prefix(b"start printing object, unique label id: ") {
                    clear &= label.is_none();
                    at = [f64::NAN; 2];
                    match number(n) {
                        Some(n) => {
                            id = n;
                            label = Some(traces.cells.remove(&id).unwrap_or_else(|| vec![0; CELLS * CELLS / 64]));
                        }
                        None => clear = false,
                    }
                } else if text.starts_with(b"stop printing object") {
                    if let Some(cells) = label.take() {
                        traces.cells.insert(id, cells);
                    }
                } else if let Some(list) = text.strip_prefix(b"model label id: ") {
                    let ids: Option<BTreeSet<_>> = list.split(|b| *b == b',').map(number).collect();
                    clear &= ids.is_some();
                    traces.header = ids.unwrap_or_default();
                } else if let Some(list) = text.strip_prefix(b"extruder_offset = ") {
                    let offsets: Vec<_> = list.split(|b| *b == b',').map(point).collect();
                    // Різні зсуви сопел: чиї це координати, з коментарів не видно.
                    clear &= offsets.windows(2).all(|w| w[0] == w[1]);
                    match offsets[0] {
                        Some(offset) => traces.offset = offset,
                        None => clear = false,
                    }
                }
            }
            _ => {}
        })?;
        clear &= label.is_none() && !traces.cells.is_empty();
        clear &= traces.cells.keys().eq(&traces.header);
        Ok(clear.then_some(traces))
    }

    /// Яка деталь друкується під кожним номером: номер мітки → номер у `map` (0 — порожньо) з
    /// `parts` деталей; `pixel` — точка столу в `map`. `None` — кількість різна або хоч один
    /// номер не вказує на одну деталь: чий він, невідомо.
    pub fn assign(
        &self,
        map: &[u32],
        parts: usize,
        pixel: impl Fn([f64; 2]) -> Option<[f64; 2]>,
    ) -> Option<BTreeMap<u32, u32>> {
        if self.cells.len() != parts || map.len() != (PICK_SIZE * PICK_SIZE) as usize {
            return None;
        }
        let mut owners = BTreeMap::new();
        for (&id, cells) in &self.cells {
            let mut votes = BTreeMap::<u32, usize>::new();
            for (word, bits) in cells.iter().enumerate().filter(|(_, bits)| **bits != 0) {
                for bit in (0..64).filter(|bit| bits >> bit & 1 == 1) {
                    let cell = word * 64 + bit;
                    let on_bed = |index: usize, offset: f64| (index as f64 + 0.5) * CELL + FROM + offset;
                    let at = [on_bed(cell % CELLS, self.offset[0]), on_bed(cell / CELLS, self.offset[1])];
                    if let Some(owner) = owner(map, pixel(at)?) {
                        *votes.entry(owner).or_default() += 1;
                    }
                }
            }
            let (&part, &most) = votes.iter().max_by_key(|(_, n)| **n)?;
            let all: usize = votes.values().sum();
            if part == 0 || most * 50 < all * 49 {
                return None;
            }
            owners.insert(id, part);
        }
        let distinct: BTreeSet<_> = owners.values().collect();
        (distinct.len() == parts).then_some(owners)
    }
}

/// Деталь біля точки: 0 — жодної, `None` — їх там дві й точка нічого не каже.
fn owner(map: &[u32], [x, y]: [f64; 2]) -> Option<u32> {
    // Стінка лежить усередині контуру; два пікселі — на крок клітинки й на нерівну поверхню.
    const NEAR: i64 = 2;
    let size = i64::from(PICK_SIZE);
    let mut found = 0;
    for row in y.floor() as i64 - NEAR..=y.floor() as i64 + NEAR {
        for column in x.floor() as i64 - NEAR..=x.floor() as i64 + NEAR {
            if (0..size).contains(&row) && (0..size).contains(&column) {
                match map[(row * size + column) as usize] {
                    0 => {}
                    id if found == 0 || found == id => found = id,
                    _ => return None,
                }
            }
        }
    }
    Some(found)
}

/// Рядки без копіювання всього файлу в пам’ять: G-code буває на сотні мегабайтів.
fn for_lines(mut source: impl Read, mut each: impl FnMut(&[u8])) -> Result<()> {
    let mut buffer = vec![0; 1 << 20];
    let mut filled = 0;
    loop {
        if filled == buffer.len() {
            buffer.resize(filled * 2, 0);
        }
        let read = source.read(&mut buffer[filled..])?;
        filled += read;
        let mut start = 0;
        for end in memchr::memchr_iter(b'\n', &buffer[..filled]) {
            each(buffer[start..end].strip_suffix(b"\r").unwrap_or(&buffer[start..end]));
            start = end + 1;
        }
        if read == 0 {
            if start < filled {
                each(&buffer[start..filled]);
            }
            return Ok(());
        }
        buffer.copy_within(start..filled, 0);
        filled -= start;
    }
}

/// Куди веде хід і чи видавлює він пластик.
fn target(line: &[u8], mut at: [f64; 2]) -> ([f64; 2], bool) {
    let mut extruding = false;
    for word in line[3..].split(|b| *b == b' ') {
        match word {
            [b';', ..] => break,
            [b'X', rest @ ..] => at[0] = decimal(rest),
            [b'Y', rest @ ..] => at[1] = decimal(rest),
            [b'E', rest @ ..] => extruding = !rest.starts_with(b"-"),
            _ => {}
        }
    }
    (at, extruding)
}

/// `-12.345`: на мільйонах ходів удвічі швидше за `str::parse`.
fn decimal(text: &[u8]) -> f64 {
    let (negative, digits) = match text {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, text),
    };
    let (mut value, mut scale, mut point) = (0_i64, 1_i64, false);
    for &b in digits.iter().take(16) {
        match b {
            b'0'..=b'9' => {
                value = value * 10 + i64::from(b - b'0');
                scale *= if point { 10 } else { 1 };
            }
            b'.' if !point => point = true,
            _ => return f64::NAN,
        }
    }
    let value = value as f64 / scale as f64;
    if negative { -value } else { value }
}

fn point(text: &[u8]) -> Option<[f64; 2]> {
    let (x, y) = std::str::from_utf8(text).ok()?.trim().split_once(['x', 'X'])?;
    Some([x.parse().ok()?, y.parse().ok()?])
}

/// Сліди позначених деталей у нарізці. Рушій лишає G-code і поруч з архівом: звідти його не
/// треба розпаковувати.
pub fn traces(archive: &Path, plate: u32) -> Result<Option<Traces>> {
    let name = format!("plate_{plate}.gcode");
    let beside = archive.with_file_name(&name);
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)?;
    let entry = zip.by_name(&format!("Metadata/{name}")).with_context(|| name.clone())?;
    match fs::File::open(&beside) {
        Ok(file) if file.metadata()?.len() == entry.size() => Traces::read(file),
        _ => Traces::read(entry),
    }
}
/// Картинка номерів: колір пікселя — номер, 0 — прозоро.
pub fn pick_png(map: &[u32]) -> Result<Vec<u8>> {
    ensure!(map.len() == (PICK_SIZE * PICK_SIZE) as usize, "розмір карти номерів");
    if let Some(id) = map.iter().find(|id| **id > 0xFF_FFFF) {
        anyhow::bail!("номер {id} не вміщується в колір");
    }
    encode(map.iter().map(|id| if *id == 0 { [0; 4] } else { (id | 0xFF00_0000).to_le_bytes() }))
}

fn encode(pixels: impl Iterator<Item = [u8; 4]>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, PICK_SIZE, PICK_SIZE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels.flatten().collect::<Vec<_>>())?;
    Ok(out)
}

/// Номери з `pick_N.png`: 0 — порожньо.
pub fn read_pick(archive: &Path, plate: u32) -> Result<Vec<u32>> {
    Ok(read_pixels(archive, plate)?.iter().map(|pixel| pixel & 0xFF_FFFF).collect())
}

/// Пікселі `pick_N.png` як `R + G·256 + B·65536 + A·2²⁴`; прозорі — 0. Малий номер в освітленні
/// OrcaSlicer темніє до чорного, тож де деталь, а де порожньо, каже лише непрозорість.
fn read_pixels(archive: &Path, plate: u32) -> Result<Vec<u32>> {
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
    let pixels = pixels.as_chunks::<4>().0.iter();
    Ok(pixels.map(|pixel| if pixel[3] == 0 { 0 } else { u32::from_le_bytes(*pixel) }).collect())
}

/// Номери, за якими деталь можна пропустити: їх має і список, і картинка. Порожньо — файл для
/// пропуску непридатний: чий номер на картинці, з нього не дізнатися.
pub fn skippable_ids(archive: &Path, plate: u32) -> Result<BTreeSet<u32>> {
    let ids = labelled_ids(archive, plate)?;
    if !PARTS.contains(&ids.len()) {
        return Ok(BTreeSet::new());
    }
    let Ok(pick) = read_pick(archive, plate) else { return Ok(BTreeSet::new()) };
    Ok(if shown(&pick) == ids { ids } else { BTreeSet::new() })
}

fn shown(map: &[u32]) -> BTreeSet<u32> {
    let mut last = 0;
    map.iter().copied().filter(|id| *id != 0 && std::mem::replace(&mut last, *id) != *id).collect()
}

/// Записує в нарізку, де яка деталь: `parts` — номери міток G-code з назвами, `map` — вид рушія
/// з цими номерами. Архіву рушія — картинку номерів (його список лише звіряється), пакету Slicenv —
/// список: картинку до нього малює застосунок разом із мініатюрами.
/// `false` — щось не збіглося, і файл лишився як був.
pub fn attach_parts(path: &Path, plate: u32, parts: &BTreeMap<u32, String>, map: &[u32]) -> Result<bool> {
    let ids: BTreeSet<u32> = parts.keys().copied().collect();
    // Деталь, якої згори не видно, на картинці не вибрати.
    if !PARTS.contains(&ids.len()) || shown(map) != ids {
        return Ok(false);
    }
    if crate::is_slicenv_package(path) {
        let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
        let info = String::from_utf8(read(&mut zip, "Metadata/slice_info.config")?)?;
        let info = crate::safe_mode::with_objects(&info, parts);
        replace(path, &[("Metadata/slice_info.config".into(), info.into_bytes())])?;
        return Ok(true);
    }
    if labelled_ids(path, plate)? != ids {
        return Ok(false);
    }
    let name = format!("Metadata/pick_{plate}.png");
    let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
    if zip.file_names().any(|n| n.is_ok_and(|n| n == name)) {
        let drawn = read_pixels(path, plate)?;
        let Some(fixed) = recoloured(&drawn, map).filter(|fixed| shown(fixed) == ids) else { return Ok(false) };
        if !fixed.iter().zip(&drawn).all(|(id, pixel)| *id == pixel & 0xFF_FFFF) {
            replace(path, &[(name, pick_png(&fixed)?)])?;
        }
        return Ok(true);
    }
    // Bambu Studio без OSMesa картинок не малює взагалі.
    let settings = "Metadata/model_settings.config";
    let xml = String::from_utf8(read(&mut zip, settings)?)?;
    let Some(xml) = with_pick_file(&xml, plate) else { return Ok(false) };
    replace(path, &[(name, pick_png(map)?), (settings.into(), xml.into_bytes())])?;
    Ok(true)
}

/// Посилання на картинку номерів у розділі пластини; `None` — розділу немає.
fn with_pick_file(xml: &str, plate: u32) -> Option<String> {
    let from = xml.find(&format!("key=\"plater_id\" value=\"{plate}\""))?;
    let block = &xml[from..from + xml[from..].find("</plate>")?];
    if block.contains("key=\"pick_file\"") {
        return Some(xml.to_owned());
    }
    // Після останнього параметра пластини, перед її деталями.
    let own = block.find("<model_instance").unwrap_or(block.len());
    let at = from + block[..own].rfind("/>")? + 2;
    let line = format!("\n    <metadata key=\"pick_file\" value=\"Metadata/pick_{plate}.png\"/>");
    Some(format!("{}{line}{}", &xml[..at], &xml[at..]))
}

/// Замінює або додає файли в архіві; решта копіюється без перепаковування.
fn replace(path: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
    let mut source = zip::ZipArchive::new(fs::File::open(path)?)?;
    let partial = path.with_extension("partial");
    let mut zip = zip::ZipWriter::new(fs::File::create(&partial)?);
    for i in 0..source.len() {
        let entry = source.by_index_raw(i)?;
        let name = entry.name()?.into_owned();
        if !files.iter().any(|(n, _)| *n == name) {
            zip.raw_copy_file(entry)?;
        }
    }
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(name.as_str(), options)?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    drop(source);
    fs::rename(&partial, path)?;
    Ok(())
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

    const BLACK: u32 = u32::MAX;

    fn square(map: &mut [u32], x: usize, y: usize, side: usize, id: u32) {
        for row in y..y + side {
            map[row * PICK_SIZE as usize + x..][..side].fill(id);
        }
    }

    /// `BLACK` у `pick` — непрозорий чорний.
    fn package(path: &Path, objects: &str, pick: &[u32]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let info = format!(
            r#"<config><plate><metadata key="index" value="1"/><metadata key="label_object_enabled" value="true"/>{objects}</plate></config>"#
        );
        for (name, bytes) in [
            ("Metadata/slice_info.config", info.into_bytes()),
            ("Metadata/pick_1.png", encode(pick.iter().map(|id| match *id {
                0 => [0; 4],
                BLACK => [0, 0, 0, 255],
                id => (id | 0xFF00_0000).to_le_bytes(),
            })).unwrap()),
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
        // Тінь: колір 0, а деталь є.
        square(&mut drawn, 205, 105, 20, BLACK);
        square(&mut map, 100, 100, 40, 67);
        square(&mut map, 200, 100, 40, 300);
        let objects = r#"<object identify_id="67" name="a"/><object identify_id="300" name="a"/>"#;
        package(&path, objects, &drawn);
        assert_eq!(labelled_ids(&path, 1).unwrap(), BTreeSet::from([67, 300]));
        assert!(labelled_ids(&path, 2).unwrap().is_empty());
        let parts = BTreeMap::from([(67, "a".to_owned()), (300, "a".to_owned())]);
        assert!(skippable_ids(&path, 1).unwrap().is_empty(), "кольори рушія — не номери");
        assert!(attach_parts(&path, 1, &parts, &map).unwrap());
        assert_eq!(skippable_ids(&path, 1).unwrap(), BTreeSet::from([67, 300]));
        let fixed = read_pick(&path, 1).unwrap();
        assert_eq!(fixed.iter().filter(|v| **v == 67).count(), 41 * 41);
        assert_eq!(fixed.iter().filter(|v| **v == 300).count(), 1600);
        let before = fs::read(&path).unwrap();
        assert!(attach_parts(&path, 1, &parts, &map).unwrap());
        assert_eq!(fs::read(&path).unwrap(), before, "вже правильна");
        // Інша геометрія, номер поза списком — без змін.
        for (x, id) in [(110, 67), (100, 68)] {
            package(&path, objects, &drawn);
            let mut other = map.clone();
            square(&mut other, 100, 100, 41, 0);
            square(&mut other, x, 100, 40, id);
            let before = fs::read(&path).unwrap();
            let parts = [id, 300].map(|id| (id, String::new())).into();
            assert!(!attach_parts(&path, 1, &parts, &other).unwrap());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    /// Квадрат стінкою 0,2 мм усередині контуру, як її кладе рушій.
    fn wall(id: u32, [x, y]: [f64; 2], side: f64) -> String {
        let (a, b, c, d) = (x + 0.2, y + 0.2, x + side - 0.2, y + side - 0.2);
        format!(
            "; start printing object, unique label id: {id}\nG1 X{a} Y{b} F1000\n; FEATURE: Outer wall\nG1 X{a:.3} Y{b:.3}\n\
             G1 X{c:.3} Y{b:.3} E1\nG1 X{c:.3} Y{d:.3} E1\nG1 X{a:.3} Y{d:.3} E.5\nG1 X{a:.3} Y{b:.3} E1\n\
             ; FEATURE: Brim\nG1 X1 Y1 E9\n; stop printing object, unique label id: {id}\n"
        )
    }

    #[test]
    fn numbers_find_their_parts_by_position() {
        // Піксель — 0,5 мм; у картинки рядки йдуть згори донизу.
        let pixel = |[x, y]: [f64; 2]| Some([x * 2.0, 512.0 - y * 2.0]);
        let mut map = vec![0; (PICK_SIZE * PICK_SIZE) as usize];
        square(&mut map, 100, 312, 40, 1); // стіл: 50…70, 80…100
        square(&mut map, 160, 312, 40, 2); // 80…100, 80…100
        let find = |gcode: &str| Traces::read(gcode.as_bytes()).unwrap()?.assign(&map, 2, pixel);
        let (left, right) = (wall(9, [50.0, 80.0], 20.0), wall(1, [80.0, 80.0], 20.0));
        let head = "; model label id: 1,9\n";
        assert_eq!(find(&format!("{head}{left}{right}{left}")), Some(BTreeMap::from([(1, 2), (9, 1)])));
        // Зсув сопла X1: координати в G-code на 2 мм менші.
        let shifted = format!("{head}{}{}; extruder_offset = 0x2\n", wall(9, [50.0, 78.0], 20.0), wall(1, [80.0, 78.0], 20.0));
        assert_eq!(find(&shifted), Some(BTreeMap::from([(1, 2), (9, 1)])));
        for (case, gcode) in [
            ("без міток", "; FEATURE: Outer wall\nG1 X1 Y1 E1\n".to_owned()),
            ("номер без пари", format!("{head}{left}")),
            ("інша кількість", format!("; model label id: 1\n{right}")),
            ("обидва номери на одній деталі", format!("{head}{left}{}", wall(1, [50.0, 80.0], 20.0))),
            ("деталь в іншому місці", format!("{head}{left}{}", wall(1, [150.0, 80.0], 20.0))),
            ("номер на двох деталях", format!("{head}{left}{right}{}", wall(9, [80.0, 80.0], 20.0))),
            ("різні зсуви сопел", format!("{head}{left}{right}; extruder_offset = 0x0,0x2\n")),
        ] {
            assert_eq!(find(&gcode), None, "{case}");
        }
        // Номер, чий слід хоч трохи заходить на іншу деталь, не вказує ні на яку: 90 % — це не «та
        // сама деталь». Краї міток не ідеальні, тож один відсоток чужого сліду — ще ні.
        let split = |inside: usize| {
            let lines: String = (0..100)
                .map(|i| {
                    let x = if i < inside { 50.4 } else { 80.4 };
                    let y = 80.4 + f64::from(i as u32) * 0.19;
                    format!("G1 X{x} Y{y:.3} F9000\nG1 X{} Y{y:.3} E1\n", x + 0.02)
                })
                .collect();
            format!("; start printing object, unique label id: 9\n; FEATURE: Outer wall\n{lines}; stop printing object, unique label id: 9\n")
        };
        assert_eq!(find(&format!("{head}{}{right}", split(90))), None, "90 / 10");
        assert_eq!(find(&format!("{head}{}{right}", split(100))), Some(BTreeMap::from([(1, 2), (9, 1)])));
        for (text, value) in [("12.345", 12.345), ("-.5", -0.5), ("7", 7.0)] {
            assert_eq!(decimal(text.as_bytes()), value);
        }
    }

    #[test]
    fn plate_section_gets_the_picture_once() {
        let xml = r#"<config><plate><metadata key="plater_id" value="1"/></plate><plate><metadata key="plater_id" value="2"/><metadata key="gcode_file" value="b"/><model_instance><metadata key="object_id" value="1"/></model_instance></plate></config>"#;
        let with = with_pick_file(xml, 2).unwrap();
        let line = "\n    <metadata key=\"pick_file\" value=\"Metadata/pick_2.png\"/>";
        assert_eq!(with.replace(line, ""), xml);
        assert!(with.contains(&format!("value=\"b\"/>{line}<model_instance>")), "{with}");
        assert_eq!(with_pick_file(&with, 2).unwrap(), with);
        assert_eq!(with_pick_file(xml, 3), None);
    }
}
