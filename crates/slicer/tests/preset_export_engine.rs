//! Експортований власний пресет (`PresetStore::export_user`) нарізається справжнім
//! OrcaSlicer CLI як є — дельта з `inherits` від системного профілю, без Slicenv між ними, — і
//! той самий файл, імпортований назад (`import_user`), дає ті самі значення в CONFIG_BLOCK.
//!
//! Потрібен керований Orca з JSON-профілями (`~/.local/share/slicenv/engines/orca/<версія>`,
//! лише запуск) або `SLICENV_TEST_ENGINE=<AppRun>`, і `python3` для фікстури. Тест сам підміняє
//! HOME/XDG_* на тимчасові. Запуск:
//! `cargo test -p slicer --test preset_export_engine -- --ignored --nocapture`.
#![cfg(target_os = "linux")]

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::{Map, Value, json};
use slicer::{Engine, EngineKind, Kind, Overrides, PresetStore, Selection, SliceRequest};

const MACHINE: &str = "Bambu Lab A1 0.4 nozzle";
const PROCESS: &str = "0.20mm Standard @BBL A1";
const FILAMENT: &str = "Bambu PLA Basic @BBL A1";

fn engine(real_home: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SLICENV_TEST_ENGINE") {
        return Some(PathBuf::from(path));
    }
    let dir = real_home.join(".local/share/slicenv/engines/orca");
    let mut versions: Vec<PathBuf> = fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    versions.sort();
    versions
        .into_iter()
        .rev()
        .map(|v| v.join("AppRun"))
        .find(|p| p.is_file())
}

/// JSON-каталог профілів рушія: поруч із ним або з бінарного кешу `.opc` (Orca ≥ 2.5).
fn profiles(app: &Path, version: &str, scratch: &Path) -> Option<PathBuf> {
    let packaged = fs::canonicalize(app).ok()?.parent()?.join("resources/profiles");
    if packaged.join("BBL.json").is_file() {
        return Some(packaged);
    }
    let library = scratch.join("library");
    slicer::opc::import_catalog(&packaged, &library, "orca", version, &["BBL"]).ok()?;
    Some(library.join("orca").join(version))
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            copy_dir(&path, &to.join(entry.file_name()));
        } else {
            fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

fn config_block(gcode: &str) -> BTreeMap<String, String> {
    let block = &gcode[gcode.find("; CONFIG_BLOCK_START").expect("CONFIG_BLOCK")..];
    block
        .lines()
        .take_while(|l| !l.starts_with("; CONFIG_BLOCK_END"))
        .filter_map(|l| l.strip_prefix("; ")?.split_once(" = "))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn package_config(path: &Path) -> BTreeMap<String, String> {
    use std::io::Read as _;
    let mut zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut text = String::new();
    zip.by_name("Metadata/plate_1.gcode").unwrap().read_to_string(&mut text).unwrap();
    config_block(&text)
}

fn rendered(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(rendered).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

fn values(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

#[test]
#[ignore = "потрібен справжній OrcaSlicer; див. заголовок модуля"]
fn exported_preset_slices_in_orca_cli_and_round_trips() {
    let real_home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let app = engine(&real_home).expect("немає OrcaSlicer");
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
    }
    let engine = Engine { kind: EngineKind::Orca, path: app.clone() };
    let info = engine.probe().expect("рушій відповідає");
    let version = PresetStore::engine_version(&engine);
    // Старіший CLI не розгортає `inherits` власного пресета (код −17).
    let numbers: Vec<u32> = version.split(['.', '-']).take(2).map(|n| n.parse().unwrap_or(0)).collect();
    assert!(numbers >= vec![2, 5], "потрібен OrcaSlicer 2.5 або новіший, а це {version}");
    let profiles = profiles(&app, &version, scratch.path()).expect("JSON-профілі рушія");
    // SAFETY: див. вище.
    unsafe { std::env::set_var("ORCA_PROFILE_ROOT", &profiles) };
    // Як у людини з встановленим OrcaSlicer: GUI кладе системні профілі в `<datadir>/system`,
    // і звідти CLI розгортає `inherits` user-пресета.
    let system = home.join(".config/OrcaSlicer/system");
    copy_dir(&profiles.join("BBL"), &system.join("BBL"));
    fs::copy(profiles.join("BBL.json"), system.join("BBL.json")).unwrap();
    let newer = info.supports_flag("--allow-newer-file");
    let mut store = PresetStore::open_for_engine(&engine).unwrap();

    // Власні пресети, як їх робить «Дублювати» + «Зберегти».
    store.duplicate(Kind::Process, PROCESS, "Export Process").unwrap();
    store
        .update_user(Kind::Process, "Export Process", &values(&[("wall_loops", json!("4")), ("sparse_infill_density", json!("25%"))]))
        .unwrap();
    store.duplicate(Kind::Filament, FILAMENT, "Export PLA").unwrap();
    store
        .update_user(Kind::Filament, "Export PLA", &values(&[("nozzle_temperature", json!(["225"]))]))
        .unwrap();
    let store = store.reload().unwrap();
    let process = store.export_user(Kind::Process, "Export Process").unwrap();
    let filament = store.export_user(Kind::Filament, "Export PLA").unwrap();
    assert_eq!(process["inherits"], json!(PROCESS));
    assert_eq!(filament["inherits"], json!(FILAMENT));

    let work = scratch.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let model = work.join("small.3mf");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/bench/fixture_3mf.py");
    let ok = Command::new("python3")
        .arg("-I")
        .arg(&fixture)
        .args(["small", &model.to_string_lossy(), "--profiles", &profiles.to_string_lossy()])
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "фікстура");

    // 1. Рушій сам: експортовані файли як є (дельта + inherits), принтер — розгорнутий системний.
    fs::write(work.join("machine.json"), serde_json::to_vec_pretty(&store.flatten(Kind::Machine, MACHINE).unwrap()).unwrap()).unwrap();
    // Імпорт у GUI OrcaSlicer кладе файл як є в `<datadir>/user/default/<тип>/<назва>.json`;
    // CLI розгортає `inherits` лише для пресетів, які знайшов там (`resolve_preset_config`).
    let user = home.join(".config/OrcaSlicer/user/default");
    let process_file = user.join("process/Export Process.json");
    let filament_file = user.join("filament/Export PLA.json");
    for (file, json) in [(&process_file, &process), (&filament_file, &filament)] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, serde_json::to_vec_pretty(json).unwrap()).unwrap();
    }
    let out = work.join("direct");
    fs::create_dir_all(&out).unwrap();
    let mut command = Command::new(&app);
    if newer {
        command.arg("--allow-newer-file");
    }
    let output = command
        // CLI без `--datadir` шукає `system` у робочій теці, а не в конфігу OrcaSlicer.
        .arg("--datadir")
        .arg(home.join(".config/OrcaSlicer"))
        .arg("--load-settings")
        .arg(format!("machine.json;{}", process_file.display()))
        .arg("--load-filaments")
        .arg(&filament_file)
        .args(["--slice", "1", "--outputdir"])
        .arg(&out)
        .arg(&model)
        .current_dir(&work)
        .output()
        .unwrap();
    let gcode = fs::read_to_string(out.join("plate_1.gcode")).unwrap_or_else(|_| {
        panic!(
            "Orca CLI не нарізав експортований пресет: {:?}\n{}",
            output.status,
            [&output.stdout, &output.stderr]
                .iter()
                .flat_map(|b| String::from_utf8_lossy(b).lines().map(str::to_owned).collect::<Vec<_>>())
                .filter(|l| l.contains("rror") || l.contains("inherit") || l.contains("process"))
                .take(30)
                .collect::<Vec<_>>()
                .join("\n")
        )
    });
    let direct = config_block(&gcode);
    let parent = store.flatten(Kind::Process, PROCESS).unwrap();
    let get = |c: &BTreeMap<String, String>, k: &str| c.get(k).cloned();
    eprintln!(
        "Orca CLI ({}): wall_loops {:?}, sparse_infill_density {:?}, nozzle_temperature {:?}, top_shell_layers {:?}",
        app.display(),
        get(&direct, "wall_loops"),
        get(&direct, "sparse_infill_density"),
        get(&direct, "nozzle_temperature"),
        get(&direct, "top_shell_layers"),
    );
    assert_eq!(get(&direct, "wall_loops").as_deref(), Some("4"));
    assert_eq!(get(&direct, "sparse_infill_density").as_deref(), Some("25%"));
    assert_eq!(get(&direct, "nozzle_temperature").as_deref(), Some("225"));
    // Не перевизначене — від батька з `inherits`.
    for key in ["layer_height", "top_shell_layers", "outer_wall_speed"] {
        if let Some(expected) = parent.get(key) {
            assert_eq!(get(&direct, key), Some(rendered(expected)), "{key}");
        }
    }

    // 2. Імпорт назад в інше сховище і нарізка через Slicenv: ті самі значення.
    let own2 = scratch.path().join("own2");
    let mut other = PresetStore::open_with_own_root(store.root(), &own2).unwrap();
    other.import_user(&process, "Imported Process").unwrap();
    other.import_user(&filament, "Imported PLA").unwrap();
    for (kind, a, b) in [(Kind::Process, "Export Process", "Imported Process"), (Kind::Filament, "Export PLA", "Imported PLA")] {
        let diff = slicer::differing_keys(&store.flatten(kind, a).unwrap(), &other.flatten(kind, b).unwrap());
        assert!(diff.is_empty(), "{kind:?}: {diff:?}");
    }
    let request = SliceRequest {
        input: model.clone(),
        plate: 1,
        allow_newer_file: newer,
        selection: Selection {
            machine: MACHINE.into(),
            process: "Imported Process".into(),
            filament: "Imported PLA".into(),
            bed_type: "Textured PEI Plate".into(),
        },
        overrides: Overrides::default(),
    };
    let sliced = slicer::slice_with_engine(&engine, &other, &request).unwrap();
    let imported = package_config(&sliced.gcode_3mf);
    for key in ["wall_loops", "sparse_infill_density", "nozzle_temperature", "layer_height", "top_shell_layers"] {
        assert_eq!(get(&imported, key), get(&direct, key), "{key}");
    }
    unsafe { std::env::remove_var("ORCA_PROFILE_ROOT") };
}
