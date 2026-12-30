//! Паузи й зміни філаменту на шарі в справжніх рушіях: подія з проєкту Slicenv є в G-code на своєму
//! шарі, у сумісному режимі теж, а зниклу висоту називає попередження.
//!
//! Рушії — `SLICENV_REGRESSION_ENGINES="bambu=/шлях/AppRun;orca=/шлях/AppRun"`; запуск —
//! `-- --ignored`. Один рушій — близько 20 с; кілька швидше окремими процесами.
#![cfg(target_os = "linux")]

use gcode::{FoundEvent, LayerEventScan};
use project::{ImportedModel, LayerEventKind, PlateLayerEvent, Project};
use serde_json::{Value, json};
use slicer::{Engine, EngineKind, Kind, Overrides, PresetStore, Selection, SliceRequest};
use std::{fs, path::Path};

const BOX: &str = "v 0 0 0\nv 20 0 0\nv 0 20 0\nv 20 20 0\nv 0 0 6\nv 20 0 6\nv 0 20 6\nv 20 20 6\n\
    f 1 3 4 2\nf 5 6 8 7\nf 1 2 6 5\nf 3 7 8 4\nf 1 5 7 3\nf 2 4 8 6\n";

struct Bench<'a> {
    label: String,
    engine: &'a Engine,
    store: &'a PresetStore,
    identity: String,
    newer: bool,
    work: &'a Path,
}

struct Case<'a> {
    selection: &'a Selection,
    /// Середини копій деталі по X.
    at: &'a [f64],
    plate: u32,
    slots: usize,
    process: Value,
    /// Стадія сумісного режиму, запам’ятована для рушія.
    stage: Option<&'a str>,
    events: Vec<PlateLayerEvent>,
}

struct Sliced {
    found: Vec<(f64, FoundEvent, bool)>,
    warnings: Vec<String>,
    /// Кінці рухів `G1 X… Y…`.
    moves: Vec<[f64; 2]>,
}

fn event(top_z: f64, kind: LayerEventKind, extruder: u32) -> PlateLayerEvent {
    // Команда навмисно чужа: рушій бере паузу з профілю принтера.
    let gcode = if kind == LayerEventKind::ToolChange { "tool_change" } else { "M117 FILE" };
    PlateLayerEvent { top_z, kind, extruder, color: "#00FF00".into(), gcode: gcode.into() }
}

impl Bench<'_> {
    fn slice(&self, name: &str, case: &Case) -> Sliced {
        let compat = slicer::cache_dir().join("engine-compat.json");
        let _ = fs::remove_file(&compat);
        if let Some(stage) = case.stage {
            fs::create_dir_all(compat.parent().unwrap()).unwrap();
            let entry = json!({&self.identity: {"stage": stage, "crashes_in_safe_mode": false}});
            fs::write(&compat, entry.to_string()).unwrap();
        }
        let mut p = Project::default();
        for n in 1..=case.plate {
            p.add_plate(format!("P{n}")).unwrap();
        }
        for (i, x) in case.at.iter().enumerate() {
            let model = ImportedModel::from_mesh(format!("O{i}"), project::parse_obj(BOX).unwrap(), None);
            p.add_model(model, case.plate, [*x, 128.0], [0.0; 2], [256.0; 2]).unwrap();
        }
        if case.slots > 1 {
            let colours = ["#D02020", "#2020D0", "#20D020"];
            p.config.insert("filament_settings_id".into(), json!(vec![&case.selection.filament; case.slots]));
            p.config.insert("filament_colour".into(), json!(colours[..case.slots]));
        }
        if case.at.len() > 1 && case.slots > 1 {
            p.objects[1].config.insert("extruder".into(), "2".into());
        }
        for event in &case.events {
            p.add_layer_event(case.plate, event).unwrap();
        }
        let input = self.work.join("in.3mf");
        p.save_3mf_for_engine(&input).unwrap();
        let request = SliceRequest {
            input,
            plate: case.plate,
            allow_newer_file: self.newer,
            selection: case.selection.clone(),
            overrides: Overrides { process: case.process.as_object().cloned().unwrap_or_default(), ..Default::default() },
        };
        let mut out = slicer::slice_with_engine(self.engine, self.store, &request)
            .unwrap_or_else(|e| panic!("{} · {name}: {e:#}", self.label));
        assert_eq!(out.compatibility_note.is_some(), case.stage.is_some());
        mcp::plate_fit::add_warnings(&mut out, &p, case.plate, None);
        let text = fs::read_to_string(out.gcode_3mf.with_file_name(format!("plate_{}.gcode", case.plate))).unwrap();
        let scan = LayerEventScan::read(text.as_bytes()).unwrap();
        let sliced = Sliced {
            found: scan.found.iter().map(|f| (f.z, f.event, f.command)).collect(),
            warnings: out.warnings.iter().map(ToString::to_string).filter(|w| w.contains(" мм")).collect(),
            moves: text
                .lines()
                .filter_map(|l| {
                    let mut words = l.strip_prefix("G1 X")?.split(' ');
                    Some([words.next()?.parse().ok()?, words.next()?.strip_prefix('Y')?.parse().ok()?])
                })
                .collect(),
        };
        eprintln!("{} · {name}: {:?} {:?}", self.label, sliced.found, sliced.warnings);
        sliced
    }
}

#[test]
#[ignore = "потрібен справжній рушій: SLICENV_REGRESSION_ENGINES; див. заголовок модуля"]
fn layer_events_reach_the_gcode() {
    let engines = std::env::var("SLICENV_REGRESSION_ENGINES").expect("немає SLICENV_REGRESSION_ENGINES");
    assert!(engines.contains('='), "SLICENV_REGRESSION_ENGINES не називає жодного рушія");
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
    for (index, item) in engines.split(';').filter(|s| !s.is_empty()).enumerate() {
        let (family, path) = item.split_once('=').expect("kind=path");
        let kind = if family == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
        let engine = Engine { kind, path: path.into() };
        let version = PresetStore::engine_version(&engine);
        let work = scratch.path().join(format!("engine-{index}"));
        fs::create_dir_all(&work).unwrap();
        let packaged = fs::canonicalize(&engine.path).unwrap().parent().unwrap().join("resources/profiles");
        let (root, vendors) = if packaged.join("BBL.json").is_file() {
            (packaged, true)
        } else {
            slicer::opc::import_catalog(&packaged, &work, "engine", &version, &["BBL"]).unwrap();
            (work.join("engine").join(&version), false)
        };
        let info = engine.probe().unwrap();
        let store = PresetStore::open_with_own_root(&root, &work.join("own")).unwrap();
        let bench = Bench {
            label: format!("{family} {version}"),
            engine: &engine,
            store: &store,
            identity: info.identity.clone(),
            newer: info.supports_flag("--allow-newer-file"),
            work: &work,
        };
        check(&bench, vendors);
    }
}

fn check(bench: &Bench, vendors: bool) {
    use LayerEventKind::{Pause, ToolChange};
    let a1 = Selection {
        machine: "Bambu Lab A1 0.4 nozzle".into(),
        process: "0.20mm Standard @BBL A1".into(),
        filament: "Bambu PLA Basic @BBL A1".into(),
        bed_type: "Textured PEI Plate".into(),
    };
    let case = |events: Vec<PlateLayerEvent>| Case {
        selection: &a1, at: &[128.0], plate: 1, slots: 1, process: json!({}), stage: None, events,
    };
    let pause = |z: f64| (z, FoundEvent::Pause, true);

    let one = bench.slice("пауза", &case(vec![event(3.0, Pause, 1), event(4.2, Pause, 1)]));
    assert_eq!((one.found, one.warnings.len()), (vec![pause(3.0), pause(4.2)], 0));

    // Друга пластина: позначка Bambu Studio в копії для рушія не зсуває деталь.
    let plain = bench.slice("друга пластина без паузи", &Case { plate: 2, ..case(vec![]) });
    let second = bench.slice("друга пластина", &Case { plate: 2, ..case(vec![event(3.0, Pause, 1)]) });
    assert_eq!(second.found, [pause(3.0)]);
    // Рівності рухів не вимагаємо: Bambu Studio й той самий файл ріже з кількома іншими лініями.
    let extent = |s: &Sliced| {
        let side = |axis: usize| {
            let values = || s.moves.iter().map(move |m| m[axis]);
            [values().fold(f64::MAX, f64::min), values().fold(f64::MIN, f64::max)]
        };
        [side(0), side(1)].concat()
    };
    assert!(plain.found.is_empty() && plain.moves.len() > 1000);
    assert_eq!(plain.moves.len(), second.moves.len(), "пауза не додає рухів");
    assert_eq!(extent(&plain), extent(&second), "деталь лишилася на місці");

    // Висот 3,07 і 9 мм немає: подія або на сусідньому шарі, або зникла, і про це сказано.
    let moved = bench.slice("зниклі висоти", &case(vec![event(3.07, Pause, 1), event(9.0, Pause, 1)]));
    assert_eq!(moved.found[0], pause(3.0));
    assert_eq!(moved.warnings.len(), 2, "{:?}", moved.warnings);
    assert!(moved.warnings[0].contains("паузу на шарі з висотою 3,00 мм"), "{:?}", moved.warnings);

    for stage in ["plain_plates", "gcode_only", "no_project_settings"] {
        let safe = bench.slice(stage, &Case { stage: Some(stage), ..case(vec![event(3.0, Pause, 1)]) });
        assert_eq!((safe.found, safe.warnings.len()), (vec![pause(3.0)], 0), "{stage}");
    }

    let apart = Case { at: &[30.0, 225.0], process: json!({"print_sequence": "by object"}), ..case(vec![event(3.0, Pause, 1)]) };
    let by_object = bench.slice("по об’єктах", &apart);
    // Жоден рушій подій тут не додає; меню пояснює це наперед, а чужому файлові дістається попередження.
    assert!(by_object.found.is_empty() && by_object.warnings.len() == 1, "{:?}", by_object.found);
    let alone = bench.slice("по об’єктах, одна модель", &Case { at: &[128.0], ..apart });
    // OrcaSlicer пропускає паузу й для однієї моделі, Bambu Studio — лише для кількох.
    let expected = if bench.engine.kind == EngineKind::Orca { (vec![], 1) } else { (vec![pause(3.0)], 0) };
    assert_eq!((alone.found, alone.warnings.len()), expected);

    let change = bench.slice("зміна філаменту", &Case { slots: 2, ..case(vec![event(3.0, ToolChange, 2), event(4.0, ToolChange, 1)]) });
    assert!(change.found.contains(&(3.0, FoundEvent::Filament(2), true)), "{:?}", change.found);
    assert!(change.found.contains(&(4.0, FoundEvent::Filament(1), true)), "{:?}", change.found);
    assert!(change.warnings.is_empty(), "{:?}", change.warnings);
    let single = bench.slice("зміна без другого філаменту", &case(vec![event(3.0, ToolChange, 2)]));
    assert_eq!(single.warnings.len(), 1);

    // Моделі самі друкуються двома філаментами: зміну на шарі рушій пропускає, тож меню її не пропонує.
    let mixed = Case { at: &[60.0, 180.0], slots: 2, ..case(vec![event(3.0, ToolChange, 2), event(3.0, Pause, 1)]) };
    let mixed = bench.slice("дві моделі різними філаментами", &mixed);
    assert!(mixed.found.contains(&pause(3.0)), "{:?}", mixed.found);
    assert!(mixed.warnings.len() == 1 && mixed.warnings[0].contains("кількома філаментами"), "{:?}", mixed.warnings);

    if vendors {
        let machine = "Voron 2.4 250 0.4 nozzle";
        let pick = |kind, wanted: &str| {
            let list = bench.store.compatible_with_conditions(kind, machine);
            list.iter().find(|p| p.name.contains(wanted)).or(list.first()).map_or_else(|| "Generic PLA @System".to_owned(), |p| p.name.clone())
        };
        let voron = Selection {
            machine: machine.into(),
            process: pick(Kind::Process, "0.20mm Standard"),
            filament: pick(Kind::Filament, "Generic PLA"),
            bed_type: "Textured PEI Plate".into(),
        };
        let klipper = bench.slice("Klipper", &Case { selection: &voron, ..case(vec![event(3.0, Pause, 1)]) });
        assert_eq!((klipper.found, klipper.warnings.len()), (vec![pause(3.0)], 0));
    }
}
