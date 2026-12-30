//! Центр мас, опора й попередження про падіння: аналітичні відповіді та звичайні моделі.
use std::sync::Arc;

use project::{
    Balance, BalanceCache, Brim, DAffine3, DQuat, DVec3, Grip, Handy, IndexedMesh, InstanceRef, Instability, Primitive, Project,
    Unknown, Volume, VolumeKind,
};

const BARE: Grip = Grip { first: 0.2, layer: 0.2, brim: Brim::None, brim_width: 5.0, supports: false, raft: false };

fn boxed(size: [f64; 3], at: [f64; 3]) -> IndexedMesh {
    moved(IndexedMesh::cuboid(DVec3::from(size)), at)
}

fn moved(mut mesh: IndexedMesh, at: [f64; 3]) -> IndexedMesh {
    for p in &mut mesh.positions {
        *p = (DVec3::from(*p) + DVec3::from(at)).to_array();
    }
    mesh
}

/// Кілька оболонок однією сіткою.
fn joined(parts: Vec<IndexedMesh>) -> IndexedMesh {
    let mut out = IndexedMesh::default();
    for part in parts {
        let base = out.positions.len() as u32;
        out.positions.extend(part.positions);
        out.triangles.extend(part.triangles.iter().map(|t| t.map(|i| i + base)));
    }
    out
}

fn add(p: &mut Project, volumes: Vec<(VolumeKind, IndexedMesh)>) -> InstanceRef {
    if p.plates.is_empty() {
        p.add_plate("").unwrap();
    }
    let key = p.add_mesh_object("деталь", volumes[0].1.clone(), 1, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
    let object = p.objects.iter_mut().find(|o| o.id == key.object).unwrap();
    object.volumes = volumes
        .into_iter()
        .map(|(kind, mesh)| Volume { kind, mesh: Arc::new(mesh), ..Default::default() })
        .collect();
    // Координати сітки — від точки (100; 50) столу.
    object.instances[0].transform = DAffine3::from_translation(DVec3::new(100.0, 50.0, 0.0));
    key
}

fn measure(p: &Project, key: InstanceRef) -> Result<Balance, Unknown> {
    (*BalanceCache::default().measure(p, key, &BARE).unwrap()).clone()
}

fn alone(mesh: IndexedMesh) -> Balance {
    let mut p = Project::default();
    let key = add(&mut p, vec![(VolumeKind::Part, mesh)]);
    measure(&p, key).unwrap()
}

fn verdict(mesh: IndexedMesh, grip: &Grip) -> Option<Instability> {
    alone(mesh).judge(grip)
}

#[track_caller]
fn close(a: DVec3, b: [f64; 3], by: f64) {
    assert!((a - DVec3::from(b)).abs().max_element() < by, "{a} ≠ {b:?}");
}

#[test]
fn simple_solids_have_their_textbook_centres() {
    let cube = alone(boxed([20.0; 3], [3.0, -4.0, 0.0]));
    close(cube.center, [3.0, -4.0, 10.0], 1e-9);
    assert!((cube.volume - 8000.0).abs() < 1e-6 && cube.over_support());
    let (lo, hi) = cube.support().iter().fold((glam::DVec2::MAX, glam::DVec2::MIN), |(l, h), p| (l.min(*p), h.max(*p)));
    assert!((lo - glam::DVec2::new(-7.0, -14.0)).length() < 1e-9 && (hi - glam::DVec2::new(13.0, 6.0)).length() < 1e-9);
    // Конус: чверть висоти.
    close(alone(IndexedMesh::cone(10.0, 40.0, 96)).center, [0.0, 0.0, 10.0], 1e-6);
    // Вершиною донизу — три чверті, а опора майже точкова.
    let mut p = Project::default();
    let key = add(&mut p, vec![(VolumeKind::Part, moved(IndexedMesh::cone(10.0, 40.0, 96), [0.0, 0.0, -40.0]))]);
    p.instance_mut(key).unwrap().transform = DAffine3::from_rotation_x(std::f64::consts::PI);
    let tip = measure(&p, key).unwrap();
    close(tip.center, [0.0, 0.0, 30.0], 1e-6);
    assert_eq!(tip.judge(&BARE), Some(Instability::Narrow));
}

#[test]
fn overlaps_count_once_and_holes_count_out() {
    let mut p = Project::default();
    let part = VolumeKind::Part;
    // Дві частини поруч: 1000 мм³ у (0, 0, 5) і 3000 мм³ у (20, 0, 15).
    let apart = add(&mut p, vec![(part, boxed([10.0; 3], [0.0; 3])), (part, boxed([10.0, 10.0, 30.0], [20.0, 0.0, 0.0]))]);
    let b = measure(&p, apart).unwrap();
    close(b.center, [15.0, 0.0, 12.5], 1e-9);
    // Та сама частина двічі — тіло одне; і двома частинами, і двома оболонками однієї сітки.
    let (one, two) = (boxed([20.0; 3], [0.0; 3]), boxed([20.0, 20.0, 40.0], [10.0, 0.0, 0.0]));
    // Об’єднання: 20×20×40 у (10, 0, 20) і половина меншого, 10×20×20 у (−5, 0, 10).
    let expected = [(16000.0 * 10.0 - 4000.0 * 5.0) / 20000.0, 0.0, (16000.0 * 20.0 + 4000.0 * 10.0) / 20000.0];
    let parts = add(&mut p, vec![(part, one.clone()), (part, two.clone())]);
    let shells = add(&mut p, vec![(part, joined(vec![one, two]))]);
    for key in [parts, shells] {
        let b = measure(&p, key).unwrap();
        assert!((b.volume - 20000.0).abs() < 200.0, "{}", b.volume);
        close(b.center, expected, 0.15);
    }
    // Віднімання половини куба; модифікатор тіла не міняє.
    let cut = add(
        &mut p,
        vec![
            (part, boxed([20.0; 3], [0.0; 3])),
            (VolumeKind::NegativeVolume, boxed([20.0, 30.0, 50.0], [10.0, 0.0, -10.0])),
            (VolumeKind::Modifier, boxed([90.0; 3], [40.0, 0.0, 0.0])),
        ],
    );
    let b = measure(&p, cut).unwrap();
    close(b.center, [-5.0, 0.0, 10.0], 0.1);
    let right = b.support().iter().map(|p| p.x).fold(f64::MIN, f64::max);
    assert!(right.abs() < 0.01, "опора теж вирізана: {right}");
}

#[test]
fn mirror_scale_rotation_and_place_follow_the_instance() {
    let shape = || joined(vec![boxed([10.0; 3], [0.0; 3]), boxed([10.0, 10.0, 30.0], [20.0, 0.0, 0.0])]);
    let mut p = Project::default();
    let key = add(&mut p, vec![(VolumeKind::Part, shape())]);
    let sign = p.balance_signature(key, &BARE);
    p.translate(key, DVec3::new(40.0, 7.0, 0.0)).unwrap();
    assert_eq!(p.balance_signature(key, &BARE), sign, "місце на столі нічого не міняє");
    close(measure(&p, key).unwrap().center, [15.0, 0.0, 12.5], 1e-9);
    let mut set = |m: DAffine3| {
        p.instance_mut(key).unwrap().transform = m;
        measure(&p, key).unwrap()
    };
    let mirrored = set(DAffine3::from_scale(DVec3::new(-2.0, 1.0, 3.0)));
    close(mirrored.center, [-30.0, 0.0, 37.5], 1e-9);
    assert!(mirrored.volume > 0.0 && mirrored.support().len() >= 4);
    close(set(DAffine3::from_quat(DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2))).center, [0.0, 15.0, 12.5], 1e-9);
    // Утоплена на 5 мм: те, що під столом, не друкується.
    let sunk = set(DAffine3::from_translation(DVec3::new(0.0, 0.0, -5.0)));
    close(sunk.center, [2500.0 * 20.0 / 3000.0, 0.0, (500.0 * 2.5 + 2500.0 * 12.5) / 3000.0], 1e-9);
    assert_eq!(sunk.height, 25.0);
}

#[test]
fn what_cannot_be_judged_is_said_so() {
    let mut open = IndexedMesh::cuboid(DVec3::splat(20.0));
    open.triangles.pop();
    let mut p = Project::default();
    let holed = add(&mut p, vec![(VolumeKind::Part, open)]);
    assert_eq!(measure(&p, holed), Err(Unknown::Open));
    let air = add(&mut p, vec![(VolumeKind::Part, boxed([20.0; 3], [0.0, 0.0, 1.0]))]);
    assert_eq!(measure(&p, air), Err(Unknown::OffBed));
    let none = add(&mut p, vec![(VolumeKind::Modifier, boxed([20.0; 3], [0.0; 3]))]);
    assert_eq!(measure(&p, none), Err(Unknown::Empty));
    // STL: у кожного трикутника власні вершини, а сітка замкнена.
    let cube = IndexedMesh::cuboid(DVec3::splat(20.0));
    let soup = IndexedMesh {
        positions: cube.triangles.iter().flatten().map(|i| cube.positions[*i as usize]).collect(),
        triangles: (0..cube.triangles.len() as u32).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect(),
        ..Default::default()
    };
    close(alone(soup).center, [0.0, 0.0, 10.0], 1e-9);
    assert!(p.unstable(1, &BARE, &mut BalanceCache::default()).is_empty());
}

/// Стійка 20×20×60 з полицею завдовжки `arm` угорі.
fn gallows(arm: f64) -> IndexedMesh {
    joined(vec![boxed([20.0, 20.0, 60.0], [0.0; 3]), boxed([arm, 20.0, 20.0], [10.0 + arm / 2.0, 0.0, 40.0])])
}

#[test]
fn a_centre_beyond_the_support_tips_unless_something_holds() {
    // Центр у x = 400·A·(10 + A/2)/(24000 + 400·A): для A = 100 — 37,5 мм, край опори — 10 мм.
    let heavy = || gallows(100.0);
    close(alone(heavy()).center, [37.5, 0.0, 42.5], 1e-9);
    assert!(!alone(heavy()).over_support());
    assert_eq!(verdict(heavy(), &BARE), Some(Instability::Tips));
    // Автокайма рушія тут вужча, ніж треба; широка кайма, підтримки й підкладка тримають.
    assert_eq!(verdict(heavy(), &Grip { brim: Brim::Auto, ..BARE }), Some(Instability::Tips));
    let outer = |brim_width| Grip { brim: Brim::Outer, brim_width, ..BARE };
    assert_eq!(verdict(heavy(), &outer(5.0)), Some(Instability::Tips));
    assert_eq!(verdict(heavy(), &outer(40.0)), None);
    for held in [Grip { supports: true, ..BARE }, Grip { raft: true, ..BARE }, Grip { brim: Brim::Other, ..BARE }] {
        assert_eq!(verdict(heavy(), &held), None);
    }
    assert_eq!(verdict(gallows(30.0), &BARE), None, "центр ще над опорою");
    // Суцільна перекинулась би, порожня — ні: заповнення невідоме, тож мовчимо.
    let hollow = joined(vec![boxed([20.0, 20.0, 60.0], [0.0; 3]), boxed([28.0, 28.0, 28.0], [24.0, 0.0, 32.0])]);
    let b = alone(hollow);
    assert!(!b.over_support(), "{:?}", b.center);
    assert_eq!(b.judge(&BARE), None);
}

#[test]
fn ordinary_models_raise_no_alarm() {
    let vase = |foot: f64, belly: f64, height: f64| {
        // Замкнене тіло обертання: ніжка, черевце, горло.
        let n = 64;
        let rings = [(foot, 0.0), (belly, height * 0.4), (foot * 0.7, height * 0.8), (foot, height)];
        let mut m = IndexedMesh::default();
        for (r, z) in rings {
            for i in 0..n {
                let a = std::f64::consts::TAU * f64::from(i) / f64::from(n);
                m.positions.push([r * a.cos(), r * a.sin(), z]);
            }
        }
        m.positions.extend([[0.0; 3], [0.0, 0.0, height]]);
        for i in 0..n {
            let j = (i + 1) % n;
            for ring in 0..3 {
                let (a, b) = (ring * n, (ring + 1) * n);
                m.triangles.extend([[a + i, a + j, b + j], [a + i, b + j, b + i]]);
            }
            m.triangles.extend([[4 * n, j, i], [4 * n + 1, 3 * n + i, 3 * n + j]]);
        }
        m
    };
    let figure = joined(vec![
        IndexedMesh::cylinder(15.0, 4.0, 64),
        moved(IndexedMesh::cylinder(4.0, 40.0, 32), [-6.0, 0.0, 3.0]),
        moved(IndexedMesh::cylinder(4.0, 40.0, 32), [6.0, 0.0, 3.0]),
        moved(IndexedMesh::sphere(14.0, 48, 24), [2.0, 0.0, 40.0]),
    ]);
    let table = joined(
        [[-20.0, -20.0], [20.0, -20.0], [20.0, 20.0], [-20.0, 20.0]]
            .into_iter()
            .map(|[x, y]| moved(IndexedMesh::cylinder(2.5, 50.0, 32), [x, y, 0.0]))
            .chain([boxed([50.0, 50.0, 4.0], [0.0, 0.0, 49.0])])
            .collect(),
    );
    let ordinary = [
        ("куб", Primitive::Cube.mesh()),
        ("циліндр Ø40 × 150", IndexedMesh::cylinder(20.0, 150.0, 96)),
        ("циліндр Ø20 × 100", IndexedMesh::cylinder(10.0, 100.0, 96)),
        ("ваза", vase(30.0, 55.0, 200.0)),
        ("вузька ваза", vase(20.0, 35.0, 120.0)),
        ("фігурка на підставці", figure),
        ("столик на ніжках", table),
        ("Benchy", Handy::Benchy.mesh()),
        ("калібрувальний куб", Handy::CalibrationCube.mesh()),
        ("ступінчаста вежа", Handy::StepTower.mesh()),
        ("тор", Primitive::Torus.mesh()),
        ("конус", Primitive::Cone.mesh()),
        ("диск", Primitive::Disc.mesh()),
        ("стінка 6 мм", boxed([80.0, 6.0, 80.0], [0.0; 3])),
    ];
    for (name, mesh) in ordinary {
        let b = alone(mesh);
        for brim in [Brim::None, Brim::Auto, Brim::Outer] {
            assert_eq!(b.judge(&Grip { brim, ..BARE }), None, "{name}: {b:?}");
        }
    }
}

#[test]
fn a_tall_part_on_a_small_foot_is_told_about() {
    let rod = |r: f64, h: f64| IndexedMesh::cylinder(r, h, 96);
    let narrow = Some(Instability::Narrow);
    assert_eq!(verdict(rod(5.0, 100.0), &BARE), narrow);
    assert_eq!(verdict(rod(7.0, 100.0), &BARE), narrow);
    assert_eq!(verdict(boxed([80.0, 2.0, 80.0], [0.0; 3]), &BARE), narrow, "тонка стінка на ребрі");
    // Кайма 5 мм достатня, а автокайму рушій додає за тим самим правилом.
    assert_eq!(verdict(rod(5.0, 100.0), &Grip { brim: Brim::Outer, ..BARE }), None);
    assert_eq!(verdict(rod(5.0, 100.0), &Grip { brim: Brim::Auto, ..BARE }), None);
    assert_eq!(verdict(rod(5.0, 100.0), &Grip { supports: true, ..BARE }), None);
    assert_eq!(verdict(rod(1.0, 8.0), &BARE), None, "низьку деталь не перекинути");
    // Одна з чотирьох ніжок на десяту міліметра довша: на другому шарі столу торкаються всі.
    let legs = [[-20.0, -20.0, 0.0], [20.0, -20.0, 0.15], [20.0, 20.0, 0.15], [-20.0, 20.0, 0.15]];
    let uneven = joined(
        legs.into_iter()
            .map(|at| moved(IndexedMesh::cylinder(2.5, 50.0, 32), at))
            .chain([boxed([50.0, 50.0, 4.0], [0.0, 0.0, 49.0])])
            .collect(),
    );
    assert_eq!(verdict(uneven, &BARE), None);
}

#[test]
fn objects_keep_their_own_brim_and_supports() {
    let mut p = Project::default();
    let key = add(&mut p, vec![(VolumeKind::Part, IndexedMesh::cylinder(5.0, 100.0, 64))]);
    let check = |p: &Project| p.unstable(1, &BARE, &mut BalanceCache::default());
    assert_eq!(check(&p), [(key, Instability::Narrow)]);
    let object = p.objects.iter_mut().find(|o| o.id == key.object).unwrap();
    object.config.insert("enable_support".into(), "1".into());
    assert_eq!(check(&p), []);
    let object = p.objects.iter_mut().find(|o| o.id == key.object).unwrap();
    object.config.clear();
    object.instances[0].printable = false;
    assert_eq!(check(&p), []);
}

#[test]
fn the_grip_is_read_from_settings_with_engine_defaults() {
    let read = |pairs: &[(&str, &str)]| Grip::read(|key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned()));
    assert_eq!(read(&[("brim_type", "no_brim")]), None, "без висоти шару судити немає з чого");
    let stock = read(&[("layer_height", "0.16")]).unwrap();
    assert_eq!((stock.first, stock.layer, stock.brim, stock.supports, stock.raft), (0.16, 0.16, Brim::Auto, false, false));
    let full = [
        ("layer_height", "0.2"), ("initial_layer_print_height", "0.28"), ("brim_type", "outer_only"), ("brim_width", "7"),
        ("enable_support", "1"), ("raft_layers", "2"),
    ];
    assert_eq!(read(&full), Some(Grip { first: 0.28, layer: 0.2, brim: Brim::Outer, brim_width: 7.0, supports: true, raft: true }));
    assert_eq!(read(&[("layer_height", "0.2"), ("brim_type", "brim_ears")]).unwrap().brim, Brim::Other);
}

/// Час на важкій сітці й сотні копій: `cargo test --release -p project --test balance -- --ignored --nocapture`.
#[test]
#[ignore = "вимірювання"]
fn timing() {
    let mut p = Project::default();
    let key = add(&mut p, vec![(VolumeKind::Part, moved(IndexedMesh::sphere(60.0, 1000, 500), [0.0, 0.0, 0.0]))]);
    let triangles = p.object(key.object).unwrap().volumes[0].mesh.triangles.len();
    for _ in 0..3 {
        let start = std::time::Instant::now();
        let b = measure(&p, key).unwrap();
        println!("{triangles} △: {:.1} мс, центр {}", start.elapsed().as_secs_f64() * 1e3, b.center);
    }
    let copies: Vec<_> = (0..512)
        .map(|i| {
            let mut copy = p.objects[0].instances[0].clone();
            copy.transform.translation.x += f64::from(i);
            copy
        })
        .collect();
    p.objects[0].instances = copies;
    let mut cache = BalanceCache::default();
    for label in ["перший раз", "з кешу"] {
        let start = std::time::Instant::now();
        p.unstable(1, &Grip { brim: Brim::Outer, ..BARE }, &mut cache);
        println!("512 копій, {label}: {:.2} мс", start.elapsed().as_secs_f64() * 1e3);
    }
}

/// Хибні тривоги на справжніх моделях, без кайми й підтримок:
/// `SLICENV_BALANCE_MODELS=<тека з STL і 3MF> cargo test --release -p project --test balance -- --ignored --nocapture real_models`.
#[test]
#[ignore = "потрібні моделі"]
fn real_models() {
    let dir = std::env::var("SLICENV_BALANCE_MODELS").expect("SLICENV_BALANCE_MODELS");
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    let (mut parts, mut open, mut told, mut own) = (0, 0, 0, 0);
    for file in files {
        let loaded = match file.extension().and_then(|e| e.to_str()) {
            Some("3mf") => Project::load_3mf(&file),
            Some("stl") => project::read_model(&file).and_then(|model| {
                let mut p = Project::default();
                p.add_plate("")?;
                p.add_model(model, 1, [128.0; 2], [0.0; 2], [256.0; 2])?;
                Ok(p)
            }),
            _ => continue,
        };
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(p) = loaded else {
            println!("{name}: не прочитано");
            continue;
        };
        let mut cache = BalanceCache::default();
        // Те саме з налаштуваннями, які вибрав автор проєкту.
        let grip = Grip::read(|key| p.config.get(key)?.as_str().map(str::to_owned));
        for object in &p.objects {
            for instance in 0..object.instances.len().min(1) {
                parts += 1;
                let result = cache.measure(&p, InstanceRef { object: object.id, instance }, &BARE).unwrap();
                match &*result {
                    Ok(b) => {
                        let why = b.judge(&BARE);
                        told += usize::from(why.is_some());
                        if let Some(why) = grip.and_then(|g| b.judge(&g.for_object(&object.config))) {
                            own += 1;
                            println!("{name} · {}: з налаштуваннями проєкту {why:?}", object.name);
                        }
                        let c = b.center;
                        let (lo, hi) = b.support().iter().fold((glam::DVec2::MAX, glam::DVec2::MIN), |(l, h), p| (l.min(*p), h.max(*p)));
                        println!("{name} · {}: {why:?} · опора {:.0}–{:.0} × {:.0}–{:.0} · висота {:.0} · центр {:.1} {:.1} {:.1} · над опорою {}", object.name, lo.x, hi.x, lo.y, hi.y, b.height, c.x, c.y, c.z, b.over_support());
                    }
                    Err(why) => {
                        open += usize::from(*why == Unknown::Open);
                        println!("{name} · {}: {why:?}", object.name);
                    }
                }
            }
        }
    }
    println!("деталей {parts}, незамкнених {open}, попереджень {told}, з налаштуваннями проєктів {own}");
}
