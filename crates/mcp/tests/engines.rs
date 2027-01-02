//! Нарізка рушієм, якого не вибрано: перелік, профілі й параметри того рушія, окремі результати,
//! порівняння поточної пластини й межі віддаленого чату. Рушії фіктивні, «встановлені менеджером» у
//! тимчасовій теці даних. Окремий процес: теки — з оточення.
#![cfg(target_os = "linux")]
mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use common::relay::Worker;
use mcp::{Session, host::Host, session::*};
use serde_json::{Value, json};
use slicer::{Engine, EngineKind, PresetStore};

fn args<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

/// Керований рушій: свої типові значення, свій каталог, грами в G-code — щоб результати не сплутати.
fn install(engines: &Path, family: &str, version: &str, grams: f64, defaults: Value, process: &str) -> PathBuf {
    let dir = engines.join(family).join(version);
    let profiles = dir.join("resources/profiles/BBL");
    for (kind, name, body) in [
        ("machine", "Printer A", json!({"printable_area": ["0x0", "256x256"], "nozzle_diameter": ["0.4"]})),
        ("process", process, json!({"layer_height": "0.2", "wall_loops": "2", "compatible_printers": ["Printer A"]})),
        ("filament", "PLA", json!({"nozzle_temperature": ["220"], "compatible_printers": ["Printer A"]})),
    ] {
        let mut body = body;
        body["name"] = name.into();
        body["type"] = kind.into();
        fs::create_dir_all(profiles.join(kind)).unwrap();
        fs::write(profiles.join(kind).join(format!("{name}.json")), body.to_string()).unwrap();
    }
    fs::write(dir.join("resources/profiles/BBL.json"), r#"{"name":"BBL","version":"1"}"#).unwrap();
    fs::write(dir.join("defaults.json"), defaults.to_string()).unwrap();
    let product = if family == "orca" { "OrcaSlicer" } else { "BambuStudio" };
    let exe = dir.join("AppRun");
    fs::write(
        &exe,
        format!(
            r#"#!/bin/sh
case "$1" in
--help) printf '{product}-{version}\n --slice --outputdir --load-settings --load-filaments --export-settings\n'; exit 0;;
--export-settings) cp '{dir}/defaults.json' "$2"; exit 0;;
esac
echo run >> '{dir}/runs'
cp process.json '{dir}/process.json'
if [ -e '{dir}/broken' ]; then echo "cannot read /home/bob/secret/model.3mf" >&2; exit 3; fi
cat > plate_1.gcode <<'G'
; HEADER_BLOCK_START
; model printing time: 50s; total estimated time: 1m 0s
; total layer number: 1
; HEADER_BLOCK_END
;LAYER_CHANGE
;Z:0.2
G1 X1 Y1
G1 X2 Y1 E1
; filament used [g] = {grams}
; layer_height = 0.2
G
exit 0
"#,
            dir = dir.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = json!({"managed": true, "family": family, "version": version, "executable_path": exe});
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    exe
}

fn runs(exe: &Path) -> usize {
    fs::read_to_string(exe.with_file_name("runs")).map_or(0, |t| t.lines().count())
}

#[test]
fn another_engine() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // SAFETY: один тест у процесі, інших потоків ще немає.
    unsafe {
        for (key, sub) in [("HOME", "home"), ("XDG_CONFIG_HOME", "c"), ("XDG_DATA_HOME", "d"), ("XDG_CACHE_HOME", "k"), ("XDG_STATE_HOME", "s")] {
            std::env::set_var(key, root.join(sub));
        }
        // Системних рушіїв цієї машини тест не торкається.
        std::env::set_var("ORCA_SLICER", root.join("none"));
        std::env::set_var("BAMBU_STUDIO", root.join("none"));
    }
    let engines = paths::data_dir().join("engines");
    let defaults = json!({"layer_height": "0.2", "wall_loops": "2", "sparse_infill_density": "15%", "nozzle_temperature": ["220"], "nozzle_diameter": ["0.4"], "reduce_crossing_wall": "0"});
    let mut older = defaults.clone();
    older.as_object_mut().unwrap().remove("reduce_crossing_wall");
    let active = install(&engines, "orca", "2.5.5", 1.25, defaults.clone(), "Fine");
    let other = install(&engines, "orca", "2.4.2", 2.5, older, "Fine");
    let bambu = install(&engines, "bambu", "02.07.01.62", 9.0, defaults, "Another");
    let config = paths::config_dir().join("engines.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let saved = json!({"active": {"kind": "orca", "path": active}}).to_string();
    fs::write(&config, &saved).unwrap();

    let engine = Engine { kind: EngineKind::Orca, path: active.clone() };
    let store = Arc::new(PresetStore::open_for_engine(&engine).unwrap());
    let fixture = common::write_fixture(&root);
    let session = || {
        let mut s = Session::new(true).with_presets(Some(engine.clone()), store.clone());
        s.open_project(OpenArgs { path: fixture.display().to_string() }).unwrap();
        s.select_profiles(args(json!({"machine": "Printer A", "process": "Fine", "filament": "PLA"}))).unwrap();
        s
    };
    let host = Mutex::new(session());
    let call = |name, f: fn(&mut Session, Value) -> anyhow::Result<Value>, a: Value| host.call(name, Box::new(move |s| f(s, a)));
    let slice = |a: Value| host.slice(args(a), Default::default());
    let layers = |a: Value| call("render_layers", |s, a| s.render_layers(args(a), None), a);

    // Перелік: сталі id, активний, без шляхів.
    let list = call("list_engines", |s, _| s.list_engines(), json!({})).unwrap();
    assert!(!list.to_string().contains(root.to_str().unwrap()), "{list}");
    let ids: Vec<_> = list["engines"].as_array().unwrap().iter().map(|e| (e["id"].as_str().unwrap(), e["active"] == true)).collect();
    assert_eq!(ids, [("bambu:02.07.01.62", false), ("orca:2.4.2", false), ("orca:2.5.5", true)]);

    // Правка, якої старший рушій не знає, відкидається з попередженням; решта доходить.
    let edit = json!({"scope": "process", "values": {"wall_loops": 4, "reduce_crossing_wall": true}});
    call("set_overrides", |s, a| s.set_overrides(args(a)), edit).unwrap();
    let object = json!({"scope": "object", "object": 1, "values": {"sparse_infill_pattern": "gyroid"}});
    call("set_overrides", |s, a| s.set_overrides(args(a)), object).unwrap();
    let before = call("get_overrides", |s, _| s.get_overrides(Default::default()), json!({})).unwrap();
    let out = slice(json!({"plate": 1, "engine": "orca:2.4.2"})).unwrap();
    assert_eq!((&out["filament_g"], &out["engine_id"]), (&json!(2.5), &json!("orca:2.4.2")), "{out}");
    let warning = out["warnings"][0].as_str().unwrap();
    assert!(warning.contains("“reduce_crossing_wall” was not applied") && warning.contains("orca:2.4.2"), "{out}");
    // Налаштування об’єкта, якого рушій не знає, названо; службові поля частин — ні.
    let warning = out["warnings"][1].as_str().unwrap();
    assert!(warning.contains("no effect: sparse_infill_pattern") && warning.ends_with("pattern"), "{out}");
    let process: Value = serde_json::from_slice(&fs::read(other.with_file_name("process.json")).unwrap()).unwrap();
    assert_eq!(process["wall_loops"], "4");
    assert!(process.get("reduce_crossing_wall").is_none(), "{process}");

    // Шари — тієї нарізки, яку назвали; пластина активним рушієм досі не нарізана.
    assert_eq!(layers(json!({"engine": "orca:2.4.2", "size": 128})).unwrap()["engine_id"], "orca:2.4.2");
    let err = layers(json!({})).unwrap_err().to_string();
    assert!(err.contains("is not sliced") && err.contains("pass engine “orca:2.4.2”"), "{err}");

    // Активний рушій: без `engine` і з власним id — та сама нарізка сесії.
    for a in [json!({"plate": 1}), json!({"plate": 1, "engine": "orca:2.5.5"})] {
        let out = slice(a).unwrap();
        assert_eq!((&out["filament_g"], &out["engine_id"]), (&json!(1.25), &json!("orca:2.5.5")), "{out}");
    }
    assert_eq!(layers(json!({"size": 128})).unwrap()["engine_id"], "orca:2.5.5");
    assert_eq!(layers(json!({"engine": "orca:2.4.2", "size": 128})).unwrap()["engine_id"], "orca:2.4.2");

    // Профілю немає — помилка з назвою, а не схожий профіль; рушій не запускався.
    let err = slice(json!({"plate": 1, "engine": "bambu:02.07.01.62"})).unwrap_err().to_string();
    assert!(err.contains("has no process profile “Fine”") && err.contains("“Another”") && !err.contains("no machine"), "{err}");
    assert_eq!(runs(&bambu), 0);

    // Лише точний id: ні шлях, ні частина версії.
    for bad in ["orca:/bin/sh", "slicenv:../../x", "orca:2.4", &format!("orca:{}", other.display()), other.to_str().unwrap()] {
        for err in [slice(json!({"plate": 1, "engine": bad})).unwrap_err(), layers(json!({"engine": bad})).unwrap_err()] {
            assert!(err.to_string().contains("no installed engine") && err.to_string().contains("orca:2.4.2"), "{bad}: {err}");
        }
    }

    // Порівняння поточної (незбереженої) пластини: правки людини пристосовано до кожного рушія.
    let job = {
        let mut s = host.lock().unwrap();
        s.prepare_compare(args(json!({"plate": 1, "engines": ["orca:2.5.5", "orca:2.4.2", "bambu:02.07.01.62"]}))).unwrap()
    };
    let table = job.run(&Default::default()).unwrap();
    let rows = table["engines"].as_array().unwrap();
    assert_eq!((&rows[0]["metrics"]["filament_used_g"], &rows[1]["metrics"]["filament_used_g"]), (&json!([1.25]), &json!([2.5])), "{table}");
    assert!(!rows[0]["warnings"].to_string().contains("reduce_crossing_wall") && rows[1]["warnings"][0].as_str().unwrap().contains("reduce_crossing_wall"), "{table}");
    assert!(rows[2]["error"].as_str().unwrap().contains("no process profile “Fine”"), "{table}");
    assert!(table["input"].is_null());
    let process: Value = serde_json::from_slice(&fs::read(active.with_file_name("process.json")).unwrap()).unwrap();
    assert_eq!((&process["wall_loops"], &process["reduce_crossing_wall"]), (&json!("4"), &json!("1")));
    let err = host.lock().unwrap().prepare_compare(args(json!({"plate": 1, "engines": ["orca:2.5.5", "slicenv:../../x"]}))).err().unwrap();
    assert!(err.to_string().contains("no installed engine"), "{err}");

    // Зміна проєкту знецінює нарізку кожного рушія.
    call("transform_object", |s, a| s.transform_object(args(a)), json!({"object": 1, "translate": [5, 0, 0]})).unwrap();
    let err = layers(json!({"engine": "orca:2.4.2"})).unwrap_err().to_string();
    assert!(err.contains("out of date"), "{err}");

    // Вибір рушія, профілі й правки ті самі.
    assert_eq!(fs::read_to_string(&config).unwrap(), saved);
    assert_eq!(call("get_overrides", |s, _| s.get_overrides(Default::default()), json!({})).unwrap(), before);

    tokio::runtime::Runtime::new().unwrap().block_on(remote(session(), &root, &other));
}

/// Те саме з чату claude.ai: лише id, жодних шляхів, у кожного рушія свій результат.
async fn remote(session: Session, root: &Path, other: &Path) {
    let mut worker = Worker::new(Arc::new(Mutex::new(session)), false, root).await;
    let list = worker.tool("list_engines", json!({})).await.unwrap();
    assert_eq!(list["engines"].as_array().unwrap().len(), 3, "{list}");
    for (engine, grams) in [("orca:2.4.2", 2.5), ("orca:2.5.5", 1.25), ("orca:2.4.2", 2.5)] {
        let out = worker.tool("slice_plate", json!({"plate": 1, "engine": engine})).await.unwrap();
        assert_eq!((&out["engine_id"], &out["filament_g"]), (&json!(engine), &json!(grams)), "{out}");
        assert!(out.get("gcode_3mf").is_none() && !out.to_string().contains(root.to_str().unwrap()), "{out}");
    }
    let count = runs(other);
    let reply = worker.rpc("tools/call", json!({"name": "render_layers", "arguments": {"engine": "orca:2.4.2", "size": 128}})).await;
    assert_eq!(reply["result"]["structuredContent"]["engine_id"], "orca:2.4.2", "{reply}");
    for bad in ["orca:/bin/sh", "slicenv:../../x", other.to_str().unwrap()] {
        let err = worker.tool("slice_plate", json!({"plate": 1, "engine": bad})).await.unwrap_err();
        assert!(err.contains("no installed engine") && !err.contains(root.to_str().unwrap()), "{bad}: {err}");
    }
    for a in [json!({"plate": 1, "path": "/etc/passwd", "engines": ["orca:2.4.2", "orca:2.5.5"]}), json!({"plate": 1, "engines": ["orca:2.4.2", "orca:2.5.5"]})] {
        assert!(worker.tool("compare_engines", a).await.is_err());
    }
    assert_eq!(runs(other), count, "відхилений виклик рушія не запускає");
    // Помилка самого рушія — без шляхів цієї машини.
    fs::write(other.with_file_name("broken"), "").unwrap();
    let err = worker.tool("slice_plate", json!({"plate": 1, "engine": "orca:2.4.2"})).await.unwrap_err();
    assert!(!err.contains("/home/") && !err.contains("bob") && !err.contains(root.to_str().unwrap()), "{err}");
    common::no_cyrillic(&json!(err));
}
