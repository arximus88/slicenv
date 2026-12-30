//! Власний принтер без бази вендора (аудит IDEAS II.7): у OrcaSlicer є вендор `Custom`
//! (`Generic Klipper Printer` → `MyKlipper 0.2/0.4/0.6/0.8 nozzle`, `MyMarlin`, `MyRRF`…),
//! і «Створити принтер» у Slicenv будує власний профіль його дельтою. Тут перевіряємо
//! той самий шлях, що в застосунку, на справжньому OrcaSlicer:
//!
//! * профілі `My*` системні та інстансовні, `gcode_flavor` розгортається з шаблона;
//! * процеси `@MyKlipper` сумісні і з базою, і з власним принтером над нею;
//! * власний принтер «Мій Klipper 300×300» нарізає куб: стіл 300×300, сопло 0.4,
//!   `gcode_flavor = klipper` — у CONFIG_BLOCK G-code.
//!
//! Рушій — керований Slicenv (`~/.local/share/slicenv/engines/orca/*/AppRun`, лише
//! запуск), `/usr/bin/orca-slicer` або `SLICENV_REGRESSION_ENGINES="orca=/шлях/AppRun"`.
//! Запуск — `-- --ignored`; без Orca або його профілів (JSON чи кеш
//! `.opc`) тест падає. Усі процеси — з тимчасовим HOME/XDG_*, конфіги лише там.
#![cfg(target_os = "linux")]

use slicer::{Engine, EngineKind, Kind, PresetStore, Selection, SliceRequest};
use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::Command,
};

const MACHINE: &str = "Мій Klipper 300×300";
const BASE: &str = "MyKlipper 0.4 nozzle";
const PROCESS: &str = "0.20mm Standard @MyKlipper";

/// OrcaSlicer для тесту: явно переданий, керований Slicenv або системний.
fn orca_engine(real_home: &Path) -> Option<Engine> {
    if let Ok(list) = std::env::var("SLICENV_REGRESSION_ENGINES") {
        let path = list
            .split(';')
            .filter_map(|item| item.split_once('='))
            .find(|(kind, _)| *kind == "orca")
            .map(|(_, path)| PathBuf::from(path.trim()))?;
        return path.is_file().then_some(Engine { kind: EngineKind::Orca, path });
    }
    let dir = real_home.join(".local/share/slicenv/engines/orca");
    let mut versions: Vec<_> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join("AppRun"))
        .filter(|path| path.is_file())
        .collect();
    versions.sort();
    let path = versions.last().cloned()?;
    Some(Engine { kind: EngineKind::Orca, path })
}

fn json_tree(root: &Path) -> bool {
    root.join("BBL.json").is_file() && root.join("BBL/machine").is_dir()
}

/// JSON-каталог профілів цієї збірки OrcaSlicer: `resources/profiles` поруч з бінарником
/// (керовані рушії Slicenv) або його кеш `.opc` (OrcaSlicer ≥ 2.5), інакше — розпакування AppImage
/// у тимчасову теку.
fn profiles(engine: &Engine, version: &str, scratch: &Path) -> Option<PathBuf> {
    let dir = fs::canonicalize(&engine.path).ok()?.parent()?.to_owned();
    let packaged = dir.join("resources/profiles");
    if json_tree(&packaged) {
        return Some(packaged);
    }
    if packaged.join("BBL.opc").is_file() {
        let vendors = ["BBL", "Custom", "OrcaFilamentLibrary"];
        slicer::opc::import_catalog(&packaged, &scratch.join("library"), "orca", version, &vendors).expect("профілі з .opc");
        return Some(scratch.join("library/orca").join(version));
    }
    let out = scratch.join("appimage");
    fs::create_dir_all(&out).ok()?;
    Command::new(&engine.path)
        .args(["--appimage-extract", "resources/profiles/*"])
        .current_dir(&out)
        .output()
        .ok()?;
    let extracted = out.join("squashfs-root/resources/profiles");
    json_tree(&extracted).then_some(extracted)
}

/// К текстовому STL: куб зі стороною `size` мм, стоїть на z = 0 у центрі столу.
fn cube_stl(size: f64) -> String {
    let (lo, hi) = (-size / 2., size / 2.);
    let faces: [(usize, [[f64; 3]; 4]); 6] = [
        (2, [[lo, lo, 0.], [hi, lo, 0.], [hi, hi, 0.], [lo, hi, 0.]]),
        (2, [[lo, lo, size], [lo, hi, size], [hi, hi, size], [hi, lo, size]]),
        (1, [[lo, lo, 0.], [lo, hi, 0.], [hi, hi, size], [hi, lo, size]]),
        (1, [[hi, lo, 0.], [hi, lo, size], [hi, hi, size], [hi, hi, 0.]]),
        (0, [[lo, lo, 0.], [hi, lo, 0.], [hi, lo, size], [lo, lo, size]]),
        (0, [[lo, hi, 0.], [lo, hi, size], [hi, hi, size], [hi, hi, 0.]]),
    ];
    let mut out = String::from("solid cube\n");
    for (_, quad) in faces {
        for tri in [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]] {
            let normal = [tri[1][0] - tri[0][0], tri[1][1] - tri[0][1], tri[1][2] - tri[0][2]];
            let _ = normal;
            out.push_str("facet normal 0 0 1\nouter loop\n");
            for vertex in tri {
                out.push_str(&format!("vertex {} {} {}\n", vertex[0], vertex[1], vertex[2]));
            }
            out.push_str("endloop\nendfacet\n");
        }
    }
    out.push_str("endsolid cube\n");
    out
}

/// Пара `ключ = значення` з CONFIG_BLOCK G-code.
fn config_block(gcode: &str) -> std::collections::BTreeMap<String, String> {
    let block = &gcode[gcode.find("; CONFIG_BLOCK_START").expect("CONFIG_BLOCK")..];
    block
        .lines()
        .take_while(|line| !line.starts_with("; CONFIG_BLOCK_END"))
        .filter_map(|line| line.strip_prefix("; ")?.split_once(" = "))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

#[test]
#[ignore = "потрібен справжній OrcaSlicer: SLICENV_REGRESSION_ENGINES або керований; див. заголовок модуля"]
fn custom_printer_slices_on_a_real_orca() {
    let real_home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let engine = orca_engine(&real_home).expect("немає OrcaSlicer");
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let runtime = scratch.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
        std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
        std::env::set_var("XDG_STATE_HOME", home.join(".local/state"));
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::remove_var("SLICENV_PROFILE_ROOT");
        std::env::remove_var("SLICENV_REGRESSION_PROFILES");
    }
    let info = engine.probe().expect("OrcaSlicer відповідає на --help");
    let version = PresetStore::engine_version(&engine);
    let root = profiles(&engine, &version, scratch.path()).unwrap_or_else(|| panic!("OrcaSlicer {version}: немає профілів"));
    unsafe { std::env::set_var("ORCA_PROFILE_ROOT", &root) };
    let store = PresetStore::open_for_engine(&engine).unwrap();
    assert_eq!(store.engine_kind(), Some(EngineKind::Orca));

    // Вендор Custom: бази My* — системні й інстансовні, як у OrcaSlicer «Create printer».
    let base = store.get(Kind::Machine, BASE).expect("MyKlipper 0.4 nozzle у каталозі");
    assert!(base.is_system() && base.instantiable);
    let flat = store.flatten(Kind::Machine, BASE).unwrap();
    assert_eq!(flat["gcode_flavor"], "klipper");
    assert!(store
        .compatible(Kind::Process, BASE)
        .iter()
        .any(|p| p.name == PROCESS));
    // Філамент для нарізки — загальний «Generic PLA @System» із бібліотеки Orca: у рушія він
    // підходить будь-якому принтеру (порожній `compatible_printers`).
    let filament = "Generic PLA @System";
    assert!(store.get(Kind::Filament, filament).expect("Generic PLA @System").instantiable);

    // «Створити принтер» (crates/app/src/create_printer.rs): дельта від MyKlipper 0.4 nozzle,
    // стіл 300×300 і висота 300 з форми, решта — від бази. Той самий формат, що й
    // `EditablePreset::save_user`: `inherits` + `from: User` + `.info`.
    let machine = store.user_root().join("machine");
    fs::create_dir_all(&machine).unwrap();
    fs::write(
        machine.join(format!("{MACHINE}.json")),
        serde_json::to_vec(&serde_json::json!({
            "name": MACHINE, "from": "User", "version": store.profile_version().unwrap_or_default(),
            "printer_settings_id": MACHINE, "inherits": BASE,
            "printable_area": ["0x0", "300x0", "300x300", "0x300"], "printable_height": "300",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        machine.join(format!("{MACHINE}.info")),
        format!("base_id = {}\nuser_id = custom-base-test\n", flat["setting_id"].as_str().unwrap_or_default()),
    )
    .unwrap();
    let store = store.reload().unwrap();
    let flat = store.flatten(Kind::Machine, MACHINE).unwrap();
    assert_eq!(flat["gcode_flavor"], "klipper");
    assert_eq!(flat["printer_model"], "Generic Klipper Printer");
    assert_eq!(flat["nozzle_diameter"], serde_json::json!(["0.4"]));
    assert_eq!(flat["printable_area"], serde_json::json!(["0x0", "300x0", "300x300", "0x300"]));
    // Процес бази сумісний із власним принтером: ланцюжок машин іде через `inherits`.
    assert!(store
        .compatible(Kind::Process, MACHINE)
        .iter()
        .any(|p| p.name == PROCESS));
    assert_eq!(store.system_ancestor(Kind::Machine, MACHINE).as_deref(), Some(BASE));

    // Нарізка куба керованим OrcaSlicer: бінарник лише запускаємо, конфіги — у тимчасовому HOME.
    let cube = scratch.path().join("cube.stl");
    fs::write(&cube, cube_stl(20.)).unwrap();
    let request = SliceRequest {
        input: cube,
        plate: 1,
        allow_newer_file: info.supports_flag("--allow-newer-file"),
        selection: Selection {
            machine: MACHINE.into(),
            process: PROCESS.into(),
            filament: filament.into(),
            bed_type: "Textured PEI Plate".into(),
        },
        overrides: Default::default(),
    };
    let output = slicer::slice_with_engine(&engine, &store, &request)
        .unwrap_or_else(|e| panic!("OrcaSlicer {version}: {e:#}"));
    let mut zip = zip::ZipArchive::new(fs::File::open(&output.gcode_3mf).unwrap()).unwrap();
    let mut gcode = String::new();
    zip.by_name("Metadata/plate_1.gcode").unwrap().read_to_string(&mut gcode).unwrap();
    let config = config_block(&gcode);
    let get = |key: &str| config.get(key).map(String::as_str);
    eprintln!(
        "OrcaSlicer {version}: куб {:.2} г, {:.0} с; gcode_flavor={:?}, printable_area={:?}",
        output.filament_grams,
        output.print_time.as_secs_f64(),
        get("gcode_flavor"),
        get("printable_area")
    );
    assert_eq!(get("gcode_flavor"), Some("klipper"), "flavor — від бази MyKlipper");
    assert_eq!(get("printable_area"), Some("0x0,300x0,300x300,0x300"), "стіл — з форми");
    assert_eq!(get("printable_height"), Some("300"), "висота — з форми");
    assert_eq!(get("nozzle_diameter"), Some("0.4"), "сопло — від бази");
    assert_eq!(get("printer_settings_id"), Some(MACHINE));
    assert!(output.filament_grams > 0.5, "куб 20 мм має що нарізати: {} г", output.filament_grams);
    // Стартовий G-code рушія дійшов до файлу (PRINT_START із fdm_klipper_common).
    assert!(gcode.contains("PRINT_START") || gcode.contains("SET_PRINT_STATS_INFO") || gcode.contains("M104"), "стартовий G-code бази у файлі");
}
