//! Номер деталі однаковий у мітках G-code, `slice_info.config` і `pick_N.png` на справжніх
//! рушіях — і вказує на ту деталь, що стоїть на цьому місці в проєкті.
//!
//! Рушії — `SLICENV_REGRESSION_ENGINES="bambu=/шлях/AppRun;orca=/шлях/AppRun"`, інакше керовані
//! Slicenv зі справжнього HOME (лише запуск). Запуск — `-- --ignored`; без рушія тест падає. Картинку
//! OrcaSlicer малює лише за наявності дисплея (Wayland чи X11), Bambu Studio — лише з `libOSMesa`;
//! без неї картинку номерів додає Slicenv, і перевіряється вона.
#![cfg(target_os = "linux")]

use project::{IndexedMesh, InstanceRef, LayerRange, Primitive, Project, VolumeKind};
use slicer::{Engine, EngineKind, Kind, Overrides, PresetStore, Selection, SliceOutput, SliceRequest, object_ids};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

const LO: [f64; 2] = [0.0; 2];
const HI: [f64; 2] = [256.0; 2];
const MACHINE: &str = "Bambu Lab A1 0.4 nozzle";
const PROCESS: &str = "0.20mm Standard @BBL A1";
const FILAMENT: &str = "Bambu PLA Basic @BBL A1";

fn engines(home: &Path) -> Vec<Engine> {
    let kind = |family: &str| if family == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
    if let Ok(list) = std::env::var("SLICENV_REGRESSION_ENGINES") {
        let items = list.split(';').filter_map(|item| item.split_once('='));
        return items.map(|(family, path)| Engine { kind: kind(family), path: path.into() }).collect();
    }
    let mut out = Vec::new();
    for family in ["bambu", "orca"] {
        let dir = home.join(".local/share/slicenv/engines").join(family);
        // Лише найновіша версія: старіші не дають нічого нового, а нарізок тут багато.
        let newest = fs::read_dir(dir).into_iter().flatten().flatten().map(|v| v.path().join("AppRun"));
        if let Some(path) = newest.filter(|p| p.is_file() && !p.to_string_lossy().contains("-alpha") && !p.to_string_lossy().contains("-beta")).max() {
            out.push(Engine { kind: kind(family), path });
        }
    }
    out
}

fn put(p: &mut Project, key: InstanceRef, plate: u32, [x, y]: [f64; 2]) {
    let copy = p.duplicate_instance(key).unwrap();
    let copy = p.instance_mut(copy).unwrap();
    copy.plate = Some(plate);
    (copy.transform.translation.x, copy.transform.translation.y) = (x, y);
    p.sync_plates();
}

/// Три копії; далі від краю столу, де освітлення рушія псує кольори найдужче.
fn three() -> Project {
    let mut p = Project::default();
    p.add_plate("1").unwrap();
    let cube = p.add_mesh_object("Куб", Primitive::Cube.mesh(), 1, [60., 60.], LO, HI).unwrap();
    put(&mut p, cube, 1, [110., 60.]);
    put(&mut p, cube, 1, [60., 200.]);
    p
}

/// Дві різні деталі з копіями; сфера — похилі грані. Друга пластина — теж із копіями.
fn mixed() -> Project {
    let mut p = three();
    let cube = p.plates[0].objects[0];
    let ball = p.add_mesh_object("Сфера", Primitive::Sphere.mesh(), 1, [160., 160.], LO, HI).unwrap();
    put(&mut p, ball, 1, [200., 100.]);
    put(&mut p, ball, 1, [200., 210.]);
    p.add_plate("2").unwrap();
    put(&mut p, cube, 2, [60., 60.]);
    put(&mut p, cube, 2, [120., 200.]);
    put(&mut p, ball, 2, [180., 90.]);
    p
}

/// Проєкт Slicenv, збережений із вибраними профілями.
fn own_for(mut p: Project, store: &PresetStore, machine: &str, process: &str) -> Project {
    for (kind, id, name) in [
        (Kind::Machine, "printer_settings_id", machine),
        (Kind::Process, "print_settings_id", process),
        (Kind::Filament, "filament_settings_id", FILAMENT),
    ] {
        p.config.extend(store.flatten(kind, name).unwrap());
        let name = serde_json::json!(name);
        p.config.insert(id.into(), if kind == Kind::Filament { serde_json::json!([name]) } else { name });
    }
    p
}

/// Файл Bambu Studio з повними налаштуваннями; без цієї позначки рушії читають проєкт інакше.
fn from_studio(p: Project, store: &PresetStore) -> Project {
    let mut p = own_for(p, store, MACHINE, PROCESS);
    p.metadata.insert("Application".into(), "BambuStudio-01.10.00.00".into());
    p
}

/// Усе, що людина може задати об’єкту: налаштування, модифікатор, діапазон, фарбування, змінна
/// висота шару, вушка країв. Копії мають друкуватися так само, як оригінал.
fn tuned() -> Project {
    let mut p = three();
    let first = p.plates[0].objects[0];
    p.objects[0].config.insert("wall_loops".into(), "3".into());
    let part = p.add_primitive_volume(first, VolumeKind::Modifier, "м", IndexedMesh::cylinder(4.0, 10.0, 16)).unwrap();
    p.objects[0].volumes[part].config.insert("sparse_infill_density".into(), "60%".into());
    // Шов: примусово на двох гранях.
    let paint = &mut Arc::make_mut(&mut p.objects[0].volumes[0].mesh).triangle_attributes;
    for face in [4, 5] {
        paint.insert(face, [("paint_seam".to_owned(), "4".to_owned())].into());
    }
    p.objects[0].config.insert("brim_type".into(), "brim_ears".into());
    let add = |p: &mut Project, name: &str, text: &str| p.archive.insert(name.into(), Arc::from(text.as_bytes()));
    add(&mut p, "Metadata/layer_heights_profile.txt", "object_id=1|0;0.2;0.2;0.2;8;0.2;10;0.12;20;0.12\n");
    add(&mut p, "Metadata/brim_ear_points.txt", "brim_points_format_version=0\nobject_id=1|10 10 -10 6 -10 -10 -10 6\n");
    p
}

/// Діапазон висот; змінної висоти шару з ним разом не буває.
fn ranged() -> Project {
    let mut p = three();
    p.archive.insert("Metadata/layer_config_ranges.xml".into(), Arc::from(b"<objects/>".as_slice()));
    let config = [("wall_loops", "5"), ("layer_height", "0.16")];
    let range = LayerRange {
        source_object_id: p.objects[0].id,
        min_z: 5.0,
        max_z: 12.0,
        config: config.map(|(k, v)| (k.to_owned(), v.to_owned())).into(),
        ..Default::default()
    };
    p.set_layer_ranges(p.objects[0].id, vec![range]).unwrap();
    p
}

fn entry(package: &Path, name: &str) -> String {
    let mut text = String::new();
    let mut zip = zip::ZipArchive::new(fs::File::open(package).unwrap()).unwrap();
    zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
    text
}

/// Де насправді друкується деталь із цим номером — середина екструзії — і скільки на неї пішло.
fn printed(gcode: &str) -> BTreeMap<u32, ([f64; 2], f64)> {
    let mut bounds: BTreeMap<u32, ([f64; 4], f64)> = BTreeMap::new();
    let (mut id, mut at, mut brim) = (None, [f64::NAN; 2], false);
    for line in gcode.lines() {
        if let Some(n) = line.strip_prefix("; start printing object, unique label id: ") {
            id = Some(n.trim().parse().unwrap());
        } else if line.starts_with("; stop printing object") {
            id = None;
        } else if let Some(kind) = line.strip_prefix("; FEATURE: ") {
            // Кайма різна: спільна для сусідніх копій.
            brim = kind == "Brim";
        } else if ["G1 ", "G2 ", "G3 "].iter().any(|g| line.starts_with(g)) {
            let word = |c: char| line.split(' ').find_map(|w| w.strip_prefix(c)?.parse::<f64>().ok());
            at = [word('X').unwrap_or(at[0]), word('Y').unwrap_or(at[1])];
            if let (Some(id), Some(e)) = (id, word('E').filter(|e| *e > 0.0))
                && !brim
                && (word('X').is_some() || word('Y').is_some())
            {
                let (b, used) = bounds.entry(id).or_insert(([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], 0.0));
                *b = [b[0].min(at[0]), b[1].min(at[1]), b[2].max(at[0]), b[3].max(at[1])];
                *used += e;
            }
        }
    }
    bounds.into_iter().map(|(id, (b, used))| (id, ([(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0], used))).collect()
}

/// Стіл, повний копій: принтер розрізняє щонайбільше 64 деталі.
fn many(count: usize) -> Project {
    let mut p = Project::default();
    p.add_plate("1").unwrap();
    let at = |i: usize| [30.0 + (i % 9) as f64 * 22.0, 30.0 + (i / 9) as f64 * 22.0];
    let disc = p.add_mesh_object("Диск", IndexedMesh::cylinder(6.0, 1.0, 24), 1, at(0), LO, HI).unwrap();
    for i in 1..count {
        put(&mut p, disc, 1, at(i));
    }
    p
}

struct Bench<'a> {
    label: String,
    engine: &'a Engine,
    store: PresetStore,
    work: PathBuf,
    newer: bool,
}

impl Bench<'_> {
    fn slice(&self, case: &str, p: &Project, plate: u32, process: &[(&str, &str)]) -> (SliceOutput, String) {
        let input = self.work.join(format!("{case}.3mf"));
        let selection = Selection {
            machine: MACHINE.into(),
            process: PROCESS.into(),
            filament: FILAMENT.into(),
            bed_type: "Textured PEI Plate".into(),
        };
        let process = process.iter().map(|(k, v)| ((*k).to_owned(), serde_json::json!(v))).collect();
        let overrides = Overrides { process, ..Default::default() };
        p.save_3mf_for_engine(&input).unwrap();
        let volume = mcp::plate_fit::build_volume(&self.store, &selection, &overrides);
        let request = SliceRequest { input, plate, allow_newer_file: self.newer, selection, overrides };
        let out = slicer::slice_with_engine(self.engine, &self.store, &request)
            .unwrap_or_else(|e| panic!("{} {case}: {e:#}", self.label));
        let gcode = entry(&out.gcode_3mf, &format!("Metadata/plate_{plate}.gcode"));
        let before = object_ids::skippable_ids(&out.gcode_3mf, plate).unwrap();
        let started = std::time::Instant::now();
        mcp::part_ids::attach(&out, p, plate, volume.as_ref());
        let spent = started.elapsed();
        assert_eq!(entry(&out.gcode_3mf, &format!("Metadata/plate_{plate}.gcode")), gcode, "{} {case}", self.label);
        eprintln!(
            "{} {case}: {:.0} с друку, {:.2} г, нарізка {:.1} с, номери {:.0} мс; придатні {} → {}",
            self.label,
            out.print_time.as_secs_f64(),
            out.filament_grams,
            out.elapsed.as_secs_f64(),
            spent.as_secs_f64() * 1000.0,
            before.len(),
            object_ids::skippable_ids(&out.gcode_3mf, plate).unwrap().len(),
        );
        (out, gcode)
    }

    /// Один номер у трьох місцях, і він тієї деталі, що стоїть тут у проєкті. Копії одного
    /// об’єкта друкуються однаково.
    fn check(&self, case: &str, p: &Project, plate: u32, (out, gcode): &(SliceOutput, String)) {
        let label = format!("{} {case}", self.label);
        let printed = printed(gcode);
        let numbers: BTreeSet<u32> = printed.keys().copied().collect();
        let head = gcode.lines().find_map(|l| l.strip_prefix("; model label id: ")).unwrap();
        assert_eq!(head.split(',').map(|v| v.parse().unwrap()).collect::<BTreeSet<u32>>(), numbers, "{label}");
        assert_eq!(object_ids::labelled_ids(&out.gcode_3mf, plate).unwrap(), numbers, "{label}: список");
        let pick = object_ids::read_pick(&out.gcode_3mf, plate).ok();
        assert_eq!(pick.is_none(), slicer::is_slicenv_package(&out.gcode_3mf), "{label}: картинка");
        if pick.is_some() {
            assert_eq!(object_ids::skippable_ids(&out.gcode_3mf, plate).unwrap(), numbers, "{label}: картинка");
        }
        let mut found = BTreeSet::new();
        let mut used: BTreeMap<u32, Vec<f64>> = BTreeMap::new();
        for key in p.printable_copies(plate) {
            let at = p.instance(key).unwrap().transform.translation;
            let near = |([x, y], _): &([f64; 2], f64)| (x - at.x).abs() < 0.6 && (y - at.y).abs() < 0.6;
            let (id, (_, e)) = printed.iter().find(|(_, v)| near(v)).unwrap_or_else(|| panic!("{label}: у {at} нічого: {printed:?}"));
            found.insert(*id);
            used.entry(key.object).or_default().push(*e);
            if let Some(pick) = &pick {
                assert_eq!(pick[(512 - (at.y * 2.0) as usize) * 512 + (at.x * 2.0) as usize], *id, "{label}: піксель деталі");
            }
        }
        assert_eq!(found, numbers, "{label}");
        for (object, used) in used {
            let (least, most) = used.iter().fold((f64::MAX, 0.0_f64), |(a, b), e| (a.min(*e), b.max(*e)));
            assert!(most / least < 1.02, "{label}: копії об’єкта {object} друкуються по-різному: {used:?}");
        }
    }

    /// Номерам вірити не можна: файл рушія лишився як був.
    fn refused(&self, case: &str, (out, _): &(SliceOutput, String)) {
        assert!(object_ids::skippable_ids(&out.gcode_3mf, 1).unwrap().is_empty(), "{} {case}", self.label);
    }
}

#[test]
#[ignore = "потрібен справжній рушій: SLICENV_REGRESSION_ENGINES або керований; див. заголовок модуля"]
fn ids_agree_in_gcode_list_and_picture() {
    let engines = engines(&PathBuf::from(std::env::var_os("HOME").unwrap_or_default()));
    let scratch = tempfile::tempdir().unwrap();
    // Сокет Wayland лежить у справжньому XDG_RUNTIME_DIR; без нього OrcaSlicer не малює картинок.
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_default();
    fs::create_dir_all(scratch.path().join("run")).unwrap();
    fs::set_permissions(scratch.path().join("run"), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        if let Some(socket) = std::env::var_os("WAYLAND_DISPLAY") {
            std::env::set_var("WAYLAND_DISPLAY", runtime.join(socket));
        }
        for (name, dir) in [
            ("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"), ("XDG_RUNTIME_DIR", "run"),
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
        let mut root = fs::canonicalize(&engine.path).unwrap().parent().unwrap().join("resources/profiles");
        if !root.join("BBL.json").is_file() {
            if slicer::opc::import_catalog(&root, &work, "engine", &version, &["BBL"]).is_err() {
                eprintln!("{label}: немає профілів, пропущено");
                continue;
            }
            root = work.join("engine").join(&version);
        }
        let Ok(info) = engine.probe() else {
            eprintln!("{label}: рушій не відповідає, пропущено");
            continue;
        };
        let store = PresetStore::open_with_own_root(&root, &work.join("own")).unwrap();
        let newer = info.supports_flag("--allow-newer-file");
        let bench = Bench { label: label.clone(), engine, store, work, newer };

        let reopen = |p: &Project| {
            let path = bench.work.join("opened.3mf");
            p.save_3mf(&path).unwrap();
            Project::load(&path).unwrap()
        };
        for (case, project, plate) in [
            ("три копії", three(), 1),
            ("різні деталі", mixed(), 1),
            ("друга пластина", mixed(), 2),
            ("64 деталі", many(64), 1),
            ("налаштування", reopen(&from_studio(tuned(), &bench.store)), 1),
            ("діапазон", reopen(&from_studio(ranged(), &bench.store)), 1),
            ("власний проєкт", reopen(&tuned()), 1),
            ("власний діапазон", reopen(&ranged()), 1),
            // Проєкт зберегли з одним принтером, а ріжуть для іншого.
            ("інший принтер", reopen(&own_for(tuned(), &bench.store, "Bambu Lab P1S 0.4 nozzle", "0.20mm Standard @BBL X1C")), 1),
        ] {
            let sliced = bench.slice(case, &project, plate, &[]);
            assert_eq!(sliced.0.compatibility_note, None, "{label} {case}");
            bench.check(case, &project, plate, &sliced);
        }

        // Друк по об’єктах: копії одного об’єкта так близько Bambu Studio друкує пошарово, а
        // OrcaSlicer відмовляє, тож там вони далі одна від одної.
        let mut low = Project::default();
        low.add_plate("1").unwrap();
        let disc = low.add_mesh_object("Диск", IndexedMesh::cylinder(8.0, 5.0, 48), 1, [40., 40.], LO, HI).unwrap();
        put(&mut low, disc, 1, [if engine.kind == EngineKind::Orca { 130. } else { 80. }, 40.]);
        let low = reopen(&from_studio(low, &bench.store));
        let sliced = bench.slice("по об’єктах", &low, 1, &[("print_sequence", "by object")]);
        bench.check("по об’єктах", &low, 1, &sliced);

        // Понад 64 деталі принтер не розрізняє; над однією деталлю інша — чия стінка, не видно.
        bench.refused("65 деталей", &bench.slice("65 деталей", &many(65), 1, &[]));
        let mut stacked = three();
        let on_top = stacked.plates[0].objects[1];
        let on_top = &mut stacked.instance_mut(on_top).unwrap().transform.translation;
        (on_top.x, on_top.y) = (66., 66.);
        bench.refused("перекриті", &bench.slice("перекриті", &stacked, 1, &[]));

        // Сумісний режим: архів і список деталей складає Slicenv.
        let memory = slicer::cache_dir().join("engine-compat.json");
        fs::create_dir_all(memory.parent().unwrap()).unwrap();
        let entry = serde_json::json!({ info.identity.as_str(): {"stage": "gcode_only"} });
        fs::write(&memory, entry.to_string()).unwrap();
        let project = mixed();
        let out = bench.slice("сумісний режим", &project, 1, &[]);
        assert!(slicer::is_slicenv_package(&out.0.gcode_3mf), "{label}");
        // Картинку малює застосунок (`workspace::pick_image`).
        bench.check("сумісний режим", &project, 1, &out);
        let list = self::entry(&out.0.gcode_3mf, "Metadata/slice_info.config");
        assert_eq!(list.matches("name=\"Куб\"").count(), 3, "{label}: {list}");
        assert_eq!(list.matches("name=\"Сфера\"").count(), 3, "{label}: {list}");
        // Одна деталь: рушій міток не ставить, тож і пропуску файл не обіцяє.
        let mut one = three();
        let extra: Vec<_> = one.plates[0].objects[1..].to_vec();
        one.delete_instances(&extra).unwrap();
        let out = bench.slice("одна деталь", &one, 1, &[]);
        let ids = object_ids::labelled_ids(&out.0.gcode_3mf, 1).unwrap();
        assert!(ids.is_empty(), "{label}: {ids:?}");
        fs::remove_file(&memory).unwrap();
        checked += 1;
    }
    // Заданий рушій, якого не перевірено, — помилка, а не пропуск.
    let explicit = std::env::var_os("SLICENV_REGRESSION_enginesINES").is_some();
    assert!(checked > 0 && (!explicit || checked == engines.len()), "перевірено рушіїв: {checked} з {}", engines.len());
}
