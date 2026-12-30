//! Діапазон висот без `layer_height` на справжніх рушіях. Самі OrcaSlicer 2.4–2.5 і Bambu
//! Studio 2.7 на такому 3MF аварійно завершуються (сигнал 11); через Slicenv він нарізається, а
//! стінки й заповнення діапазону діють від його низу до верху деталі.
//!
//! Рушії — `SLICENV_REGRESSION_ENGINES="bambu=/шлях/AppRun;orca=/шлях/AppRun"`, інакше керовані
//! Slicenv зі справжнього HOME (лише запуск). JSON-профілі — `resources/profiles` поруч із рушієм
//! або з його кешу `.opc`. Запуск — `-- --ignored`; без рушія тест падає. Усі процеси — з
//! тимчасовим HOME/XDG_*.
#![cfg(target_os = "linux")]

use gcode::Role;
use slicer::{Engine, EngineKind, Overrides, PresetStore, Selection, SliceRequest};
use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    process::Command,
};

/// Висота коробки й низ діапазону, мм; діапазон — до самого верху.
const TOP: f32 = 8.0;
const FROM: f32 = 4.0;

fn engines(home: &Path) -> Vec<Engine> {
    let kind = |family: &str| if family == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
    if let Ok(list) = std::env::var("SLICENV_REGRESSION_ENGINES") {
        return list
            .split(';')
            .filter_map(|item| item.split_once('='))
            .map(|(family, path)| Engine { kind: kind(family), path: path.into() })
            .collect();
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

fn profiles(engine: &Engine, version: &str, scratch: &Path) -> Option<PathBuf> {
    let packaged = fs::canonicalize(&engine.path).ok()?.parent()?.join("resources/profiles");
    if packaged.join("BBL.json").is_file() {
        return Some(packaged);
    }
    slicer::opc::import_catalog(&packaged, scratch, "engine", version, &["BBL"]).ok()?;
    Some(scratch.join("engine").join(version))
}

/// Фікстура `small`, де замість сфери — коробка 20×20×[`TOP`] мм (стінки однакові на всіх
/// шарах), з діапазонами `ranges` і власною висотою шару об’єкта.
fn boxed(sphere: &Path, output: &Path, own_height: Option<&str>, ranges: &str) {
    const MODEL: &str = "3D/3dmodel.model";
    const SETTINGS: &str = "Metadata/model_settings.config";
    let mut archive = zip::ZipArchive::new(fs::File::open(sphere).unwrap()).unwrap();
    let mut text = |name: &str| {
        let mut text = String::new();
        archive.by_name(name).unwrap().read_to_string(&mut text).unwrap();
        text
    };
    let (mut model, mut settings) = (text(MODEL), text(SETTINGS));
    let mut mesh = String::from("<mesh><vertices>");
    for z in [0.0, TOP] {
        for (x, y) in [(-10, -10), (10, -10), (10, 10), (-10, 10)] {
            mesh += &format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#);
        }
    }
    mesh += "</vertices><triangles>";
    for [a, b, c] in [
        [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
        [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
    ] {
        mesh += &format!(r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#);
    }
    mesh += "</triangles></mesh>";
    let (start, end) = (model.find("<mesh>").unwrap(), model.find("</mesh>").unwrap() + "</mesh>".len());
    model.replace_range(start..end, &mesh);
    if let Some(height) = own_height {
        let object = r#"<object id="1">"#;
        assert!(settings.contains(object));
        settings = settings.replace(object, &format!(r#"{object}<metadata key="layer_height" value="{height}"/>"#));
    }
    let ranges = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>{ranges}</objects>");
    let mut writer = zip::ZipWriter::new(fs::File::create(output).unwrap());
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i).unwrap();
        if !file.name().is_ok_and(|n| n == MODEL || n == SETTINGS) {
            writer.raw_copy_file(file).unwrap();
        }
    }
    for (name, text) in [(MODEL, &model), (SETTINGS, &settings), ("Metadata/layer_config_ranges.xml", &ranges)] {
        writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}

/// Шар деталі: верх, товщина, довжина стінок і внутрішнього заповнення, мм.
#[derive(Debug)]
struct Layer {
    z: f32,
    height: f32,
    walls: f32,
    infill: f32,
}

fn layers(package: &Path) -> Vec<Layer> {
    let mut archive = zip::ZipArchive::new(fs::File::open(package).unwrap()).unwrap();
    let mut text = String::new();
    archive.by_name("Metadata/plate_1.gcode").unwrap().read_to_string(&mut text).unwrap();
    let path = gcode::parse(&text).unwrap();
    path.layers
        .iter()
        .map(|layer| {
            let sum = |roles: &[Role]| {
                path.segments[layer.segment_range.clone()]
                    .iter()
                    .filter(|s| s.is_extrusion && roles.contains(&s.role))
                    .map(|s| (s.to - s.from).length())
                    .sum()
            };
            Layer {
                z: layer.z,
                height: layer.height,
                walls: sum(&[Role::Perimeter, Role::ExternalPerimeter]),
                infill: sum(&[Role::InternalInfill]),
            }
        })
        .filter(|l: &Layer| l.walls > 0.0)
        .collect()
}

#[test]
#[ignore = "потрібен справжній рушій: SLICENV_REGRESSION_ENGINES або керований; див. заголовок модуля"]
fn range_without_layer_height_is_sliced_up_to_the_top() {
    let engines = engines(&PathBuf::from(std::env::var_os("HOME").unwrap_or_default()));
    let scratch = tempfile::tempdir().unwrap();
    let runtime = scratch.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        for (name, dir) in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_RUNTIME_DIR", "run"),
        ] {
            std::env::set_var(name, scratch.path().join(dir));
        }
    }
    let mut checked = 0;
    for (index, engine) in engines.iter().enumerate() {
        let version = PresetStore::engine_version(engine);
        let label = format!("{:?} {version}", engine.kind);
        let work = scratch.path().join(format!("engine-{index}"));
        fs::create_dir_all(&work).unwrap();
        let (Ok(info), Some(root)) = (engine.probe(), profiles(engine, &version, &work)) else {
            eprintln!("{label}: рушій не відповідає або немає профілів, пропущено");
            continue;
        };
        let store = PresetStore::open_with_own_root(&root, &work.join("own")).unwrap();
        let sphere = work.join("small.3mf");
        let fixture = Command::new("python3")
            .arg("-I")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/bench/fixture_3mf.py"))
            .args(["small".as_ref(), sphere.as_os_str(), "--profiles".as_ref(), root.as_os_str()])
            .output()
            .unwrap();
        assert!(fixture.status.success(), "{label}: {fixture:?}");
        let slice = |case: &str, own: Option<&str>, options: &str, process: serde_json::Value| {
            let input = work.join(format!("{case}.3mf"));
            let ranges = format!(r#"<object id="1"><range min_z="{FROM}" max_z="{TOP}">{options}</range></object>"#);
            boxed(&sphere, &input, own, if options.is_empty() { "" } else { &ranges });
            let request = SliceRequest {
                input,
                plate: 1,
                allow_newer_file: info.supports_flag("--allow-newer-file"),
                selection: Selection {
                    machine: "Bambu Lab A1 0.4 nozzle".into(),
                    process: "0.20mm Standard @BBL A1".into(),
                    filament: "Bambu PLA Basic @BBL A1".into(),
                    bed_type: "Textured PEI Plate".into(),
                },
                overrides: Overrides { process: process.as_object().unwrap().clone(), ..Default::default() },
            };
            let output = slicer::slice_with_engine(engine, &store, &request)
                .unwrap_or_else(|e| panic!("{label} {case}: {e:#}"));
            // Без аварій: сумісний режим не знадобився.
            assert_eq!(output.compatibility_note, None, "{label} {case}");
            let layers = layers(&output.gcode_3mf);
            let last = layers.last().unwrap();
            assert!((last.z - TOP).abs() < 0.15, "{label} {case}: верх {last:?}");
            layers
        };
        let options = r#"<option opt_key="wall_loops">6</option><option opt_key="sparse_infill_density">60%</option>"#;
        let plain = slice("plain", None, "", serde_json::json!({}));
        let range = slice("range", None, options, serde_json::json!({}));
        assert_eq!(plain.len(), range.len(), "{label}: та сама висота шару");
        // Останній шар рушій кладе з однією стінкою (`only_one_wall_top`), тож верх стінок —
        // передостанній. Заповнення порівнюється під верхньою оболонкою (1 мм).
        let count = plain.len();
        let (mut walls, mut infill) = (0, 0);
        for (i, (a, b)) in plain.iter().zip(&range).enumerate() {
            assert!((a.z - b.z).abs() < 0.01, "{label}: {a:?} {b:?}");
            if b.z < FROM - 1.2 {
                assert!((b.walls / a.walls - 1.0).abs() < 0.05, "{label}: нижче діапазону {a:?} {b:?}");
            } else if b.z > FROM + 0.05 && i + 1 < count {
                assert!(b.walls > a.walls * 2.0, "{label}: стінки діапазону {a:?} {b:?}");
                walls += 1;
                if b.z > FROM + 1.2 && b.z < TOP - 1.3 {
                    assert!(b.infill > a.infill * 1.5, "{label}: заповнення діапазону {a:?} {b:?}");
                    infill += 1;
                }
            }
        }
        assert!(walls >= 18 && infill >= 5, "{label}: перевірено стінок {walls}, заповнення {infill}");
        eprintln!("{label}: шарів {count}, у діапазоні стінки на {walls}, заповнення на {infill}");

        // Висота в діапазоні — чинна: з правок процесу, з об’єкта або явна.
        for (case, own, extra, process, expected) in [
            ("process", None, "", serde_json::json!({"layer_height": "0.28"}), 0.28),
            ("object", Some("0.12"), "", serde_json::json!({"layer_height": "0.28"}), 0.12),
            ("explicit", None, r#"<option opt_key="layer_height">0.16</option>"#, serde_json::json!({}), 0.16),
        ] {
            let layers = slice(case, own, &format!("{options}{extra}"), process);
            let inside: Vec<_> = layers.iter().filter(|l| l.z > FROM + 0.4 && l.z < TOP - 0.4).collect();
            assert!(inside.len() > 5, "{label} {case}");
            for pair in inside.windows(2) {
                let step = pair[1].z - pair[0].z;
                assert!((step - expected).abs() < 0.015, "{label} {case}: крок {step}, {pair:?}");
            }
            eprintln!("{label} {case}: шар у діапазоні {:.2} мм", inside[0].height);
        }
        checked += 1;
    }
    // Заданий рушій, якого не перевірено, — помилка, а не пропуск.
    let explicit = std::env::var_os("SLICENV_REGRESSION_enginesINES").is_some();
    assert!(checked > 0 && (!explicit || checked == engines.len()), "перевірено рушіїв: {checked} з {}", engines.len());
}
