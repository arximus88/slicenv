//! «Зменшити до N %» на справжніх рушіях: після поради модель завжди ріжеться, а на відсоток
//! більша вже ні або про неї теж попереджають.
//!
//! Рушії — `SLICENV_REGRESSION_ENGINES="bambu=/шлях/AppRun;orca=/шлях/AppRun"` (з JSON-профілями
//! поруч); запуск — `-- --ignored`. `SLICENV_FIT_SHARD=1/4` — лише кожен четвертий
//! випадок: один процес ріже по одному, тож частини запускають окремими процесами.
use project::{DVec3, Fit, Primitive, Project};
use slicer::{Engine, EngineKind, Overrides, PresetStore, Selection, SliceRequest};

const A1: &str = "Bambu Lab A1 0.4 nozzle";
const P1S: &str = "Bambu Lab P1S 0.4 nozzle";
const H2D: &str = "Bambu Lab H2D 0.4 nozzle";

struct Case {
    machine: &'static str,
    process: &'static str,
    primitive: Primitive,
    size: [f64; 3],
    set: &'static [(&'static str, &'static str)],
}

fn cases() -> Vec<Case> {
    let case = |machine, process, primitive, size, set| Case { machine, process, primitive, size, set };
    let mut out = Vec::new();
    for process in [
        "0.08mm Extra Fine @BBL A1",
        "0.20mm Standard @BBL A1",
        "0.24mm Draft @BBL A1",
        "0.28mm Extra Draft @BBL A1",
    ] {
        // Висота: рівно 256 мм після 80 % і довільна.
        out.push(case(A1, process, Primitive::Cube, [30.0, 30.0, 320.0], &[]));
        out.push(case(A1, process, Primitive::Cylinder, [40.0, 40.0, 297.3], &[]));
        out.push(case(A1, process, Primitive::Cube, [320.0, 100.0, 4.0], &[]));
        out.push(case(A1, process, Primitive::Cube, [100.0, 333.0, 4.0], &[]));
    }
    let standard = "0.20mm Standard @BBL A1";
    out.push(case(A1, standard, Primitive::Cube, [30.0, 30.0, 320.0], &[("raft_layers", "2")]));
    out.push(case(A1, standard, Primitive::Cube, [30.0, 30.0, 320.0], &[("initial_layer_print_height", "0.3")]));
    out.push(case(A1, standard, Primitive::Cube, [320.0, 320.0, 4.0], &[("skirt_loops", "2"), ("skirt_distance", "5")]));
    out.push(case(A1, standard, Primitive::Cube, [320.0, 320.0, 4.0], &[("brim_type", "outer_only"), ("brim_width", "5")]));
    out.push(case(
        A1,
        standard,
        Primitive::Cube,
        [320.0, 320.0, 4.0],
        &[("skirt_loops", "2"), ("skirt_distance", "5"), ("brim_type", "outer_only"), ("brim_width", "5")],
    ));
    // Кут P1S 18×28 мм принтер займає сам.
    let core = "0.20mm Standard @BBL X1C";
    out.push(case(P1S, core, Primitive::Cube, [256.0, 256.0, 4.0], &[]));
    out.push(case(P1S, core, Primitive::Cube, [300.0, 300.0, 4.0], &[]));
    out.push(case(P1S, core, Primitive::Cylinder, [300.0, 300.0, 4.0], &[]));
    // Одне сопло H2D дістає 325 з 350 мм.
    out.push(case(H2D, "0.20mm Standard @BBL H2D", Primitive::Cube, [350.0, 100.0, 4.0], &[]));
    out
}

/// Профілі рушія; OrcaSlicer 2.5 тримає їх лише в `BBL.opc`, тож розпаковує їх у `scratch`.
fn profiles(engine: &Engine, scratch: &std::path::Path) -> std::path::PathBuf {
    let own = engine.path.parent().unwrap().join("resources/profiles");
    if own.join("BBL.json").is_file() {
        return own;
    }
    slicer::opc::import_catalog(&own, scratch, "engine", "fit", &["BBL"]).expect("профілі з .opc");
    scratch.join("engine/fit")
}

#[test]
#[ignore = "потрібен справжній рушій: SLICENV_REGRESSION_ENGINES; див. заголовок модуля"]
fn a_model_shrunk_as_advised_always_slices() {
    let engines = std::env::var("SLICENV_REGRESSION_ENGINES").expect("немає SLICENV_REGRESSION_ENGINES");
    let shard = std::env::var("SLICENV_FIT_SHARD").unwrap_or_else(|_| "0/1".into());
    let (part, parts): (usize, usize) = shard.split_once('/').map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap())).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (mut failed, mut sliced) = (Vec::new(), 0);
    for item in engines.split(';').filter(|s| !s.is_empty()) {
        let (family, path) = item.split_once('=').expect("kind=path");
        let (kind, root) = match family {
            "orca" => (EngineKind::Orca, "ORCA_PROFILE_ROOT"),
            _ => (EngineKind::Bambu, "SLICENV_PROFILE_ROOT"),
        };
        let engine = Engine { kind, path: path.into() };
        // SAFETY: єдиний тест у цьому бінарнику.
        unsafe { std::env::set_var(root, profiles(&engine, scratch.path())) };
        let store = PresetStore::open_for_engine(&engine).unwrap();
        let newer = engine.probe().unwrap().supports_flag("--allow-newer-file");
        for case in cases().into_iter().enumerate().filter(|(i, _)| i % parts == part % parts).map(|(_, c)| c) {
            let label = format!("{family} · {} · {} · {:?} · {:?}", case.machine, case.process, case.size, case.set);
            let selection = Selection {
                process: case.process.into(),
                ..store.defaults_for_machine(case.machine).unwrap()
            };
            let mut overrides = Overrides::default();
            overrides.process.extend(case.set.iter().map(|(k, v)| ((*k).to_owned(), (*v).into())));
            let volume = mcp::plate_fit::build_volume(&store, &selection, &overrides).unwrap();

            let mut project = Project::default();
            project.add_plate("").unwrap();
            let middle = [(volume.lo[0] + volume.hi[0]) / 2.0, (volume.lo[1] + volume.hi[1]) / 2.0];
            let key = project
                .add_mesh_object("ваза", case.primitive.mesh(), 1, middle, volume.lo, volume.hi)
                .unwrap();
            let now = project.instance_bounds(key).unwrap().unwrap().size();
            project.scale(key, DVec3::from(case.size) / now).unwrap();
            project.drop_to_bed(key).unwrap();
            assert!(matches!(project.fit(key, &volume).unwrap(), Some(Fit::TooBig(_))), "{label}");
            // `scale_percent` відносний до сітки, а розтяг різний по осях: рахуємо від заданого розміру.
            let before = project::scale_percent(project.instance(key).unwrap());
            let percent = project.shrink_to_fit(key, &volume, 6.0).unwrap() / before * 100.0;
            assert_eq!(project.fit(key, &volume).unwrap(), Some(Fit::Inside), "{label}");

            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("m.3mf");
            project.save_3mf(&input).unwrap();
            let request = SliceRequest { input, plate: 1, allow_newer_file: newer, selection, overrides };
            match slicer::slice_with_engine(&engine, &store, &request) {
                Ok(_) => {
                    eprintln!("{label}: {percent:.1} % — нарізано");
                    sliced += 1;
                }
                Err(err) => {
                    eprintln!("{label}: {percent:.1} % — ВІДМОВА {err:#}");
                    failed.push(label);
                }
            }
        }
    }
    assert!(failed.is_empty() && sliced > 0, "нарізано {sliced}, відмови: {failed:#?}");
}
