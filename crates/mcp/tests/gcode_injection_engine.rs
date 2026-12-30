//! Чи стає текст (назва, рядковий параметр) командою в G-code справжнього рушія.
//!
//! Рушії — `SLICENV_REGRESSION_ENGINES="bambu=/шлях/AppRun;orca=/шлях/AppRun"`, інакше керовані
//! Slicenv зі справжнього HOME (лише запуск). Запуск — `-- --ignored`; без рушія тест падає.
#![cfg(target_os = "linux")]

use project::{ImportedModel, Project};
use serde_json::{Map, Value, json};
use slicer::{Engine, EngineKind, Overrides, PresetStore, Selection, SliceRequest, Kind};
use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

const BOX: &str = "v 0 0 0\nv 20 0 0\nv 0 20 0\nv 20 20 0\nv 0 0 2\nv 20 0 2\nv 0 20 2\nv 20 20 2\n\
    f 1 3 4 2\nf 5 6 8 7\nf 1 2 6 5\nf 3 7 8 4\nf 1 5 7 3\nf 2 4 8 6\n";
const STRINGS: [&str; 5] = ["filament_type", "filament_vendor", "filament_colour", "printer_model", "printer_variant"];

fn engines(home: &Path) -> Vec<Engine> {
    let kind = |family: &str| if family == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
    if let Ok(list) = std::env::var("SLICENV_REGRESSION_ENGINES") {
        let items = list.split(';').filter_map(|item| item.split_once('='));
        return items.map(|(family, path)| Engine { kind: kind(family), path: path.into() }).collect();
    }
    let mut out = Vec::new();
    for family in ["bambu", "orca"] {
        let dir = home.join(".local/share/slicenv/engines").join(family);
        for version in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = version.path().join("AppRun");
            if path.is_file() {
                out.push(Engine { kind: kind(family), path });
            }
        }
    }
    out
}

/// Значення, що закриває рядок і додає команду `M117 <мітка>`.
fn payload(mark: &str) -> String {
    format!("PLA\nM117 INJ_{mark}\n;")
}

/// Мітки, що стали виконуваними рядками.
fn executed(package: &Path) -> Vec<String> {
    let mut archive = zip::ZipArchive::new(fs::File::open(package).unwrap()).unwrap();
    let mut text = String::new();
    archive.by_name("Metadata/plate_1.gcode").unwrap().read_to_string(&mut text).unwrap();
    assert!(text.contains("G1 "), "це не G-code");
    let mut out: Vec<_> = text
        .split(['\n', '\r'])
        .filter_map(|l| l.trim_start().strip_prefix("M117 INJ_"))
        .map(|l| l.trim().to_owned())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn project(name: &str) -> Project {
    let model = ImportedModel::from_mesh(name.into(), project::parse_obj(BOX).unwrap(), None);
    let mut p = Project::default();
    p.add_plate("PLATENAME").unwrap();
    p.add_model(model, 1, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
    p.objects[0].volumes[0].name = "PARTNAME".into();
    p
}

/// Той самий 3MF, де назви замінено просто в XML — як у чужому файлі.
fn poison(from: &Path, to: &Path) {
    let mut archive = zip::ZipArchive::new(fs::File::open(from).unwrap()).unwrap();
    let mut writer = zip::ZipWriter::new(fs::File::create(to).unwrap());
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        if name == "Metadata/model_settings.config" || name == "3D/3dmodel.model" {
            let mut text = String::from_utf8(bytes).unwrap();
            for (key, mark) in [("OBJECTNAME", "FILE_OBJECT"), ("PARTNAME", "FILE_PART"), ("PLATENAME", "FILE_PLATE")] {
                text = text.replace(key, &payload(mark).replace('\n', "&#10;"));
            }
            bytes = text.into_bytes();
        }
        writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
#[ignore = "потрібен справжній рушій: SLICENV_REGRESSION_ENGINES або керований; див. заголовок модуля"]
fn text_never_becomes_a_command() {
    let engines = engines(&PathBuf::from(std::env::var_os("HOME").unwrap_or_default()));
    let mut checked = 0;
    let scratch = tempfile::tempdir().unwrap();
    fs::create_dir_all(scratch.path().join("run")).unwrap();
    fs::set_permissions(scratch.path().join("run"), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        for (name, dir) in [
            ("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"), ("XDG_RUNTIME_DIR", "run"),
        ] {
            std::env::set_var(name, scratch.path().join(dir));
        }
    }
    for (index, engine) in engines.iter().enumerate() {
        let version = PresetStore::engine_version(engine);
        let work = scratch.path().join(format!("engine-{index}"));
        fs::create_dir_all(&work).unwrap();
        let label = format!("{:?} {version}", engine.kind);
        let packaged = fs::canonicalize(&engine.path).unwrap().parent().unwrap().join("resources/profiles");
        let (root, vendors) = if packaged.join("BBL.json").is_file() {
            (packaged, true)
        } else {
            if slicer::opc::import_catalog(&packaged, &work, "engine", &version, &["BBL"]).is_err() {
                eprintln!("{label}: немає профілів, пропущено");
                continue;
            }
            (work.join("engine").join(&version), false)
        };
        let Ok(info) = engine.probe() else {
            eprintln!("{label}: рушій не відповідає, пропущено");
            continue;
        };
        let store = PresetStore::open_with_own_root(&root, &work.join("own")).unwrap();
        let mut printers = vec!["Bambu Lab A1 0.4 nozzle"];
        if vendors {
            printers.push("Voron 2.4 250 0.4 nozzle");
        }
        for machine in printers {
            // Принтер Klipper: там назва об’єкта йде ще й у `EXCLUDE_OBJECT_DEFINE`.
            let selection = if machine.starts_with("Bambu") {
                Selection {
                    machine: machine.into(),
                    process: "0.20mm Standard @BBL A1".into(),
                    filament: "Bambu PLA Basic @BBL A1".into(),
                    bed_type: "Textured PEI Plate".into(),
                }
            } else {
                let pick = |kind, wanted: &str| {
                    let list = store.compatible_with_conditions(kind, machine);
                    let found = list.iter().find(|p| p.name.contains(wanted)).or(list.first());
                    // Бібліотека філаментів Orca не називає сумісних принтерів, тож список буває порожній.
                    found.map_or_else(|| "Generic PLA @System".to_owned(), |p| p.name.clone())
                };
                Selection {
                    machine: machine.into(),
                    process: pick(Kind::Process, "0.20mm Standard"),
                    filament: pick(Kind::Filament, "Generic PLA"),
                    bed_type: "Textured PEI Plate".into(),
                }
            };
            let slice = |case: &str, input: PathBuf, overrides: Overrides| {
                let request = SliceRequest {
                    input,
                    plate: 1,
                    allow_newer_file: info.supports_flag("--allow-newer-file"),
                    selection: selection.clone(),
                    overrides,
                };
                match slicer::slice_with_engine(engine, &store, &request) {
                    Ok(out) => {
                        let found = executed(&out.gcode_3mf);
                        eprintln!("{label} · {machine} · {case}: виконувані {found:?}");
                        Some(found)
                    }
                    Err(e) => {
                        eprintln!("{label} · {machine} · {case}: {e:#}");
                        None
                    }
                }
            };
            let clean = work.join("clean.3mf");
            project("OBJECTNAME").save_3mf(&clean).unwrap();
            assert_eq!(slice("чистий", clean.clone(), Overrides::default()), Some(vec![]));

            // Чужий файл просто рушієм — і той самий файл через Slicenv.
            let raw = work.join("raw.3mf");
            poison(&clean, &raw);
            slice("файл як є", raw.clone(), Overrides::default());
            let opened = work.join("opened.3mf");
            Project::load(&raw).unwrap().save_3mf_for_engine(&opened).unwrap();
            let through = slice("файл через Slicenv", opened, Overrides::default());

            // Назви, задані в застосунку чи через MCP.
            let mut p = project(&payload("SET_OBJECT"));
            p.objects[0].volumes[0].name = payload("SET_PART");
            p.plates[0].name = payload("SET_PLATE");
            let named = work.join("named.3mf");
            p.save_3mf_for_engine(&named).unwrap();
            let set = slice("назви", named, Overrides::default());

            // Рядкові параметри.
            for key in STRINGS {
                let value = payload(key);
                let mut overrides = Overrides::default();
                let map: &mut Map<String, Value> =
                    if key.starts_with("filament") { &mut overrides.filament } else { &mut overrides.machine };
                map.insert(key.into(), if key.starts_with("filament") { json!([value]) } else { json!(value) });
                slice(key, clean.clone(), overrides);
            }
            let mut p = project("OBJECTNAME");
            for key in STRINGS {
                p.objects[0].config.insert(key.into(), payload(&format!("OBJECT_{key}")));
            }
            let own = work.join("own.3mf");
            p.save_3mf_for_engine(&own).unwrap();
            slice("параметри об’єкта", own, Overrides::default());
            assert_eq!((through, set), (Some(vec![]), Some(vec![])), "{label} {machine}");
        }
        checked += 1;
    }
    // Заданий рушій, якого не перевірено, — помилка, а не пропуск.
    let explicit = std::env::var_os("SLICENV_REGRESSION_ENGINES").is_some();
    assert!(checked > 0 && (!explicit || checked == engines.len()), "перевірено рушіїв: {checked} з {}", engines.len());
}
