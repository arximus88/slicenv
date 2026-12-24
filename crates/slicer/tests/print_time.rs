//! Час друку — повний, з підготовкою, звідки б рушій його не дав: `result.json` Bambu Studio
//! має обидва числа, OrcaSlicer — жодного. Окремий процес: тека кешу — з оточення.
#![cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt as _, path::Path};

use slicer::{Engine, EngineKind, Overrides, PresetStore, Selection, SliceRequest, slice_with_engine};

fn sliced_seconds(dir: &Path, name: &str, kind: EngineKind, result: &str) -> u64 {
    let script = dir.join(name);
    let version = if kind == EngineKind::Bambu { "BambuStudio-02.07.01.62" } else { "OrcaSlicer-01.10.01.50" };
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
if [ "$1" = "--help" ]; then printf '{version}\n --slice --outputdir --load-settings --load-filaments\n'; exit 0; fi
cat > plate_1.gcode <<'G'
; HEADER_BLOCK_START
; model printing time: 13m 5s; total estimated time: 19m 20s
; total layer number: 10
; HEADER_BLOCK_END
G1 X1 Y1
; filament used [g] = 3.7
; layer_height = 0.2
G
{result}
exit 0
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let store = PresetStore::open_with_own_root(&dir.join("profiles"), &dir.join("own")).unwrap();
    let request = SliceRequest {
        input: dir.join("part.stl"),
        plate: 1,
        allow_newer_file: false,
        selection: Selection {
            machine: "m".into(),
            process: "p".into(),
            filament: "f".into(),
            bed_type: "Textured PEI Plate".into(),
        },
        overrides: Overrides::default(),
    };
    slice_with_engine(&Engine { kind, path: script }, &store, &request).unwrap().print_time.as_secs()
}

#[test]
fn print_time_includes_preparation_for_every_engine() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: один тест у процесі, інших потоків ще немає.
    unsafe {
        std::env::set_var("XDG_CACHE_HOME", dir.path().join("cache"));
        std::env::set_var("HOME", dir.path().join("home"));
    }
    for (kind, name) in [("machine", "m"), ("process", "p"), ("filament", "f")] {
        let path = dir.path().join("profiles/BBL").join(kind);
        fs::create_dir_all(&path).unwrap();
        let body = format!(r#"{{"name":"{name}","type":"{kind}","filament_settings_id":["{name}"]}}"#);
        fs::write(path.join(format!("{name}.json")), body).unwrap();
    }
    fs::write(dir.path().join("part.stl"), "solid part\nendsolid part\n").unwrap();
    let json = |plate: &str| {
        format!(r#"printf '%s' '{{"return_code":0,"error_string":"Success.","sliced_plates":[{plate}]}}' > result.json"#)
    };
    // Bambu Studio 2.7: обидва числа.
    let both = json(r#"{"id":1,"main_predication":760.02,"total_predication":1160.62}"#);
    assert_eq!(sliced_seconds(dir.path(), "bambu", EngineKind::Bambu, &both), 1160);
    // OrcaSlicer 2.5: пластина без часу.
    assert_eq!(sliced_seconds(dir.path(), "orca", EngineKind::Orca, &json(r#"{"id":1}"#)), 1160);
    // Без result.json.
    assert_eq!(sliced_seconds(dir.path(), "orca-old", EngineKind::Orca, ""), 1160);
    // Самого часу без підготовки замало: береться шапка G-code.
    let main = json(r#"{"id":1,"main_predication":760.02}"#);
    assert_eq!(sliced_seconds(dir.path(), "main-only", EngineKind::Bambu, &main), 1160);
}
