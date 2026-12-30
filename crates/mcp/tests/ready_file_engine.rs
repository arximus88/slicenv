//! Готові `.gcode.3mf` справжніх рушіїв: файл з однією й кількома пластинами, інший принтер, інше
//! сопло, два філаменти. Що каже про пластину файл, те й має прочитати `slicer::sliced`.
//!
//! Рушії — як у `object_ids_engine.rs`. `SLICENV_READY_FILES=<тека>` лишає файли там: ними ж
//! перевіряється вікно (docs/TESTING.md).
#![cfg(target_os = "linux")]

use project::{Primitive, Project};
use slicer::{Engine, EngineKind, Kind, PresetStore, sliced};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn engines(home: &Path) -> Vec<Engine> {
    let kind = |family: &str| if family == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
    if let Ok(list) = std::env::var("SLICENV_REGRESSION_ENGINES") {
        let items = list.split(';').filter_map(|item| item.split_once('='));
        return items.map(|(family, path)| Engine { kind: kind(family), path: path.into() }).collect();
    }
    let newest = |family: &str| {
        let dir = home.join(".local/share/slicenv/engines").join(family);
        let versions = fs::read_dir(dir).into_iter().flatten().flatten().map(|v| v.path().join("AppRun"));
        let stable = |p: &PathBuf| p.is_file() && !p.to_string_lossy().contains("-alpha") && !p.to_string_lossy().contains("-beta");
        Some(Engine { kind: kind(family), path: versions.filter(stable).max()? })
    };
    ["bambu", "orca"].into_iter().filter_map(newest).collect()
}

/// Кубики на `plates` пластинах; `slots` — філаменти проєкту, другий друкує другу деталь.
fn cubes(plates: u32, slots: usize) -> Project {
    let mut p = Project::default();
    for n in 1..=plates {
        p.add_plate("").unwrap();
        // Пластини різні, щоб і час у них був різний.
        for i in 0..n.max(slots as u32) {
            let at = [60.0 + f64::from(i) * 30.0, 90.0];
            p.add_mesh_object("Куб", Primitive::Cube.mesh(), n, at, [0.0; 2], [180.0; 2]).unwrap();
        }
    }
    if slots > 1 {
        p.objects[1].config.insert("extruder".into(), "2".into());
    }
    p
}

fn settings(p: &mut Project, store: &PresetStore, machine: &str, process: &str, filament: &str, slots: usize) {
    p.config.extend(store.flatten(Kind::Machine, machine).unwrap());
    p.config.extend(store.flatten(Kind::Process, process).unwrap());
    for (key, value) in store.flatten(Kind::Filament, filament).unwrap() {
        // Кожне значення філаменту — окремо для кожного слота.
        let value = match value.as_array() {
            Some(one) if one.len() == 1 => serde_json::Value::Array(vec![one[0].clone(); slots]),
            _ => value,
        };
        p.config.insert(key, value);
    }
    p.config.insert("printer_settings_id".into(), machine.into());
    p.config.insert("print_settings_id".into(), process.into());
    p.config.insert("filament_settings_id".into(), vec![filament; slots].into());
    p.config.insert("filament_colour".into(), ["#00AE42", "#F6DA5A"][..slots].to_vec().into());
    p.config.insert("curr_bed_type".into(), "Textured PEI Plate".into());
    p.metadata.insert("Application".into(), "BambuStudio-01.10.00.00".into());
}

#[test]
#[ignore = "потрібен справжній рушій: SLICENV_REGRESSION_ENGINES або керований; див. заголовок модуля"]
fn files_of_real_engines_are_read_plate_by_plate() {
    let engines = engines(&PathBuf::from(std::env::var_os("HOME").unwrap_or_default()));
    let keep = std::env::var_os("SLICENV_READY_FILES").map(PathBuf::from);
    let scratch = tempfile::tempdir().unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        for (name, dir) in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state")] {
            std::env::set_var(name, scratch.path().join(dir));
        }
    }
    let checked = std::sync::atomic::AtomicUsize::new(0);
    let one = |engine: &Engine| {
        let version = PresetStore::engine_version(engine);
        let family = if engine.kind == EngineKind::Orca { "orca" } else { "bambu" };
        let work = scratch.path().join(family);
        fs::create_dir_all(&work).unwrap();
        let mut root = fs::canonicalize(&engine.path).unwrap().parent().unwrap().join("resources/profiles");
        if !root.join("BBL.json").is_file() {
            if slicer::opc::import_catalog(&root, &work, "engine", &version, &["BBL"]).is_err() {
                eprintln!("{family} {version}: немає профілів, пропущено");
                return;
            }
            root = work.join("engine").join(&version);
        }
        let store = PresetStore::open_with_own_root(&root, &work.join("own")).unwrap();
        const A1: &str = "Bambu PLA Basic @BBL A1";
        for (case, machine, process, filament, plates, slots, model, nozzle) in [
            ("one", "Bambu Lab A1 0.4 nozzle", "0.20mm Standard @BBL A1", A1, 1, 1, "N2S", 0.4),
            ("three", "Bambu Lab A1 0.4 nozzle", "0.20mm Standard @BBL A1", A1, 3, 1, "N2S", 0.4),
            ("mini", "Bambu Lab A1 mini 0.4 nozzle", "0.20mm Standard @BBL A1M", "Bambu PLA Basic @BBL A1M", 1, 1, "N1", 0.4),
            ("nozzle", "Bambu Lab A1 0.6 nozzle", "0.30mm Standard @BBL A1 0.6 nozzle", A1, 1, 1, "N2S", 0.6),
            ("colours", "Bambu Lab A1 0.4 nozzle", "0.20mm Standard @BBL A1", A1, 1, 2, "N2S", 0.4),
        ] {
            let label = format!("{family} {version} {case}");
            let mut project = cubes(plates, slots);
            settings(&mut project, &store, machine, process, filament, slots);
            let input = work.join(format!("{case}.3mf"));
            project.save_3mf(&input).unwrap();
            let name = format!("{family}-{case}.gcode.3mf");
            // Повні налаштування — ще й файлами, як це робить Slicenv: лише з проєкту Bambu Studio падає.
            for (kind, preset, json) in [(Kind::Machine, machine, "machine.json"), (Kind::Process, process, "process.json"), (Kind::Filament, filament, "filament.json")] {
                fs::write(work.join(json), serde_json::to_vec(&store.flatten(kind, preset).unwrap()).unwrap()).unwrap();
            }
            let output = std::process::Command::new(&engine.path)
                .args(["--load-settings", "machine.json;process.json", "--load-filaments", &vec!["filament.json"; slots].join(";")])
                .args(["--slice", "0", "--outputdir"])
                .arg(&work)
                .args(["--export-3mf", &name])
                .arg(&input)
                .current_dir(&work)
                .output()
                .unwrap();
            let file = work.join(&name);
            assert!(output.status.success() && file.is_file(), "{label}: {}\n{}", output.status, String::from_utf8_lossy(&output.stderr));
            if let Some(keep) = &keep {
                fs::create_dir_all(keep).unwrap();
                fs::copy(&file, keep.join(&name)).unwrap();
            }
            let before = fs::read(&file).unwrap();
            let package = sliced::read(&file).unwrap_or_else(|e| panic!("{label}: {e:?}"));
            assert_eq!(package.plates.iter().map(|p| p.number).collect::<Vec<_>>(), (1..=plates).collect::<Vec<_>>(), "{label}");
            let mut times = Vec::new();
            for plate in &package.plates {
                assert_eq!((plate.model.as_deref(), plate.nozzle), (Some(model), Some(nozzle)), "{label}");
                assert_eq!(plate.bed_type, Some("textured_plate"), "{label}");
                assert_eq!((plate.filaments.len(), plate.slots), (slots, slots), "{label}");
                assert!(plate.filaments.iter().all(|f| f.kind == "PLA"), "{label}");
                assert!(plate.grams.is_some_and(|g| g > 0.5), "{label}");
                times.push(plate.print_secs.unwrap());
                let gcode = work.join("plate.gcode");
                sliced::unpack(&file, plate.number, &gcode, || false).unwrap_or_else(|e| panic!("{label}: {e:#}"));
                assert!(gcode::parse_file(&gcode).unwrap().layer_count() > 20, "{label}");
            }
            assert!(times.windows(2).all(|w| w[0] < w[1]), "{label}: час кожної пластини свій: {times:?}");
            assert_eq!(fs::read(&file).unwrap(), before, "{label}");
            eprintln!("{label}: пластин {}, моделі у файлі: {}, час {times:?} с", package.plates.len(), package.has_models);
        }
        checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    };
    // Рушії не залежать один від одного: паралельно вдвічі швидше.
    std::thread::scope(|scope| {
        for engine in &engines {
            scope.spawn(|| one(engine));
        }
    });
    let checked = checked.into_inner();
    // Заданий рушій, якого не перевірено, — помилка, а не пропуск.
    let explicit = std::env::var_os("SLICENV_REGRESSION_enginesINES").is_some();
    assert!(checked > 0 && (!explicit || checked == engines.len()), "перевірено рушіїв: {checked} з {}", engines.len());
}
