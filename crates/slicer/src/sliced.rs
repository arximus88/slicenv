//! Готовий `.gcode.3mf`, нарізаний раніше чи в іншій програмі: які пластини в ньому є й для чого
//! їх нарізано. Лише читання: сам файл не змінюється, а на друк іде як є.
//!
//! Файл чужий, тож кожен розмір обмежено за справді розпакованими даними, а не за заголовком ZIP,
//! і жодна назва з архіву не стає шляхом на диску: читаються лише записи з відомими назвами.
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufReader, Read, Write},
    path::Path,
};

use anyhow::{Context as _, Result, anyhow, ensure};
use md5::{Digest as _, Md5};
use quick_xml::events::{BytesStart, Event};
use serde_json::Value;

/// Більшого файлу не приймає ні принтер, ні Bambu Cloud.
pub const MAX_FILE: u64 = 1 << 30;
/// Скільки розпакованого G-code читати з однієї пластини.
pub const MAX_GCODE: u64 = 2 << 30;
const MAX_ENTRIES: usize = 8192;
/// Bambu Studio й OrcaSlicer створюють до 36 пластин.
const MAX_PLATES: usize = 64;
const MAX_CONFIG: u64 = 16 << 20;
const MAX_IMAGE: u64 = 8 << 20;
/// Скільки `3dmodel.model` переглянути в пошуку моделей.
const MAX_MODEL: u64 = 64 << 20;

type Zip = zip::ZipArchive<BufReader<File>>;

/// Чому файл не відкрито.
#[derive(Debug)]
pub enum Unreadable {
    /// Архів справний, але жодної нарізаної пластини в ньому немає.
    NoGcode { has_models: bool },
    TooLarge,
    /// Не 3MF, обірваний або пошкоджений.
    Broken(anyhow::Error),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    /// Нарізані пластини за номером; щонайменше одна.
    pub plates: Vec<Plate>,
    /// У файлі є й моделі: його можна відкрити як проєкт.
    pub has_models: bool,
}

impl Package {
    pub fn plate(&self, number: u32) -> Option<&Plate> {
        self.plates.iter().find(|p| p.number == number)
    }
}

/// Що файл каже про нарізану пластину. `None` — не каже нічого.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plate {
    pub number: u32,
    /// Код моделі принтера (`N2S`).
    pub model: Option<String>,
    /// Діаметр сопла, мм; у принтерах із двома соплами — перше.
    pub nozzle: Option<f64>,
    pub print_secs: Option<u64>,
    pub grams: Option<f64>,
    /// Філаменти, які витрачає пластина.
    pub filaments: Vec<Filament>,
    /// Тип столу, кодом завдання друку. Лише відомі коди: це значення йде в команду принтеру.
    pub bed_type: Option<&'static str>,
    /// Найвища температура столу, °C.
    pub bed_temp: Option<f64>,
    /// Скільки слотів філаменту в проєкті файлу (довжина `ams_mapping`).
    pub slots: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Filament {
    /// Номер слота, з одиниці.
    pub slot: u32,
    /// `PLA`, `PETG`…
    pub kind: String,
}

/// Коди типу столу із завдання друку і їхні назви в налаштуваннях проєкту.
const BEDS: [(&str, &str, &str); 6] = [
    ("cool_plate", "Cool Plate", "cool_plate_temp"),
    ("textured_cool_plate", "Textured Cool Plate", "textured_cool_plate_temp"),
    ("eng_plate", "Engineering Plate", "eng_plate_temp"),
    ("hot_plate", "High Temp Plate", "hot_plate_temp"),
    ("textured_plate", "Textured PEI Plate", "textured_plate_temp"),
    ("supertack_plate", "Supertack Plate", "supertack_plate_temp"),
];

/// Коди моделей за назвою (`printer_model` у налаштуваннях файлу), як у профілях Bambu Lab
/// обох рушіїв (`model_id`).
const MODELS: [(&str, &str); 15] = [
    ("Bambu Lab A1", "N2S"),
    ("Bambu Lab A1 mini", "N1"),
    ("Bambu Lab A2L", "N9"),
    ("Bambu Lab P1P", "C11"),
    ("Bambu Lab P1S", "C12"),
    ("Bambu Lab P2S", "N7"),
    ("Bambu Lab X1 Carbon", "BL-P001"),
    ("Bambu Lab X1", "BL-P002"),
    ("Bambu Lab X1E", "C13"),
    ("Bambu Lab X2D", "N6"),
    ("Bambu Lab H2D", "O1D"),
    ("Bambu Lab H2D Pro", "O1E"),
    ("Bambu Lab H2S", "O1S"),
    ("Bambu Lab H2C", "O1C2"),
    ("Bambu Lab H2C", "O1C"),
];

/// Модель, для якої нарізано: код із `slice_info.config`, а коли його немає — за назвою з
/// налаштувань. Командний рядок обох рушіїв лишає код порожнім. Код і назва, що суперечать одне
/// одному, — модель невідома.
fn printer_model(code: Option<String>, name: Option<&str>) -> Option<String> {
    let mut named = MODELS.iter().filter(|(n, _)| Some(*n) == name).map(|(_, code)| *code).peekable();
    match code {
        None => named.next().map(str::to_owned),
        Some(code) if named.peek().is_none() || named.any(|c| c == code) => Some(code),
        Some(_) => None,
    }
}

pub fn gcode_entry(plate: u32) -> String {
    format!("Metadata/plate_{plate}.gcode")
}

/// `Metadata/plate_<N><suffix>` → N. Лише звичний запис числа: `plate_01` — не пластина 1.
fn plate_number(name: &str, suffix: &str) -> Option<u32> {
    let digits = name.strip_prefix("Metadata/plate_")?.strip_suffix(suffix)?;
    let number: u32 = digits.parse().ok()?;
    (number > 0 && number.to_string() == digits).then_some(number)
}

fn read_entry(zip: &mut Zip, name: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut entry = zip.by_name(name).with_context(|| name.to_owned())?;
    (&mut entry).take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "{name}: more than {limit} bytes");
    Ok(bytes)
}

/// Запис, якого може й не бути; пошкоджений — помилка.
fn optional(zip: &mut Zip, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
    match zip.index_for_name(name) {
        Some(_) => read_entry(zip, name, limit).map(Some),
        None => Ok(None),
    }
}

/// Читає відомості про пластини. G-code тут не розпаковується: це робить [`unpack`].
pub fn read(path: &Path) -> Result<Package, Unreadable> {
    let broken = |e: anyhow::Error| Unreadable::Broken(e);
    let file = File::open(path).map_err(|e| broken(e.into()))?;
    if file.metadata().map_err(|e| broken(e.into()))?.len() > MAX_FILE {
        return Err(Unreadable::TooLarge);
    }
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|e| broken(e.into()))?;
    if zip.len() > MAX_ENTRIES {
        return Err(broken(anyhow!("{} entries", zip.len())));
    }
    let names: Vec<String> = zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).collect();
    let numbers: BTreeSet<u32> = names.iter().filter_map(|n| plate_number(n, ".gcode")).collect();
    let has_models = has_models(&mut zip, &names).map_err(broken)?;
    if numbers.is_empty() {
        return Err(Unreadable::NoGcode { has_models });
    }
    if numbers.len() > MAX_PLATES {
        return Err(broken(anyhow!("{} plates", numbers.len())));
    }
    let plates = plates(&mut zip, &numbers).map_err(broken)?;
    Ok(Package { plates, has_models })
}

fn has_models(zip: &mut Zip, names: &[String]) -> Result<bool> {
    if names.iter().any(|n| n.starts_with("3D/Objects/") && n.ends_with(".model")) {
        return Ok(true);
    }
    if zip.index_for_name("3D/3dmodel.model").is_none() {
        return Ok(false);
    }
    let entry = zip.by_name("3D/3dmodel.model")?;
    let mut reader = entry.take(MAX_MODEL);
    let needle = b"<object ";
    let (mut buffer, mut kept) = (vec![0u8; 64 * 1024], 0);
    loop {
        let read = reader.read(&mut buffer[kept..])?;
        if read == 0 {
            return Ok(false);
        }
        let end = kept + read;
        if memchr::memmem::find(&buffer[..end], needle).is_some() {
            return Ok(true);
        }
        // Кінець шматка — початок наступного: шукане могло розірватися.
        kept = end.min(needle.len() - 1);
        buffer.copy_within(end - kept..end, 0);
    }
}

fn plates(zip: &mut Zip, numbers: &BTreeSet<u32>) -> Result<Vec<Plate>> {
    let settings: Value = match optional(zip, "Metadata/project_settings.config", MAX_CONFIG)? {
        Some(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        None => Value::Null,
    };
    let info = match optional(zip, "Metadata/slice_info.config", MAX_CONFIG)? {
        Some(bytes) => slice_info(&String::from_utf8_lossy(&bytes))?,
        None => Vec::new(),
    };
    let slots = settings["filament_settings_id"].as_array().map_or(0, Vec::len).clamp(1, 64);
    numbers
        .iter()
        .map(|&number| {
            // Два описи однієї пластини або опис, що суперечить сам собі: не вірити нічому з них.
            let own: Vec<&Described> = info.iter().filter(|d| d.numbers.contains(&number)).collect();
            let contradictory = own.len() > 1 || own.iter().any(|d| d.contradictory);
            let mut plate = match own.first() {
                Some(described) if !contradictory => described.plate.clone(),
                _ => Plate { number, ..Plate::default() },
            };
            // Суперечливого опису назва з налаштувань не виправляє.
            plate.model = printer_model(plate.model.take(), settings["printer_model"].as_str()).filter(|_| !contradictory);
            let json: Value = optional(zip, &format!("Metadata/plate_{number}.json"), MAX_CONFIG)?
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let bed = json["bed_type"].as_str().and_then(known_bed).map(|(code, ..)| *code).or_else(|| {
                // У JSON пластини типу немає (сумісний режим) — він у налаштуваннях файлу.
                bed_code(settings["curr_bed_type"].as_str()?)
            });
            plate.bed_type = bed;
            plate.bed_temp = bed.and_then(|code| {
                let key = BEDS.iter().find(|(c, ..)| *c == code)?.2;
                [key.to_owned(), format!("{key}_initial_layer")]
                    .iter()
                    .filter_map(|key| hottest(&settings[key.as_str()]))
                    .reduce(f64::max)
            });
            plate.slots = slots;
            Ok(plate)
        })
        .collect()
}

/// Рядок [`BEDS`] за кодом із файлу.
fn known_bed(code: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    // Slicenv до 0.3.0 писав Engineering Plate кодом, якого рушії не знають.
    let code = if code == "engineering_plate" { "eng_plate" } else { code };
    BEDS.iter().find(|(known, ..)| *known == code)
}

/// Код завдання друку за назвою типу столу («Cool Plate» → `cool_plate`).
pub fn bed_code(bed_type: &str) -> Option<&'static str> {
    let key = crate::bed_type_key(bed_type);
    BEDS.iter().find(|(_, label, _)| *label == key).map(|(code, ..)| *code)
}

/// Назва типу столу за кодом (`cool_plate` → «Cool Plate»).
pub fn bed_label(code: &str) -> Option<&'static str> {
    known_bed(code).map(|(_, label, _)| *label)
}

fn hottest(value: &Value) -> Option<f64> {
    let number = |v: &Value| v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_f64());
    value.as_array()?.iter().filter_map(number).filter(|t: &f64| t.is_finite()).reduce(f64::max)
}

/// Перше додатне число рядка: `0.4`, `0.4,0.6`.
fn first_number(text: &str) -> Option<f64> {
    let number = text.split(|c: char| !(c.is_ascii_digit() || c == '.')).find(|p| !p.is_empty())?;
    number.parse().ok().filter(|n: &f64| n.is_finite() && *n > 0.0)
}

fn attribute(event: &BytesStart, key: &str) -> Option<String> {
    let found = event.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == key)?;
    let value = found.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Один `<plate>` із `slice_info.config`.
#[derive(Default)]
struct Described {
    plate: Plate,
    /// Усі номери, якими він себе назвав; у справного файлу — один.
    numbers: Vec<u32>,
    /// Перше значення кожного ключа, за яким файл звіряють із принтером.
    seen: Vec<(String, String)>,
    /// Той самий ключ має в ньому різні значення.
    contradictory: bool,
}

/// Пластини `slice_info.config`: кожна зі своїм принтером, часом і філаментами.
fn slice_info(xml: &str) -> Result<Vec<Described>> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut plates, mut current) = (Vec::new(), None::<Described>);
    loop {
        match reader.read_event().context("slice_info.config")? {
            Event::Start(e) if e.name().as_ref() == "plate" => current = Some(Described::default()),
            Event::End(e) if e.name().as_ref() == "plate" => {
                plates.extend(current.take().filter(|d| !d.numbers.is_empty()));
                ensure!(plates.len() <= MAX_PLATES, "slice_info.config: too many plates");
            }
            Event::Start(e) | Event::Empty(e) => {
                let Some(described) = &mut current else { continue };
                let plate = &mut described.plate;
                match e.name().as_ref() {
                    "metadata" => {
                        let (Some(key), Some(value)) = (attribute(&e, "key"), attribute(&e, "value")) else { continue };
                        if matches!(key.as_str(), "index" | "printer_model_id" | "nozzle_diameters") {
                            match described.seen.iter().find(|(k, _)| *k == key) {
                                Some((_, first)) => described.contradictory |= *first != value,
                                None => described.seen.push((key.clone(), value.clone())),
                            }
                        }
                        match key.as_str() {
                            "index" => {
                                plate.number = value.parse().unwrap_or(0);
                                described.numbers.extend(Some(plate.number).filter(|n| *n > 0));
                            }
                            "printer_model_id" => plate.model = Some(value),
                            "nozzle_diameters" => plate.nozzle = first_number(&value),
                            "prediction" => {
                                let secs = value.parse().ok().filter(|s: &f64| s.is_finite() && (1.0..1e8).contains(s));
                                plate.print_secs = secs.map(|s| s as u64);
                            }
                            "weight" => {
                                plate.grams = value.parse().ok().filter(|g: &f64| g.is_finite() && (0.0..1e6).contains(g));
                            }
                            _ => {}
                        }
                    }
                    "filament" => {
                        ensure!(plate.filaments.len() < 64, "slice_info.config: too many filaments");
                        plate.filaments.push(Filament {
                            slot: attribute(&e, "id").and_then(|v| v.parse().ok()).unwrap_or(0),
                            kind: attribute(&e, "type").map(|t| short(&t)).unwrap_or_default(),
                        });
                    }
                    _ => {}
                }
            }
            Event::Eof => return Ok(plates),
            _ => {}
        }
    }
}

/// Назва матеріалу для показу: один рядок, без керівних символів.
fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(24).collect()
}

/// Мініатюра пластини (PNG), якщо вона є і не завелика.
pub fn thumbnail(path: &Path, plate: u32) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(path).ok()?)).ok()?;
    read_entry(&mut zip, &format!("Metadata/plate_{plate}.png"), MAX_IMAGE).ok()
}

/// Розпаковує G-code пластини в `target`. Обрив архіву, інша контрольна сума чи завеликий розмір —
/// помилка, і файлу `target` не лишається. `stop` — чи робота вже нікому не потрібна.
pub fn unpack(path: &Path, plate: u32, target: &Path, stop: impl Fn() -> bool) -> Result<()> {
    let result = unpack_to(path, plate, target, stop);
    if result.is_err() {
        std::fs::remove_file(target).ok();
    }
    result
}

fn unpack_to(path: &Path, plate: u32, target: &Path, stop: impl Fn() -> bool) -> Result<()> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(path)?))?;
    let name = gcode_entry(plate);
    // Її звіряє й сам принтер.
    let expected = optional(&mut zip, &format!("{name}.md5"), 1024)?;
    let mut out = io::BufWriter::new(File::create(target)?);
    let mut entry = zip.by_name(&name)?;
    let (mut md5, mut size, mut buffer) = (Md5::new(), 0u64, vec![0u8; 256 * 1024]);
    loop {
        ensure!(!stop(), "cancelled");
        let read = entry.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        ensure!(size <= MAX_GCODE, "{name}: more than {MAX_GCODE} bytes");
        md5.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
    }
    out.flush()?;
    ensure!(size > 0, "{name} is empty");
    if let Some(expected) = expected {
        let actual: String = md5.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let expected = String::from_utf8_lossy(&expected);
        ensure!(expected.trim().eq_ignore_ascii_case(&actual), "{name}: checksum mismatch");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(path: &Path, files: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    const INFO: &str = r##"<?xml version="1.0"?><config><header/>
      <plate><metadata key="index" value="1"/><metadata key="printer_model_id" value="N2S"/>
        <metadata key="nozzle_diameters" value="0.4"/><metadata key="prediction" value="1092"/><metadata key="weight" value="3.65"/>
        <filament id="1" type="PLA" color="#00AE42" used_g="3.65"/></plate>
      <plate><metadata key="index" value="10"/><metadata key="printer_model_id" value="C12"/>
        <metadata key="nozzle_diameters" value="0.6,0.6"/><metadata key="prediction" value="60"/><metadata key="weight" value="12"/>
        <filament id="1" type="PETG"/><filament id="3" type="PLA"/></plate></config>"##;

    #[test]
    fn every_plate_has_its_own_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        pack(&path, &[
            ("Metadata/plate_10.gcode", "G1"),
            ("Metadata/plate_1.gcode", "G1"),
            ("Metadata/plate_1.gcode.md5", "x"),
            // Не пластини: чужий запис числа, нуль, інша тека.
            ("Metadata/plate_01.gcode", "G1"),
            ("Metadata/plate_0.gcode", "G1"),
            ("../plate_5.gcode", "G1"),
            ("Metadata/slice_info.config", INFO),
            ("Metadata/plate_1.json", r#"{"bed_type":"textured_plate"}"#),
            ("Metadata/plate_10.json", r#"{"bed_type":"M104 S300"}"#),
            (
                "Metadata/project_settings.config",
                r#"{"curr_bed_type":"High Temp Plate","filament_settings_id":["a","b","c"],"textured_plate_temp":["55","60"],"textured_plate_temp_initial_layer":["65","60"]}"#,
            ),
            ("3D/3dmodel.model", "<model><resources></resources><build/></model>"),
        ]);
        let package = read(&path).unwrap();
        assert!(!package.has_models);
        assert_eq!(package.plates.iter().map(|p| p.number).collect::<Vec<_>>(), [1, 10]);
        let (one, ten) = (package.plate(1).unwrap(), package.plate(10).unwrap());
        assert_eq!((one.model.as_deref(), one.nozzle, one.print_secs, one.grams), (Some("N2S"), Some(0.4), Some(1092), Some(3.65)));
        assert_eq!((one.bed_type, one.bed_temp, one.slots), (Some("textured_plate"), Some(65.0), 3));
        assert_eq!((ten.model.as_deref(), ten.nozzle, ten.print_secs), (Some("C12"), Some(0.6), Some(60)));
        assert_eq!(ten.filaments, [Filament { slot: 1, kind: "PETG".into() }, Filament { slot: 3, kind: "PLA".into() }]);
        // Невідомий код столу з файлу в команду не потрапляє.
        assert_eq!(ten.bed_type, Some("hot_plate"));
        assert!(package.plate(2).is_none());
    }

    #[test]
    fn missing_or_contradicting_facts_stay_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        pack(&path, &[("Metadata/plate_2.gcode", "G1")]);
        assert_eq!(read(&path).unwrap().plates, [Plate { number: 2, slots: 1, ..Plate::default() }]);
        let plate = r#"<plate><metadata key="index" value="2"/><metadata key="printer_model_id" value="N2S"/></plate>"#;
        pack(&path, &[
            ("Metadata/plate_2.gcode", "G1"),
            ("Metadata/slice_info.config", &format!("<config>{plate}{}</config>", plate.replace("N2S", "N7"))),
        ]);
        assert_eq!(read(&path).unwrap().plates[0].model, None);
    }

    /// Один ключ із різними значеннями в тому самому `<plate>`: жодному не вірити, і назва
    /// принтера в налаштуваннях цього не виправляє.
    #[test]
    fn a_plate_that_contradicts_itself_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        let plates = |metadata: &[(&str, &str)]| {
            let lines: String = metadata.iter().map(|(k, v)| format!(r#"<metadata key="{k}" value="{v}"/>"#)).collect();
            pack(&path, &[
                ("Metadata/plate_1.gcode", "G1"),
                ("Metadata/plate_2.gcode", "G1"),
                ("Metadata/slice_info.config", &format!(r#"<config><plate>{lines}<filament id="1" type="PLA"/></plate></config>"#)),
                ("Metadata/project_settings.config", r#"{"printer_model":"Bambu Lab A1"}"#),
            ]);
            read(&path).unwrap().plates
        };
        let good = [("index", "1"), ("printer_model_id", "N2S"), ("nozzle_diameters", "0.4")];
        let facts = |p: &Plate| (p.model.clone(), p.nozzle, p.filaments.len());
        assert_eq!(facts(&plates(&good)[0]), (Some("N2S".into()), Some(0.4), 1));
        // Повтор того самого значення — не суперечність.
        assert_eq!(facts(&plates(&[&good[..], &good[..]].concat())[0]), (Some("N2S".into()), Some(0.4), 1));
        for extra in [("printer_model_id", "C12"), ("nozzle_diameters", "0.6"), ("index", "2"), ("index", "x")] {
            for metadata in [[&good[..], &[extra]].concat(), [&[extra], &good[..]].concat()] {
                let read = plates(&metadata);
                assert_eq!(facts(&read[0]), (None, None, 0), "{metadata:?}");
                assert_eq!(read[0].number, 1);
                // Другий номер теж не отримує опису, якому вірити не можна.
                assert_eq!((read[1].number, read[1].nozzle, read[1].filaments.len()), (2, None, 0), "{metadata:?}");
            }
        }
    }

    /// Пакет сумісного режиму, з кодом моделі й без нього, з описом пластини й без: ті самі факти.
    #[test]
    fn our_own_package_reads_like_an_engine_archive() {
        use crate::safe_mode::{GcodeSummary, PackageMeta, PlateAssets, attach_plate_assets, package_gcode};
        let dir = tempfile::tempdir().unwrap();
        let gcode = dir.path().join("plate_2.gcode");
        std::fs::write(&gcode, "G1 X1\n").unwrap();
        let settings = serde_json::json!({
            "printer_model": "Bambu Lab A1", "nozzle_diameter": ["0.6"], "curr_bed_type": "Engineering Plate",
            "filament_type": ["PLA", "PETG"], "filament_settings_id": ["a", "b"],
            "eng_plate_temp": ["60", "70"], "eng_plate_temp_initial_layer": ["65", "75"],
        });
        let summary = GcodeSummary { print_time: Some(60.0), filament_grams: Some(3.5), filament_g: vec![0.0, 3.5], ..Default::default() };
        let expected = Plate {
            number: 2,
            model: Some("N2S".into()),
            nozzle: Some(0.6),
            print_secs: Some(60),
            grams: Some(3.5),
            filaments: vec![Filament { slot: 2, kind: "PETG".into() }],
            bed_type: Some("eng_plate"),
            bed_temp: Some(75.0),
            slots: 2,
        };
        for code in ["N2S", ""] {
            let path = dir.path().join("a.gcode.3mf");
            let meta = PackageMeta { printer_model_id: code.into(), ..Default::default() };
            package_gcode(&gcode, &path, 2, &summary, settings.as_object().unwrap(), &meta).unwrap();
            assert_eq!(read(&path).unwrap().plates, std::slice::from_ref(&expected), "{code:?}");
            let json = format!(r#"{{"bed_type":"{}"}}"#, bed_code("Engineering Plate").unwrap());
            attach_plate_assets(&path, 2, &PlateAssets { json: Some(json.into_bytes()), ..Default::default() }).unwrap();
            assert_eq!(read(&path).unwrap().plates, std::slice::from_ref(&expected), "{code:?}");
        }
    }

    /// Назва, код і старий код Slicenv — одна таблиця.
    #[test]
    fn every_bed_has_one_code_and_one_name() {
        for (code, label, _) in BEDS {
            assert_eq!((bed_code(label), bed_label(code)), (Some(code), Some(label)));
        }
        assert!(crate::BED_TYPES.iter().all(|label| bed_code(label).is_some()));
        assert_eq!(bed_code("Smooth PEI Plate"), Some("hot_plate"));
        assert_eq!(bed_label("engineering_plate"), Some("Engineering Plate"));
        assert_eq!((bed_code("Custom"), bed_label("pei_plate_x")), (None, None));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        pack(&path, &[("Metadata/plate_1.gcode", "G1"), ("Metadata/plate_1.json", r#"{"bed_type":"engineering_plate"}"#)]);
        assert_eq!(read(&path).unwrap().plates[0].bed_type, Some("eng_plate"));
    }

    #[test]
    fn files_that_cannot_be_printed_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(matches!(read(&path), Err(Unreadable::Broken(_))));
        pack(&path, &[("3D/3dmodel.model", "<model><resources><object id=\"1\"/></resources></model>")]);
        assert!(matches!(read(&path), Err(Unreadable::NoGcode { has_models: true })));
        pack(&path, &[("Metadata/slice_info.config", "<config/>")]);
        assert!(matches!(read(&path), Err(Unreadable::NoGcode { has_models: false })));
        pack(&path, &[("Metadata/plate_1.gcode", "G1"), ("Metadata/slice_info.config", "<config><plate></config>")]);
        assert!(matches!(read(&path), Err(Unreadable::Broken(_))));
        // Обірваний архів: змісту ZIP наприкінці вже немає.
        pack(&path, &[("Metadata/plate_1.gcode", "G1")]);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        assert!(matches!(read(&path), Err(Unreadable::Broken(_))));
        File::create(&path).unwrap().set_len(MAX_FILE + 1).unwrap();
        assert!(matches!(read(&path), Err(Unreadable::TooLarge)));
    }

    #[test]
    fn a_config_that_unpacks_without_end_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        let bomb = " ".repeat(MAX_CONFIG as usize + 1);
        pack(&path, &[("Metadata/plate_1.gcode", "G1"), ("Metadata/slice_info.config", &bomb)]);
        assert!(std::fs::metadata(&path).unwrap().len() < 100_000);
        assert!(matches!(read(&path), Err(Unreadable::Broken(_))));
    }

    #[test]
    fn models_are_found_across_read_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        for pad in [0, 64 * 1024 - 3, 64 * 1024 + 11] {
            let model = format!("{}<object id=\"1\">", " ".repeat(pad));
            pack(&path, &[("Metadata/plate_1.gcode", "G1"), ("3D/3dmodel.model", &model)]);
            assert!(read(&path).unwrap().has_models, "{pad}");
        }
        pack(&path, &[("Metadata/plate_1.gcode", "G1"), ("3D/Objects/a.model", "")]);
        assert!(read(&path).unwrap().has_models);
    }

    #[test]
    fn unpacks_the_chosen_plate_and_checks_its_sum() {
        let dir = tempfile::tempdir().unwrap();
        let (path, target) = (dir.path().join("a.gcode.3mf"), dir.path().join("plate_2.gcode"));
        let sum = |text: &str| Md5::digest(text).iter().map(|b| format!("{b:02X}")).collect::<String>();
        pack(&path, &[
            ("Metadata/plate_1.gcode", "one"),
            ("Metadata/plate_2.gcode", "two"),
            ("Metadata/plate_2.gcode.md5", &sum("two")),
            ("Metadata/plate_3.gcode", "three"),
            ("Metadata/plate_3.gcode.md5", &sum("other")),
        ]);
        let before = std::fs::read(&path).unwrap();
        unpack(&path, 2, &target, || false).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "two");
        // Помилка не лишає після себе половини файлу.
        assert!(unpack(&path, 3, &target, || false).is_err() && !target.exists());
        assert!(unpack(&path, 4, &target, || false).is_err() && !target.exists());
        assert!(unpack(&path, 1, &target, || true).is_err() && !target.exists());
        unpack(&path, 1, &target, || false).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before, "сам файл не змінюється");
    }

    #[test]
    fn the_printer_is_known_by_name_when_the_code_is_empty() {
        let model = |code: Option<&str>, name| printer_model(code.map(str::to_owned), name);
        assert_eq!(model(None, Some("Bambu Lab A1")).as_deref(), Some("N2S"));
        assert_eq!(model(Some("O1C"), Some("Bambu Lab H2C")).as_deref(), Some("O1C"));
        assert_eq!(model(Some("Z9"), Some("Bambu Lab Z9")).as_deref(), Some("Z9"), "нова модель — за кодом");
        assert_eq!(model(Some("N2S"), None).as_deref(), Some("N2S"));
        assert_eq!(model(Some("N2S"), Some("Bambu Lab A1 mini")), None, "суперечать одне одному");
        assert_eq!(model(None, Some("Voron 2.4")), None);
        assert_eq!(model(None, None), None);
    }
}
