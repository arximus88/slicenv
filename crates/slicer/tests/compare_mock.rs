//! `compare` на фіктивних рушіях: послідовний пакет, ізоляція падіння одного рушія
//! (рядок з помилкою, а не провал прогону), метрики, дельти, диф `CONFIG_BLOCK` і
//! режим «вирівняно» (значення першого рушія доходять до `--load-settings` другого).
//! Справжні рушії — `compare_real.rs` (навмисно поза `cargo test --workspace`:
//! пропускається без керованих версій).
#![cfg(unix)]

use std::{
    fs,
    io::Write as _,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

use slicer::{
    compare::{AlignMode, CompareEngine, CompareOptions, CompareRequest},
    Engine, EngineKind, Selection, SliceCancellation,
};

const MACHINE: &str = "Printer A";
const PROCESS: &str = "Fine";
const FILAMENT: &str = "PLA";

/// G-code «OrcaSlicer»: підсумки по слотах у футері, конфіг у CONFIG_BLOCK.
const GCODE_A: &str = "\
; HEADER_BLOCK_START
; model printing time: 22m 59s; total estimated time: 29m 15s
; total layer number: 100
; max_z_height: 20
; HEADER_BLOCK_END
;LAYER_CHANGE
;Z:0.2
; FEATURE: Outer wall
G1 X10 Y10 F3000
G1 X20 Y10 E1
; filament used [mm] = 3845.21
; filament used [cm3] = 9.25
; filament used [g] = 11.65
; total filament change = 0
; CONFIG_BLOCK_START
; layer_height = 0.2
; sparse_infill_pattern = crosshatch
; machine_max_acceleration_x = 6000,6000
; filament_ids = GFL99
; CONFIG_BLOCK_END
";

/// Той самий куб іншою версією: швидше, інший патерн заповнення, з’явився новий ключ.
const GCODE_B: &str = "\
; HEADER_BLOCK_START
; model printing time: 18m 15s; total estimated time: 24m 31s
; total layer number: 100
; max_z_height: 20
; HEADER_BLOCK_END
;LAYER_CHANGE
;Z:0.2
; FEATURE: Outer wall
G1 X10 Y10 F3000
G1 X20 Y10 E1
; filament used [mm] = 3798.50
; filament used [cm3] = 9.14
; filament used [g] = 11.51
; total filament change = 2
; CONFIG_BLOCK_START
; layer_height = 0.2
; sparse_infill_pattern = grid
; enable_arc_fitting = enabled
; filament_ids = GFL00
; CONFIG_BLOCK_END
";

fn script(dir: &Path, name: &str, help: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--help\" ]; then printf '{help}\\n'; exit 0; fi\n{body}"
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Мок рушія: `--help` із версією й прапорцями (без `--export-3mf` — сумісний режим
/// GcodeOnly, пакет `.gcode.3mf` збирає Slicenv), нарізка пише `plate_1.gcode`.
fn mock(dir: &Path, name: &str, version: &str, gcode: &str, capture: Option<&Path>) -> PathBuf {
    let help = format!(
        "{version}\\n --slice --outputdir --load-settings --load-filaments --load-defaultfila --orient --arrange --debug"
    );
    let copy = capture.map(|c| format!("cp machine.json process.json filament.json '{}'\n", c.display()));
    let body = format!(
        "{}cat > plate_1.gcode <<'G'\n{gcode}G\nexit 0\n",
        copy.unwrap_or_default()
    );
    script(dir, name, &help, &body)
}

/// Мінімальний каталог профілів: принтер, процес з успадкуванням, філамент.
/// `extra` — ключі процесу «Fine», які відрізняються між каталогами.
fn catalog(root: &Path, extra: &[(&str, &str)]) {
    let system = root.join("system/BBL");
    for dir in ["machine", "process", "filament"] {
        fs::create_dir_all(system.join(dir)).unwrap();
    }
    let put = |dir: &str, name: &str, body: String| {
        fs::write(system.join(dir).join(format!("{name}.json")), body).unwrap();
    };
    put(
        "machine",
        "Printer A",
        r#"{"name":"Printer A","type":"machine","printable_area":["0x0","256x256"],"nozzle_diameter":["0.4"]}"#.to_owned(),
    );
    put(
        "process",
        "Base",
        r#"{"name":"Base","type":"process","instantiation":"false","layer_height":"0.2","compatible_printers":["Printer A"]}"#
            .to_owned(),
    );
    let extra: String = extra.iter().map(|(k, v)| format!(",\"{k}\":\"{v}\"")).collect();
    put(
        "process",
        "Fine",
        format!(r#"{{"name":"Fine","type":"process","inherits":"Base"{extra}}}"#),
    );
    put(
        "filament",
        "PLA",
        r#"{"name":"PLA","type":"filament","compatible_printers":["Printer A"],"nozzle_temperature":["220"]}"#.to_owned(),
    );
    fs::write(
        root.join("system/BBL.json"),
        r#"{"name":"BBL","version":"1"}"#,
    )
    .unwrap();
}

fn input_3mf(dir: &Path) -> PathBuf {
    let path = dir.join("model.3mf");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("3D/3dmodel.model", options).unwrap();
    zip.write_all(
        br#"<?xml version="1.0"?><model><metadata name="Application">OrcaSlicer-2.4.2</metadata></model>"#,
    )
    .unwrap();
    zip.finish().unwrap();
    path
}

#[test]
fn compare_runs_engines_in_sequence_and_isolates_failures() {
    let scratch = tempfile::tempdir().unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        std::env::set_var("HOME", scratch.path().join("home"));
        std::env::set_var("XDG_CONFIG_HOME", scratch.path().join("home/.config"));
        std::env::set_var("XDG_DATA_HOME", scratch.path().join("home/.local/share"));
        std::env::set_var("XDG_CACHE_HOME", scratch.path().join("home/.cache"));
        std::env::set_var("XDG_STATE_HOME", scratch.path().join("home/.local/state"));
    }
    // Каталоги профілів рушіїв окремі: у «вирівняному» режимі різницю видно в JSON,
    // який отримав другий рушій.
    let orca_root = scratch.path().join("orca-profiles");
    let bambu_root = scratch.path().join("bambu-profiles");
    catalog(&orca_root, &[("sparse_infill_pattern", "crosshatch"), ("brim_type", "outer")]);
    catalog(&bambu_root, &[("sparse_infill_pattern", "grid")]);
    unsafe {
        std::env::set_var("ORCA_PROFILE_ROOT", &orca_root);
        std::env::set_var("SLICENV_PROFILE_ROOT", &bambu_root);
    }
    let capture = scratch.path().join("capture");
    fs::create_dir_all(&capture).unwrap();
    let a = mock(
        scratch.path(),
        "orca-2.4.2",
        "OrcaSlicer-2.4.2",
        GCODE_A,
        None,
    );
    let b = mock(
        scratch.path(),
        "bambu-02.07",
        "BambuStudio-02.07.01.62",
        GCODE_B,
        Some(&capture),
    );
    // Третій рушій падає: рядок з помилкою, пакет не зривається.
    let c = script(
        scratch.path(),
        "broken-2.5.0",
        "OrcaSlicer-2.5.0\\n --slice --outputdir --load-settings --load-filaments --orient --arrange --debug",
        "exit 3\n",
    );
    let engines = [
        ("orca:2.4.2", EngineKind::Orca, &a),
        ("bambu:02.07.01.62", EngineKind::Bambu, &b),
        ("orca:2.5.0-broken", EngineKind::Orca, &c),
    ]
    .into_iter()
    .map(|(spec, kind, path)| CompareEngine {
        spec: spec.into(),
        engine: Engine { kind, path: path.clone() },
    })
    .collect();
    let request = CompareRequest {
        input: input_3mf(scratch.path()),
        plate: 1,
        engines,
        selection: Selection {
            machine: MACHINE.into(),
            process: PROCESS.into(),
            filament: FILAMENT.into(),
            bed_type: "Textured PEI Plate".into(),
        },
        align: AlignMode::AsIs,
        allow_newer_file: None,
    };
    let rows = slicer::compare::compare(&request, &CompareOptions::default(), &SliceCancellation::default());
    assert_eq!(rows.len(), 3, "по рядку на кожен рушій");

    // Базовий: метрики з G-code, без дельт і дифу.
    let a = &rows[0];
    let metrics = a.metrics.as_ref().expect("перший рушій нарізав");
    assert_eq!(metrics.layers, 100);
    assert!((metrics.total_time_s - 1755.0).abs() < 1e-6, "{}", metrics.total_time_s);
    assert!((metrics.model_time_s - 1379.0).abs() < 1e-6);
    assert_eq!(metrics.filament_used_mm, [3845.21]);
    assert!((metrics.filament_g.unwrap() - 11.65).abs() < 1e-9);
    assert_eq!(metrics.filament_changes, Some(0));
    assert_eq!(metrics.config["sparse_infill_pattern"], "crosshatch");
    assert!(a.deltas.is_none() && a.config_diff.is_none() && a.aligned.is_none());
    assert!(a.gcode_3mf.as_ref().is_some_and(|p| p.is_file()));

    // Другий: дельти до першого й структурований диф.
    let b = &rows[1];
    let metrics = b.metrics.as_ref().expect("другий рушій нарізав");
    assert_eq!(metrics.config["sparse_infill_pattern"], "grid");
    let deltas = b.deltas.as_ref().unwrap();
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(close(
        deltas.total_time_pct.unwrap(),
        (1471.0 - 1755.0) / 1755.0 * 100.0
    ));
    assert!(close(deltas.model_time_pct.unwrap(), (1095.0 - 1379.0) / 1379.0 * 100.0));
    assert_eq!((deltas.layers, deltas.filament_changes), (0, Some(2)));
    let diff = b.config_diff.as_ref().unwrap();
    assert_eq!(diff.changed.len(), 1, "{diff:?}");
    assert_eq!(diff.changed[0].key, "sparse_infill_pattern");
    assert_eq!(diff.added.len(), 1, "{diff:?}");
    assert_eq!(diff.added[0].key, "enable_arc_fitting");
    assert_eq!(diff.removed.len(), 1, "{diff:?}");
    assert_eq!(diff.removed[0].key, "machine_max_acceleration_x");
    // filament_ids — ідентифікатори рушія, у дифі їх не видно, лише в лічильнику.
    assert_eq!(diff.noise_filtered, 1);

    // Третій упав: рядок з помилкою, решта з метриками.
    let c = &rows[2];
    assert!(c.metrics.is_none(), "зламаний рушій не дає метрик");
    assert!(c.error.as_ref().is_some_and(|e| e.to_string().contains("не нарізав")), "{:?}", c.error);

    // «Вирівняно»: значення першого рушія форсується в --load-settings другого.
    let request = CompareRequest { align: AlignMode::Aligned, ..request.clone() };
    let rows = slicer::compare::compare(&request, &CompareOptions::default(), &SliceCancellation::default());
    let b = &rows[1];
    let aligned = b.aligned.as_ref().expect("звіт вирівнювання другого рушія");
    assert_eq!(aligned.forced, 1, "різний лише sparse_infill_pattern");
    assert!(
        aligned
            .unaligned
            .iter()
            .any(|k| k.key == "brim_type" && k.reason.contains("key is not present")),
        "{aligned:?}"
    );
    let process: serde_json::Value =
        serde_json::from_slice(&fs::read(capture.join("process.json")).unwrap()).unwrap();
    assert_eq!(process["sparse_infill_pattern"], "crosshatch", "значення базового рушія");
    // Зламаний рушій у вирівняному режимі так само ізольований.
    assert!(rows[2].metrics.is_none() && rows[2].error.is_some());
}
