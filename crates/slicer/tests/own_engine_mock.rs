//! Запобіжники власного рушія на підставних `slicenv-engine` і OrcaSlicer: що Slicenv передає
//! рушієві, коли не нарізає взагалі й що робить з небезпечним G-code. Справжній рушій —
//! `crates/mcp/tests/own_engine.rs`.
#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt as _, path::Path, path::PathBuf};

use project::{Primitive, Project, VolumeKind};
use serde_json::{Map, Value, json};
use slicer::{Engine, EngineKind, FailureKind, Overrides, PresetStore, Selection, SliceFailure, SliceOutput, SliceRequest};

/// Безпечний G-code: нагрів за профілем, три шари, наприкінці все вимкнено.
const GOOD: &str = "\
; HEADER_BLOCK_START
; model printing time: 50s; total estimated time: 1m 0s
; total layer number: 3
; HEADER_BLOCK_END
M190 S65
M109 S220
M83
; CHANGE_LAYER
; FEATURE: Outer wall
G1 X120 Y120 Z0.2 E1
; CHANGE_LAYER
M140 S60
G1 X130 E1
; CHANGE_LAYER
G1 X120 Z0.6 E1
; FEATURE: Custom
M140 S0
M104 S0
; filament used [g] = 1.25
; layer_height = 0.2
";

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Bench {
    dir: tempfile::TempDir,
    store: PresetStore,
}

impl Bench {
    /// Один на процес: рушій OrcaSlicer і тека кешу беруться з оточення.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let defaults = json!({
            "printer_model": "Bambu Lab A1", "printable_area": ["0x0", "256x0", "256x256", "0x256"], "printable_height": "256",
            "nozzle_temperature": ["200"], "nozzle_temperature_initial_layer": ["220"], "nozzle_temperature_range_high": ["240"],
            "curr_bed_type": "Cool Plate", "textured_plate_temp": ["60"], "textured_plate_temp_initial_layer": ["65"],
            "initial_layer_print_height": "0.2", "layer_height": "0.2", "wall_loops": "2", "sparse_infill_density": "15%", "brim_width": "0",
            "extruder_offset": ["0x0"], "belt_printer": "0", "machine_max_speed_x": ["500"], "filament_type": ["PLA"],
            "print_host": "", "printhost_apikey": "", "printhost_cafile": "", "print_host_webui": "",
        });
        fs::write(root.join("defaults.json"), defaults.to_string()).unwrap();
        script(
            &root.join("orca"),
            &format!(
                "case \"$1\" in\n--help) printf 'OrcaSlicer-02.05.05.00\\n --slice --export-settings\\n';;\n\
                 --export-settings) cp '{}/defaults.json' \"$2\";;\n*) exit 9;;\nesac",
                root.display()
            ),
        );
        for (kind, name, extra) in [
            // Адреса й ключ принтера лежать саме в профілі людини.
            ("machine", "A1", json!({"print_host": "192.0.2.7", "printhost_apikey": "таємниця", "print_host_webui": "http://192.0.2.7"})),
            ("process", "Fine", json!({"layer_height": "0.2"})),
            ("filament", "PLA", json!({"nozzle_temperature": ["220"]})),
        ] {
            let mut body = json!({"name": name, "type": kind, "instantiation": "true"});
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let folder = root.join("profiles/BBL").join(kind);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(format!("{name}.json")), body.to_string()).unwrap();
        }
        // SAFETY: єдиний тест у цьому бінарнику, інших потоків ще немає.
        unsafe {
            std::env::set_var("HOME", root.join("home"));
            std::env::set_var("XDG_CACHE_HOME", root.join("cache"));
            std::env::set_var("ORCA_SLICER", root.join("orca"));
        }
        let store = PresetStore::open_with_own_root(&root.join("profiles"), &root.join("own")).unwrap();
        Self { dir, store }
    }

    /// Підставний рушій версії `version`: на пробну деталь віддає `probe`, на пластину — `plate`.
    fn engine(&self, version: &str, probe: &str, plate: &str) -> Engine {
        let folder = tempfile::tempdir_in(self.dir.path()).unwrap().keep();
        fs::write(folder.join("probe.gcode"), probe).unwrap();
        fs::write(folder.join("plate.gcode"), plate).unwrap();
        let path = folder.join("slicenv-engine");
        script(
            &path,
            &format!(
                "D='{}'\ncase \"$1\" in\ncapabilities) echo '{{\"preview\":1,\"slice\":1}}';;\n\
                 --version) echo 'slicenv-engine {version} protocol 1';;\n\
                 slice) N=$(basename \"$2\" .stl); cp \"$D/$N.gcode\" \"$3\"; cp \"$5\" \"$D/$N.settings\"\n\
                 echo '{{\"layers\":3,\"seconds\":60,\"ignored\":[]}}';;\n*) exit 2;;\nesac",
                folder.display()
            ),
        );
        Engine { kind: EngineKind::Slicenv, path }
    }

    fn slice(&self, engine: &Engine, project: &Project, overrides: Overrides) -> anyhow::Result<SliceOutput> {
        let input = self.dir.path().join("model.3mf");
        project.save_3mf(&input).unwrap();
        let selection = Selection {
            machine: "A1".into(),
            process: "Fine".into(),
            filament: "PLA".into(),
            bed_type: "Textured PEI Plate".into(),
        };
        slicer::slice_with_engine(engine, &self.store, &SliceRequest { input, plate: 1, allow_newer_file: false, selection, overrides })
    }

    /// Готові файли, які хтось міг би надрукувати.
    fn ready(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
                if path.is_dir() {
                    walk(&path, out);
                } else if path.to_string_lossy().ends_with(".gcode.3mf") {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        // Уся тека, а не лише `cache`: на macOS кеш лежить у `home/Library/Caches`.
        walk(self.dir.path(), &mut out);
        out
    }
}

fn cube() -> Project {
    let mut project = Project::default();
    project.add_plate("").unwrap();
    project.add_mesh_object("куб", Primitive::Cube.mesh(), 1, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
    project
}

fn one(key: &str, value: Value) -> Map<String, Value> {
    Map::from_iter([(key.to_owned(), value)])
}

/// Параметри, з якими рушій різав `what` (`probe` чи `plate`); `None` — не різав.
fn settings(engine: &Engine, what: &str) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(engine.path.with_file_name(format!("{what}.settings"))).ok()?;
    let line = |line: &str| {
        let (key, value) = line.strip_prefix("; ")?.split_once(" = ")?;
        Some((key.to_owned(), json!(value)))
    };
    Some(text.lines().filter_map(line).collect())
}

#[test]
fn nothing_unsafe_leaves_the_own_engine() {
    let bench = Bench::new();

    // Правки людини доходять з усіх трьох профілів, а адреса й ключ принтера — ні.
    let engine = bench.engine("0.5.2", GOOD, GOOD);
    let overrides = Overrides {
        machine: one("machine_max_speed_x", json!(["321"])),
        process: one("wall_loops", json!("5")),
        filament: one("filament_type", json!(["PETG"])),
    };
    let mut two = cube();
    two.add_mesh_object("другий", Primitive::Cube.mesh(), 1, [60.0; 2], [0.0; 2], [256.0; 2]).unwrap();
    for (index, key, value) in [(0, "sparse_infill_density", "80%"), (1, "brim_width", "7")] {
        let id = two.objects[index].id;
        two.set_object_config(id, project::Config::from([(key.into(), value.into())])).unwrap();
    }
    let out = bench.slice(&engine, &two, overrides).unwrap();
    for what in ["probe", "plate"] {
        let sent = settings(&engine, what).unwrap();
        assert_eq!((&sent["machine_max_speed_x"], &sent["wall_loops"], &sent["filament_type"]), (&json!("321"), &json!("5"), &json!("PETG")));
        assert_eq!((&sent["nozzle_temperature"], &sent["curr_bed_type"]), (&json!("220"), &json!("Textured PEI Plate")));
        assert_eq!((&sent["sparse_infill_density"], &sent["brim_width"]), (&json!("15%"), &json!("0")), "налаштування одного об’єкта — не для всіх");
        let access: Vec<_> = sent.keys().filter(|key| key.contains("host")).collect();
        assert!(access.is_empty(), "{access:?}");
    }
    let mut package = zip::ZipArchive::new(fs::File::open(&out.gcode_3mf).unwrap()).unwrap();
    for i in 0..package.len() {
        let mut entry = Vec::new();
        std::io::Read::read_to_end(&mut package.by_index(i).unwrap(), &mut entry).unwrap();
        let text = String::from_utf8_lossy(&entry);
        assert!(!text.contains("192.0.2.7") && !text.contains("таємниця"), "адреса чи ключ принтера в готовому файлі");
    }
    assert_eq!(bench.ready(), std::slice::from_ref(&out.gcode_3mf));
    fs::remove_file(&out.gcode_3mf).unwrap();

    let refused = |engine: &Engine, project: &Project, overrides: Overrides, what: &str| -> SliceFailure {
        let err = bench.slice(engine, project, overrides).err().unwrap_or_else(|| panic!("{what}: нарізано"));
        assert_eq!(bench.ready(), Vec::<PathBuf>::new(), "{what}: готовий файл лишився");
        err.downcast().unwrap_or_else(|e| panic!("{what}: {e:#}"))
    };

    // Небезпечний G-code пластини не стає готовим файлом, хоч пробна деталь і була добра.
    for (from, to, why) in [
        ("X130", "X300", "outside"),
        ("M109 S220", "M109 S290", "nozzle 290"),
        ("M140 S0\n", "", "left on"),
    ] {
        let bad = GOOD.replacen(from, to, 1);
        assert_ne!(bad, GOOD);
        let engine = bench.engine("0.5.2", GOOD, &bad);
        let failure = refused(&engine, &cube(), Overrides::default(), why);
        assert!(settings(&engine, "plate").is_some() && failure.kind == FailureKind::App, "{why}: {failure:?}");
        assert!(failure.hint.contains("перевірки безпеки") && failure.details.iter().any(|d| d.contains(why)), "{why}: {failure:?}");
    }

    // Заборони зупиняють ще до нарізки пластини.
    let mut negative = cube();
    let mut hole = negative.objects[0].volumes[0].clone();
    hole.kind = VolumeKind::NegativeVolume;
    negative.objects[0].volumes.push(hole);
    let mut second = cube();
    let id = second.objects[0].id;
    second.set_object_config(id, project::Config::from([("extruder".into(), "2".into())])).unwrap();
    let machine = |key: &str, value: Value| Overrides { machine: one(key, value), ..Default::default() };
    let cold = Overrides { filament: one("textured_plate_temp_initial_layer", json!(["0"])), ..Default::default() };
    for (version, probe, project, overrides, why) in [
        ("0.5.2", GOOD, &negative, Overrides::default(), "негативних частин"),
        ("0.5.2", GOOD, &second, Overrides::default(), "першим філаментом"),
        ("0.5.2", GOOD, &cube(), machine("belt_printer", json!("1")), "не підтримує цього принтера"),
        ("0.5.2", GOOD, &cube(), machine("printable_area", json!(["0x10", "10x0", "20x10", "10x20"])), "прямокутним столом"),
        ("0.5.1", GOOD, &cube(), machine("extruder_offset", json!(["0x2"])), "зі зсувом"),
        ("0.5.2", GOOD, &cube(), cold, "0 °C"),
        ("0.5.2", &GOOD.replacen("X130", "X300", 1), &cube(), Overrides::default(), "перевірки безпеки"),
    ] {
        let engine = bench.engine(version, probe, GOOD);
        let failure = refused(&engine, project, overrides, why);
        assert!(failure.hint.contains(why), "{why}: {failure:?}");
        assert!(settings(&engine, "plate").is_none(), "{why}: пластину різали");
    }
    // Рушій, який знає про зсув, такий принтер ріже.
    let engine = bench.engine("0.5.2", GOOD, GOOD);
    bench.slice(&engine, &cube(), machine("extruder_offset", json!(["0x2"]))).unwrap();

    // Параметри, які має лише Blood, інша програма того самого пакета не отримує.
    let own = || Overrides { process: one("roof_span", json!("5")), ..Default::default() };
    bench.slice(&engine, &cube(), own()).unwrap();
    assert!(!settings(&engine, "plate").unwrap().contains_key("roof_span"));
    let blood = Engine { kind: EngineKind::Slicenv, path: engine.path.with_file_name("slicenv-preview") };
    fs::copy(&engine.path, &blood.path).unwrap();
    bench.slice(&blood, &cube(), own()).unwrap();
    assert_eq!(settings(&blood, "plate").unwrap()["roof_span"], json!("5"));
}
