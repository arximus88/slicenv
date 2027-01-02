//! Нарізка власним рушієм (`slicenv-engine slice`) поруч з OrcaSlicer на тих самих профілях: деталі
//! на своїх місцях, температури ті самі, пластику й часу приблизно стільки ж, а чого рушій не
//! вміє — сказано до нарізки.
//!
//! `SLICENV_OWN_ENGINE=<slicenv-engine>` і `SLICENV_REGRESSION_ENGINES="orca=/шлях/AppRun"`; запуск —
//! `-- --ignored`.
use std::path::Path;

use project::{Primitive, Project};
use slicer::{Engine, EngineKind, Overrides, PresetStore, SliceRequest, SliceWarning};

const A1: &str = "Bambu Lab A1 0.4 nozzle";
/// Типове заповнення профілів OrcaSlicer 2.4 (`crosshatch`) рушій замінює своїм і каже про це.
const INFILL: [&str; 1] = ["sparse_infill_pattern"];

/// Профілі OrcaSlicer; версія 2.5 тримає їх лише в `BBL.opc`, тож розпаковує їх у `scratch`.
fn profiles(engine: &Engine, scratch: &Path) -> std::path::PathBuf {
    let own = engine.path.parent().unwrap().join("resources/profiles");
    if own.join("BBL.json").is_file() {
        return own;
    }
    slicer::opc::import_catalog(&own, scratch, "engine", "own", &["BBL"]).expect("профілі з .opc");
    scratch.join("engine/own")
}

/// Що друкує G-code: межі ліній моделі, пластик, шари й усі команди нагріву.
#[derive(Debug, Default)]
struct Printed {
    lo: [f64; 2],
    hi: [f64; 2],
    plastic: f64,
    layers: usize,
    heat: Vec<String>,
}

fn printed(gcode: &str) -> Printed {
    let mut out = Printed { lo: [f64::MAX; 2], hi: [f64::MIN; 2], ..Default::default() };
    let (mut at, mut custom) = ([0.0; 2], true);
    for line in gcode.lines() {
        if line == "; CHANGE_LAYER" {
            out.layers += 1;
        } else if let Some(feature) = line.strip_prefix("; FEATURE:") {
            custom = feature.trim() == "Custom";
        }
        let code = line.split(';').next().unwrap();
        let mut words = code.split_whitespace();
        let command = words.next().unwrap_or_default();
        if ["M104", "M109", "M140", "M190"].contains(&command) {
            out.heat.push(code.trim().to_owned());
        }
        if !["G1", "G2", "G3"].contains(&command) {
            continue;
        }
        let (mut e, mut moved) = (0.0, false);
        for word in words {
            let Ok(value) = word[1..].parse::<f64>() else { continue };
            match word.as_bytes()[0] {
                b'X' => (at[0], moved) = (value, true),
                b'Y' => (at[1], moved) = (value, true),
                b'E' => e = value,
                _ => {}
            }
        }
        if e > 0.0 && moved && !custom && out.layers > 0 {
            out.plastic += e;
            for axis in 0..2 {
                out.lo[axis] = out.lo[axis].min(at[axis]);
                out.hi[axis] = out.hi[axis].max(at[axis]);
            }
        }
    }
    out
}

fn gcode(package: &Path, plate: u32) -> String {
    use std::io::Read as _;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(package).unwrap()).unwrap();
    let mut text = String::new();
    zip.by_name(&format!("Metadata/plate_{plate}.gcode")).unwrap().read_to_string(&mut text).unwrap();
    text
}

fn near(a: f64, b: f64, share: f64) -> bool {
    (a - b).abs() <= share * b
}

#[test]
#[ignore = "потрібні SLICENV_OWN_ENGINE і OrcaSlicer у SLICENV_REGRESSION_ENGINES; див. заголовок модуля"]
fn the_own_engine_prints_what_orca_would() {
    let engines = std::env::var("SLICENV_REGRESSION_ENGINES").unwrap_or_default();
    let orca = engines.split(';').find_map(|item| item.strip_prefix("orca="));
    let orca = orca.expect("немає OrcaSlicer у SLICENV_REGRESSION_ENGINES");
    let own = std::env::var("SLICENV_OWN_ENGINE").expect("немає SLICENV_OWN_ENGINE");
    let own = Engine { kind: EngineKind::Slicenv, path: own.into() };
    let orca = Engine { kind: EngineKind::Orca, path: orca.into() };
    assert!(slicer::own_engine::can_slice(&own.path), "рушій не вміє нарізати");
    let scratch = tempfile::tempdir().unwrap();
    // SAFETY: єдиний тест у цьому бінарнику.
    unsafe {
        std::env::set_var("ORCA_SLICER", &orca.path);
        std::env::set_var("ORCA_PROFILE_ROOT", profiles(&orca, scratch.path()));
    }
    let store = PresetStore::open_for_engine(&own).unwrap();
    assert_eq!(store.engine_kind(), Some(EngineKind::Orca));
    let selection = store.defaults_for_machine(A1).unwrap();

    // Дві пластини; на другій — дві різні деталі не посередині столу.
    let mut project = Project::default();
    project.add_plate("").unwrap();
    project.add_plate("").unwrap();
    let mut add = |shape: Primitive, plate, center: [f64; 2], size: [f64; 3]| {
        let key = project.add_mesh_object("деталь", shape.mesh(), plate, center, [0.0; 2], [256.0; 2]).unwrap();
        let now = project.instance_bounds(key).unwrap().unwrap().size();
        project.scale(key, project::DVec3::from(size) / now).unwrap();
        project.drop_to_bed(key).unwrap();
        key
    };
    add(Primitive::Cube, 1, [128.0, 128.0], [20.0, 20.0, 20.0]);
    add(Primitive::Cube, 2, [50.0, 60.0], [30.0, 20.0, 10.0]);
    add(Primitive::Cylinder, 2, [180.0, 200.0], [25.0, 25.0, 10.0]);

    let input = scratch.path().join("plates.3mf");
    project.save_3mf(&input).unwrap();
    let slice = |engine: &Engine, plate| {
        let request = SliceRequest {
            input: input.clone(),
            plate,
            allow_newer_file: false,
            selection: selection.clone(),
            overrides: Overrides::default(),
        };
        slicer::slice_with_engine(engine, &store, &request).unwrap()
    };
    for plate in [1, 2] {
        let (mine, theirs) = (slice(&own, plate), slice(&orca, plate));
        let (a, b) = (printed(&gcode(&mine.gcode_3mf, plate)), printed(&gcode(&theirs.gcode_3mf, plate)));
        eprintln!(
            "пластина {plate}: пластик {:.0} / {:.0} мм, час {:?} / {:?}, межі {:?}–{:?} / {:?}–{:?}",
            a.plastic, b.plastic, mine.print_time, theirs.print_time, a.lo, a.hi, b.lo, b.hi
        );
        assert_eq!(a.layers, b.layers);
        assert_eq!(a.heat, b.heat, "нагрів той самий");
        for axis in 0..2 {
            assert!((a.lo[axis] - b.lo[axis]).abs() < 0.1 && (a.hi[axis] - b.hi[axis]).abs() < 0.1, "{a:?} {b:?}");
        }
        assert!(near(a.plastic, b.plastic, 0.12), "{} {}", a.plastic, b.plastic);
        assert!(near(mine.print_time.as_secs_f64(), theirs.print_time.as_secs_f64(), 0.25));
        for warning in &mine.warnings {
            assert!(!matches!(warning, SliceWarning::Ignored { keys, .. } if *keys != INFILL), "{warning:?}");
        }
        // Пакунок читається так само, як і від інших рушіїв.
        assert!(gcode(&mine.gcode_3mf, plate).contains("; CONFIG_BLOCK_START"));
    }

    // Параметри, яких профілі не перелічують, доходять до рушія; своїх параметрів Blood не бачать інші.
    let values = serde_json::json!({
        "sparse_infill_pattern": "grid", "sparse_infill_density": "5%", "roof_span": "5", "travel_around": "1.5",
        "enable_support": "1", "support_type": "normal(auto)", "bridge_no_support": "1", "max_bridge_length": "10",
        "counterbore_hole_bridging": "partiallybridge", "support_ironing": "1",
    });
    let values = values.as_object().unwrap();
    let sliced = |engine: &Engine, without: &[&str]| {
        let process = values.iter().filter(|(key, _)| !without.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        let overrides = Overrides { process, ..Default::default() };
        let request = SliceRequest { input: input.clone(), plate: 2, allow_newer_file: false, selection: selection.clone(), overrides };
        let out = slicer::slice_with_engine(engine, &store, &request).unwrap();
        let ignored = out.warnings.iter().flat_map(|w| match w {
            SliceWarning::Ignored { keys, .. } => keys.clone(),
            _ => Vec::new(),
        });
        (ignored.filter(|key| values.contains_key(key)).collect::<Vec<_>>(), gcode(&out.gcode_3mf, 2))
    };
    let blood = slicer::own_engine::Program::of(&own.path) == slicer::own_engine::Program::Blood;
    let (ignored, all) = sliced(&own, &[]);
    eprintln!("не враховано: {ignored:?}");
    for key in slicer::own_engine::BLOOD_ONLY {
        assert!(!ignored.iter().any(|k| k == key));
        assert_eq!(all.contains(&format!("; {key} = ")), blood, "{key}");
        let moves = |gcode: &str| gcode.lines().filter(|l| !l.starts_with(';')).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(moves(&all) != moves(&sliced(&own, &[key]).1), blood, "{key} змінює рух лише в Blood");
    }
    if blood {
        assert_eq!(ignored, Vec::<String>::new());
    }
    // Проєкт, збережений з Blood, нарізається і в OrcaSlicer.
    let mut saved = Project::load(&input).unwrap();
    saved.config.extend(values.clone());
    saved.config.insert("different_settings_to_system".into(), serde_json::json!(["roof_span;travel_around", "", ""]));
    saved.save_3mf(&input).unwrap();
    slice(&orca, 1);

    // Дві деталі можна пропускати окремо, і номери — від тих самих копій; на пластині з однією міток немає.
    let (lo, hi) = ([0.0; 2], [256.0; 2]);
    for (plate, count) in [(1, 0), (2, 2)] {
        let out = slice(&own, plate);
        let found = mcp::part_ids::find(&out.gcode_3mf, &project, plate, lo, hi).unwrap();
        assert_eq!(found.map_or(0, |(ids, _)| ids.len()), count, "пластина {plate}");
    }
    // P1S: сопло зсунуте на 2 мм. Рушій, який цього не знає, нарізати там не може.
    let p1s = store.defaults_for_machine("Bambu Lab P1S 0.4 nozzle").unwrap();
    let limits = slicer::own_engine::review(&own, &store, &p1s, &Overrides::default(), &project, 1, &Default::default()).unwrap();
    let old = ["0.5.0", "0.5.1"].contains(&own.probe().unwrap().version.as_str());
    assert_eq!(limits.iter().any(|l| l.stops && l.text.contains("зі зсувом")), old, "{limits:?}");
    if !old {
        for name in ["Bambu Lab P1S 0.4 nozzle", "Bambu Lab X1 Carbon 0.4 nozzle"] {
            let selection = store.defaults_for_machine(name).unwrap();
            let slice = |engine: &Engine| {
                let request = SliceRequest { input: input.clone(), plate: 2, allow_newer_file: false, selection: selection.clone(), overrides: Overrides::default() };
                slicer::slice_with_engine(engine, &store, &request).unwrap()
            };
            let (mine, theirs) = (slice(&own), slice(&orca));
            let (a, b) = (printed(&gcode(&mine.gcode_3mf, 2)), printed(&gcode(&theirs.gcode_3mf, 2)));
            for axis in 0..2 {
                assert!((a.lo[axis] - b.lo[axis]).abs() < 0.1 && (a.hi[axis] - b.hi[axis]).abs() < 0.1, "{name}: {a:?} {b:?}");
            }
            let found = mcp::part_ids::find(&mine.gcode_3mf, &project, 2, lo, hi).unwrap();
            assert_eq!(found.map_or(0, |(ids, _)| ids.len()), 2, "{name}: номери деталей");
        }
    }

    let review = |project: &Project, overrides: &Overrides| {
        slicer::own_engine::review(&own, &store, &selection, overrides, project, 1, &Default::default()).unwrap()
    };
    let usual = review(&project, &Overrides::default());
    assert!(usual.iter().all(|l| !l.stops && l.keys == INFILL), "типовий профіль — без зауважень: {usual:?}");
    let with = |key: &str, value: &str| {
        let mut overrides = Overrides::default();
        overrides.process.insert(key.into(), value.into());
        review(&project, &overrides)
    };
    // Чого рушій не враховує, він називає сам.
    // Верх прасують обидва: Blood із 0.5.14, Rattle із 0.5.21.
    for (key, value) in [("combine_brims", "1")] {
        let limits = with(key, value);
        assert!(limits.iter().any(|l| !l.stops && l.keys.iter().any(|k| k == key)), "{key}: {limits:?}");
    }
    for (key, value) in [("spiral_mode", "1"), ("raft_layers", "2")] {
        // Вазу Rattle друкує з 0.5.22.
        if !blood && key == "spiral_mode" {
            continue;
        }
        let limits = with(key, value);
        assert!(limits.iter().any(|l| l.stops), "{key}: {limits:?}");
    }
    // Два сопла: відмова до нарізки.
    let two = store.defaults_for_machine("Bambu Lab H2D 0.4 nozzle").unwrap();
    let limits = slicer::own_engine::review(&own, &store, &two, &Overrides::default(), &project, 1, &Default::default()).unwrap();
    assert!(limits.iter().any(|l| l.stops), "{limits:?}");
}
