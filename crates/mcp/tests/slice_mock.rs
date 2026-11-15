//! `slice_plate` з фіктивним рушієм: перевизначення з `set_overrides` доходять до рушія
//! (`--load-settings` і 3MF, який він нарізає). Окремий процес: тека кешу — з оточення.
#![cfg(unix)]
mod common;

use std::{fs, os::unix::fs::PermissionsExt as _, sync::Arc};

use mcp::{Session, session::*};
use serde_json::{Value, json};

fn args<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

#[test]
fn overrides_reach_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: один тест у процесі, інших потоків ще немає.
    unsafe {
        std::env::set_var("XDG_CACHE_HOME", dir.path().join("cache"));
        std::env::set_var("HOME", dir.path().join("home"));
    }
    let capture = dir.path().join("capture");
    fs::create_dir_all(&capture).unwrap();
    let script = dir.path().join("orca");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
if [ "$1" = "--help" ]; then printf 'OrcaSlicer-01.10.01.50\n --slice --outputdir --load-settings --load-filaments\n'; exit 0; fi
for a; do last="$a"; done
cp process.json filament.json '{cap}/'
cp "$last" '{cap}/input.3mf'
cat > plate_1.gcode <<'G'
; HEADER_BLOCK_START
; model printing time: 50s; total estimated time: 1m 0s
; total layer number: 3
; HEADER_BLOCK_END
;LAYER_CHANGE
;Z:0.2
G1 X1 Y1
G1 X2 Y1 E1
; filament used [g] = 1.25
; layer_height = 0.2
G
exit 0
"#,
            cap = capture.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let engine = slicer::Engine {
        kind: slicer::EngineKind::Orca,
        path: script,
    };
    let root = dir.path().join("profiles");
    common::write_profiles(&root);
    let store = slicer::PresetStore::open_with_own_root(&root, &dir.path().join("own")).unwrap();

    let fixture = common::write_fixture(dir.path());
    let mut s = Session::new(true).with_presets(Some(engine), Arc::new(store));
    s.open_project(OpenArgs { path: fixture.to_str().unwrap().into() }).unwrap();
    s.set_overrides(args(json!({"scope": "process", "values": {"sparse_infill_density": 40}}))).unwrap();
    s.set_overrides(args(json!({"scope": "filament", "values": {"nozzle_temperature": 205}}))).unwrap();
    s.set_overrides(args(json!({"scope": "object", "object": 2, "values": {"wall_loops": 6}}))).unwrap();
    s.set_overrides(args(json!({"scope": "plate", "plate": 1, "values": {"print_sequence": "by object"}}))).unwrap();

    let out = s
        .prepare_slice(args(json!({"plate": 1, "machine": "Printer A", "process": "Fine", "filament": "PLA"})))
        .unwrap()
        .run()
        .unwrap();
    assert_eq!(out["filament_g"], 1.25, "{out}");

    let process: Value = serde_json::from_slice(&fs::read(capture.join("process.json")).unwrap()).unwrap();
    assert_eq!(process["sparse_infill_density"], "40%");
    assert_eq!(process["layer_height"], "0.1", "профіль Fine під правками");
    let filament: Value = serde_json::from_slice(&fs::read(capture.join("filament.json")).unwrap()).unwrap();
    assert_eq!(filament["nozzle_temperature"], json!(["205"]));

    let mut zip = zip::ZipArchive::new(fs::File::open(capture.join("input.3mf")).unwrap()).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("Metadata/model_settings.config").unwrap(), &mut text).unwrap();
    assert!(text.contains(r#"key="wall_loops" value="6""#), "{text}");
    assert!(text.contains(r#"key="print_sequence" value="by object""#), "{text}");
}
