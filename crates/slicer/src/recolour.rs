//! Новий колір філаменту в готовій нарізці — без нової нарізки.
//!
//! Шлях друку від кольору не залежить: у Bambu Studio 2.7 й OrcaSlicer 2.4 той самий вхід із
//! різним `filament_colour` дає той самий рух, а об’єми промивки рушій бере готовими з
//! `flush_volumes_matrix` проєкту, за кольорами їх не перераховує. Колір лежить у пакеті лише
//! як дані, і всі ці місця тут переписуються:
//! - `Metadata/slice_info.config` — `<filament color>`: за ним Bambu Connect, Studio й принтер
//!   зіставляють філамент із котушками AMS;
//! - `Metadata/project_settings.config` і блок конфігу в G-code — `filament_colour`,
//!   `extruder_colour` (його Orca копіює з кольорів філаменту), `filament_multi_colour`;
//! - `Metadata/plate_N.json` — `filament_colors`;
//! - `Metadata/plate_N.gcode.md5` — контрольна сума зміненого G-code.
//!
//! Виняток — власний G-code профілю, який сам підставляє колір (`{filament_colour[0]}` у
//! макросі Klipper), і `post_process`: що вони зробили б з новим кольором, знає лише нова
//! нарізка, тож тут — помилка, а не файл зі старим кольором усередині.

use std::{
    fs,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};

use crate::SliceOutput;

const COLOUR: &str = "filament_colour";
const MULTI: &str = "filament_multi_colour";

/// Копія нарізки пластини `plate` з новими кольорами слотів (`(слот з 0, #RRGGBB)`), у власній
/// теці поруч. Файли `output` не змінюються: на них посилається кеш нарізок.
pub fn recolour(output: &SliceOutput, plate: u32, colours: &[(usize, String)]) -> Result<SliceOutput> {
    let source = &output.gcode_3mf;
    let parent = source.parent().context("нарізка без теки")?;
    let name = source.file_name().context("нарізка без назви")?;
    let work = tempfile::Builder::new().prefix("colour-").tempdir_in(parent)?;
    let gcode_name = format!("plate_{plate}.gcode");
    let gcode_entry = format!("Metadata/{gcode_name}");
    let md5_entry = format!("{gcode_entry}.md5");
    let json_entry = format!("Metadata/plate_{plate}.json");

    let mut archive = zip::ZipArchive::new(BufReader::new(fs::File::open(source)?))?;
    let mut settings: Map<String, Value> = serde_json::from_str(&text(&mut archive, "Metadata/project_settings.config")?)
        .context("project_settings.config")?;
    if let Some(key) = colour_dependent(&settings) {
        bail!("{key} залежить від кольору філаменту");
    }
    if let Ok(custom) = text(&mut archive, "Metadata/custom_gcode_per_layer.xml") {
        ensure!(!custom.contains("_colour"), "G-code шарів залежить від кольору філаменту");
    }
    let before = list(&settings, COLOUR);
    for (slot, _) in colours {
        ensure!(*slot < before.len(), "у нарізці немає філаменту {}", slot + 1);
    }

    // G-code: рядки конфігу — нові, решта байт у байт.
    let gcode = work.path().join(&gcode_name);
    {
        let input = BufReader::with_capacity(1 << 20, archive.by_name(&gcode_entry)?);
        let mut out = BufWriter::with_capacity(1 << 20, fs::File::create(&gcode)?);
        let replaced = recolour_gcode(input, &mut out, &before, colours)?;
        out.flush()?;
        ensure!(replaced, "у G-code немає {COLOUR}");
    }

    recolour_config(&mut settings, colours);
    let mut pretty = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut pretty,
        serde_json::ser::PrettyFormatter::with_indent(b"    "),
    );
    serde::Serialize::serialize(&settings, &mut ser)?;

    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut zip = zip::ZipWriter::new(BufWriter::new(fs::File::create(work.path().join(name))?));
    let mut info_seen = false;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        let entry_name = entry.name()?.into_owned();
        let changed: Vec<u8> = match entry_name.as_str() {
            "Metadata/project_settings.config" => pretty.clone(),
            "Metadata/slice_info.config" => {
                drop(entry);
                info_seen = true;
                slice_info(&text(&mut archive, &entry_name)?, colours)?.into_bytes()
            }
            n if n == json_entry => {
                drop(entry);
                plate_json(&text(&mut archive, &entry_name)?, colours)?
            }
            n if n == md5_entry => md5_hex(&gcode)?.into_bytes(),
            n if n == gcode_entry => {
                zip.start_file(entry_name.as_str(), options.large_file(fs::metadata(&gcode)?.len() >= u64::from(u32::MAX)))?;
                io::copy(&mut fs::File::open(&gcode)?, &mut zip)?;
                continue;
            }
            _ => {
                zip.raw_copy_file(entry)?;
                continue;
            }
        };
        zip.start_file(entry_name.as_str(), options)?;
        zip.write_all(&changed)?;
    }
    zip.finish()?.flush()?;
    ensure!(info_seen, "у нарізці немає slice_info.config");
    // Прев’ю бере оцінки рушія поруч із G-code.
    let result = parent.join("result.json");
    if result.is_file() {
        fs::copy(result, work.path().join("result.json"))?;
    }
    Ok(SliceOutput { gcode_3mf: work.keep().join(name), ..output.clone() })
}

fn text<R: Read + io::Seek>(archive: &mut zip::ZipArchive<R>, name: &str) -> Result<String> {
    let mut text = String::new();
    archive.by_name(name).with_context(|| name.to_owned())?.read_to_string(&mut text)?;
    Ok(text)
}

/// Ключ налаштувань, чий результат у G-code залежить від кольору.
fn colour_dependent(settings: &Map<String, Value>) -> Option<&str> {
    fn any(value: &Value, test: &dyn Fn(&str) -> bool) -> bool {
        match value {
            Value::String(s) => test(s),
            Value::Array(items) => items.iter().any(|v| any(v, test)),
            _ => false,
        }
    }
    settings
        .iter()
        .find(|(key, value)| {
            (key.ends_with("_gcode") && any(value, &|s| s.contains("_colour")))
                || (key.as_str() == "post_process" && any(value, &|s| !s.trim().is_empty()))
        })
        .map(|(key, _)| key.as_str())
}

fn list(settings: &Map<String, Value>, key: &str) -> Vec<String> {
    match settings.get(key) {
        Some(Value::Array(items)) => items.iter().map(|v| v.as_str().unwrap_or_default().to_owned()).collect(),
        Some(Value::String(s)) => s.split(';').map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// Кілька кольорів однієї нитки (`#1F4FBF #B0258C`) — властивість котушки, а не вибраний
/// колір: переписується лише однобарвний запис.
fn single(colour: &str) -> bool {
    !colour.trim().contains(' ')
}

/// Кольори слотів у конфігу проєкту: `filament_colour` і однобарвний `filament_multi_colour`.
/// `true` — щось змінилось.
pub(crate) fn recolour_config(settings: &mut Map<String, Value>, colours: &[(usize, String)]) -> bool {
    let mut changed = false;
    for key in [COLOUR, MULTI] {
        let mut items = list(settings, key);
        let before = items.clone();
        for (slot, hex) in colours {
            if let Some(item) = items.get_mut(*slot).filter(|c| key == COLOUR || single(c)) {
                item.clone_from(hex);
            }
        }
        if items != before {
            settings.insert(key.to_owned(), Value::from(items));
            changed = true;
        }
    }
    changed
}

/// Копіює G-code, замінюючи кольори в рядках конфігу; `false` — `filament_colour` не знайдено.
fn recolour_gcode(
    mut input: impl BufRead,
    out: &mut impl Write,
    before: &[String],
    colours: &[(usize, String)],
) -> Result<bool> {
    let mut found = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(found);
        }
        let new = line
            .starts_with(b"; ")
            .then(|| std::str::from_utf8(&line).ok()?[2..].split_once(" = "))
            .flatten()
            .and_then(|(key, value)| {
                let body = value.trim_end_matches(['\r', '\n']);
                let mut items: Vec<&str> = body.split(';').collect();
                match key {
                    COLOUR => found = true,
                    MULTI => {}
                    // Колір екструдера Orca копіює з філаментів; власний колір принтера — не наш.
                    "extruder_colour" if items == before => {}
                    _ => return None,
                }
                for (slot, hex) in colours {
                    if let Some(item) = items.get_mut(*slot).filter(|c| key != MULTI || single(c)) {
                        *item = hex;
                    }
                }
                Some(format!("; {key} = {}{}", items.join(";"), &value[body.len()..]))
            });
        match new {
            Some(new) => out.write_all(new.as_bytes())?,
            None => out.write_all(&line)?,
        }
    }
}

/// `<filament id="слот з 1" … color="…">`; решта тексту — без змін.
fn slice_info(xml: &str, colours: &[(usize, String)]) -> Result<String> {
    let tag = regex::Regex::new(r"<filament\s[^>]*>")?;
    let id = regex::Regex::new(r#"\sid="(\d+)""#)?;
    let colour = regex::Regex::new(r#"(\scolor=")[^"]*""#)?;
    Ok(tag
        .replace_all(xml, |found: &regex::Captures| {
            let tag = &found[0];
            let slot = id.captures(tag).and_then(|c| c[1].parse::<usize>().ok());
            match colours.iter().find(|(s, _)| slot == Some(s + 1)) {
                Some((_, hex)) => colour.replace(tag, format!("${{1}}{hex}\"")).into_owned(),
                None => tag.to_owned(),
            }
        })
        .into_owned())
}

/// `filament_colors` пластини: перелік лише вжитих філаментів, номери — у `filament_ids`.
fn plate_json(json: &str, colours: &[(usize, String)]) -> Result<Vec<u8>> {
    let mut json: Value = serde_json::from_str(json)?;
    let ids: Vec<usize> = json["filament_ids"]
        .as_array()
        .map(|ids| ids.iter().filter_map(|v| Some(v.as_u64()? as usize)).collect())
        .unwrap_or_default();
    if let Some(items) = json.get_mut("filament_colors").and_then(Value::as_array_mut) {
        for (item, id) in items.iter_mut().zip(ids) {
            if let Some((_, hex)) = colours.iter().find(|(slot, _)| *slot == id) {
                *item = Value::from(hex.as_str());
            }
        }
    }
    Ok(serde_json::to_vec(&json)?)
}

/// MD5 файла великими літерами, як у пакетах Bambu Studio.
fn md5_hex(path: &Path) -> Result<String> {
    use md5::{Digest as _, Md5};
    let mut file = fs::File::open(path)?;
    let mut hash = Md5::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match io::Read::read(&mut file, &mut buf)? {
            0 => break,
            n => hash.update(&buf[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02X}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn md5_matches_known_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        // Останній зразок більший за буфер читання.
        for (data, md5) in [
            (Vec::new(), "D41D8CD98F00B204E9800998ECF8427E"),
            (b"abc".to_vec(), "900150983CD24FB0D6963F7D28E17F72"),
            (vec![b'a'; 1_000_000], "7707D6AE4E027C70EEA2A935C2296F21"),
        ] {
            fs::write(&path, data).unwrap();
            assert_eq!(md5_hex(&path).unwrap(), md5);
        }
    }

    const GCODE: &str = "; HEADER_BLOCK_START\n; extruder_colour = #FFFFFF;#F6DA5A\n; filament_colour = #FFFFFF;#F6DA5A\r\n; filament_multi_colour = #FF8040;#1F4FBF #B0258C\n; note = #FFFFFF\nG1 X1 E1\n; filament_type = PLA;PLA\n";

    fn package(dir: &Path, start_gcode: &str) -> SliceOutput {
        let path = dir.join("m-plate1.gcode.3mf");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let settings = json!({
            "filament_colour": ["#FFFFFF", "#F6DA5A"], "filament_multi_colour": ["#FF8040", "#1F4FBF #B0258C"],
            "machine_start_gcode": start_gcode, "post_process": [], "layer_height": "0.2",
        });
        for (name, body) in [
            ("Metadata/plate_1.png", "png".to_owned()),
            ("Metadata/project_settings.config", settings.to_string()),
            ("Metadata/plate_1.gcode", GCODE.to_owned()),
            ("Metadata/plate_1.gcode.md5", "0".repeat(32)),
            ("Metadata/plate_1.json", r##"{"bed_type":"textured_plate","filament_colors":["#F6DA5A","#FFFFFF"],"filament_ids":[1,0],"nozzle_diameter":0.4000000059604645}"##.to_owned()),
            ("Metadata/slice_info.config", r##"<config><plate><filament id="1" type="PLA" color="#FFFFFF" used_g="1"/><filament id="2" type="PLA" color="#F6DA5A" used_g="2"/></plate></config>"##.to_owned()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        fs::write(dir.join("plate_1.gcode"), GCODE).unwrap();
        fs::write(dir.join("result.json"), "{}").unwrap();
        SliceOutput {
            gcode_3mf: path,
            print_time: Duration::from_secs(5),
            filament_grams: 1.0,
            layer_height: 0.2,
            elapsed: Duration::ZERO,
            warnings: Vec::new(),
            compatibility_note: None,
        }
    }

    fn read(path: &Path, name: &str) -> String {
        text(&mut zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap(), name).unwrap()
    }

    /// Новий колір — у кожному місці пакета, де він є; рух, інший слот і двоколірна нитка —
    /// без змін; оригінал (на нього посилається кеш нарізок) не зачеплено.
    #[test]
    fn package_carries_the_new_colour_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let out = package(dir.path(), "G28");
        let original = fs::read(&out.gcode_3mf).unwrap();
        let new = recolour(&out, 1, &[(0, "#0A2989".into())]).unwrap();
        assert_ne!(new.gcode_3mf, out.gcode_3mf);
        assert_eq!(new.gcode_3mf.file_name(), out.gcode_3mf.file_name());
        assert_eq!(fs::read(&out.gcode_3mf).unwrap(), original);

        let gcode = read(&new.gcode_3mf, "Metadata/plate_1.gcode");
        assert_eq!(
            gcode,
            GCODE
                .replace("_colour = #FFFFFF;", "_colour = #0A2989;")
                .replace("#FF8040", "#0A2989")
        );
        // Поруч — той самий G-code (його бере Klipper) і оцінки рушія для «Перегляду».
        assert_eq!(fs::read_to_string(new.gcode_3mf.with_file_name("plate_1.gcode")).unwrap(), gcode);
        assert!(new.gcode_3mf.with_file_name("result.json").is_file());
        let md5 = md5_hex(&new.gcode_3mf.with_file_name("plate_1.gcode")).unwrap();
        assert_eq!(read(&new.gcode_3mf, "Metadata/plate_1.gcode.md5"), md5);

        let settings: Value = serde_json::from_str(&read(&new.gcode_3mf, "Metadata/project_settings.config")).unwrap();
        assert_eq!(settings["filament_colour"], json!(["#0A2989", "#F6DA5A"]));
        assert_eq!(settings["filament_multi_colour"], json!(["#0A2989", "#1F4FBF #B0258C"]));
        assert_eq!(settings["layer_height"], "0.2");
        let info = read(&new.gcode_3mf, "Metadata/slice_info.config");
        assert!(info.contains(r##"<filament id="1" type="PLA" color="#0A2989" used_g="1"/>"##), "{info}");
        assert!(info.contains(r##"<filament id="2" type="PLA" color="#F6DA5A" used_g="2"/>"##), "{info}");
        let json = read(&new.gcode_3mf, "Metadata/plate_1.json");
        assert!(json.contains(r##""filament_colors":["#F6DA5A","#0A2989"]"##), "{json}");
        assert!(json.contains("0.4000000059604645"), "{json}");
        assert_eq!(read(&new.gcode_3mf, "Metadata/plate_1.png"), "png");
    }

    #[test]
    fn second_slot_leaves_the_first_alone() {
        let dir = tempfile::tempdir().unwrap();
        let out = package(dir.path(), "G28");
        let new = recolour(&out, 1, &[(1, "#00AE42".into())]).unwrap();
        let gcode = read(&new.gcode_3mf, "Metadata/plate_1.gcode");
        assert!(gcode.contains("; filament_colour = #FFFFFF;#00AE42\r\n"), "{gcode}");
        assert!(gcode.contains("; filament_multi_colour = #FF8040;#1F4FBF #B0258C\n"), "{gcode}");
        // Слота, якого в нарізці немає, не вигадуємо.
        assert!(recolour(&out, 1, &[(2, "#00AE42".into())]).is_err());
    }

    /// Макрос, який сам підставляє колір, мав би в руховій частині старий — потрібна нарізка.
    #[test]
    fn colour_in_custom_gcode_needs_a_new_slice() {
        let dir = tempfile::tempdir().unwrap();
        let out = package(dir.path(), "START_PRINT COLOR={filament_colour[0]}");
        let error = recolour(&out, 1, &[(0, "#0A2989".into())]).unwrap_err();
        assert!(error.to_string().contains("machine_start_gcode"), "{error:#}");
        let left = fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().path().is_dir()).count();
        assert_eq!(left, 0, "невдала спроба не лишає теки");
        let scripts = serde_json::from_value(json!({"post_process": ["/bin/script"]})).unwrap();
        assert_eq!(colour_dependent(&scripts), Some("post_process"));
    }
}
