//! Місце для доданих моделей, перетини й завеликі об’єкти.
use std::sync::LazyLock;

use project::{
    ArrangeOptions, ArrangePreset, BuildVolume, DVec3, Fit, IndexedMesh, InstanceRef, Layers, NothingToPrint, Primitive, Project, VolumeKind,
    fitting_percent,
};

const BED: ([f64; 2], [f64; 2]) = ([0.0; 2], [256.0; 2]);
static VOLUME: LazyLock<BuildVolume> = LazyLock::new(volume);

fn volume() -> BuildVolume {
    BuildVolume { lo: BED.0, hi: BED.1, height: Some(256.0), ..Default::default() }
}

fn cuboid(x: f64, y: f64, z: f64) -> IndexedMesh {
    let mut mesh = IndexedMesh::default();
    for i in 0..8 {
        let pick = |bit: usize, v: f64| if i >> bit & 1 == 1 { v } else { 0.0 };
        mesh.positions.push([pick(0, x), pick(1, y), pick(2, z)]);
    }
    mesh.triangles = vec![
        [0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4],
        [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5],
    ];
    mesh
}

fn project() -> Project {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    p
}

fn add(p: &mut Project, name: &str, size: [f64; 3], at: [f64; 2]) -> InstanceRef {
    p.add_mesh_object(name, cuboid(size[0], size[1], size[2]), 1, at, BED.0, BED.1).unwrap()
}

fn min(p: &Project, key: InstanceRef) -> DVec3 {
    p.instance_bounds(key).unwrap().unwrap().min
}

fn inside(p: &Project, key: InstanceRef) -> bool {
    VOLUME.fit(p.instance_bounds(key).unwrap().unwrap()) == Fit::Inside
}

#[test]
fn an_added_model_moves_to_free_space_and_the_rest_stays() {
    let mut p = project();
    let stand = add(&mut p, "підставка", [80.0, 70.0, 75.0], [128.0; 2]);
    let before = p.instance(stand).unwrap().clone();
    // Брелок з’являється в центрі столу — всередині підставки.
    let tag = add(&mut p, "брелок", [40.0, 20.0, 3.0], [128.0; 2]);
    assert_eq!(p.overlapping_instances(1).unwrap(), [(stand, tag)]);
    assert!(p.place_beside(&[vec![tag]], 1, BED, 5.0, &[], Default::default()).unwrap());
    assert_eq!(p.instance(stand).unwrap(), &before);
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    assert!(inside(&p, tag));
    let (a, b) = (p.instance_bounds(stand).unwrap().unwrap(), p.instance_bounds(tag).unwrap().unwrap());
    let gap = (b.min - a.max).max(a.min - b.max);
    assert!(gap.x.max(gap.y) >= 5.0, "{gap}");
    // Найближче місце, а не кут столу.
    assert!(gap.x.max(gap.y) < 7.0, "{gap}");
}

#[test]
fn a_free_place_is_kept_exactly() {
    let mut p = project();
    add(&mut p, "a", [20.0; 3], [40.0; 2]);
    let key = add(&mut p, "b", [20.0; 3], [120.3, 99.7]);
    let before = p.instance(key).unwrap().clone();
    assert!(p.place_beside(&[vec![key]], 1, BED, 5.0, &[], Default::default()).unwrap());
    assert_eq!(p.instance(key).unwrap(), &before);
}

#[test]
fn several_models_from_one_point_do_not_pile_up_and_a_group_keeps_its_layout() {
    let mut p = project();
    let a = add(&mut p, "a", [50.0; 3], [128.0; 2]);
    let lid = add(&mut p, "кришка", [30.0, 30.0, 5.0], [110.0, 128.0]);
    let pin = add(&mut p, "штифт", [5.0, 5.0, 9.0], [150.0, 128.0]);
    let single = add(&mut p, "b", [50.0; 3], [128.0; 2]);
    let apart = min(&p, pin) - min(&p, lid);
    assert!(p.place_beside(&[vec![lid, pin], vec![single]], 1, BED, 5.0, &[], Default::default()).unwrap());
    assert!((min(&p, pin) - min(&p, lid) - apart).length() < 1e-9);
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    assert!([a, lid, pin, single].iter().all(|k| inside(&p, *k)));
}

#[test]
fn without_room_the_model_waits_beside_the_bed_and_clear_of_the_neighbour_plate() {
    let mut p = project();
    let big = add(&mut p, "плита", [250.0, 250.0, 5.0], [128.0; 2]);
    let before = p.instance(big).unwrap().clone();
    let next_plate = ([307.2, 0.0], [563.2, 256.0]);
    let (a, b) = (add(&mut p, "a", [40.0; 3], [128.0; 2]), add(&mut p, "b", [40.0; 3], [128.0; 2]));
    assert!(!p.place_beside(&[vec![a], vec![b]], 1, BED, 5.0, &[next_plate], Default::default()).unwrap());
    assert_eq!(p.instance(big).unwrap(), &before);
    for key in [a, b] {
        assert_eq!(p.instance(key).unwrap().plate, Some(1));
        let bounds = p.instance_bounds(key).unwrap().unwrap();
        assert_eq!(VOLUME.fit(bounds), Fit::Outside);
        let clear = |(lo, hi): ([f64; 2], [f64; 2])| {
            (0..2).any(|i| bounds.min[i] >= hi[i] || bounds.max[i] <= lo[i])
        };
        assert!(clear(BED) && clear(next_plate), "{bounds:?}");
    }
    assert!(p.overlapping_instances(1).unwrap().is_empty());
}

#[test]
fn a_locked_plate_takes_nothing() {
    let mut p = project();
    let key = add(&mut p, "a", [10.0; 3], [128.0; 2]);
    p.set_plate_locked(1, true).unwrap();
    let before = p.clone();
    assert!(p.place_beside(&[vec![key]], 1, BED, 5.0, &[], Default::default()).is_err());
    assert_eq!(p, before);
}

#[test]
fn overlaps_mean_shared_volume_not_touching_or_standing_under() {
    let mut p = project();
    let a = add(&mut p, "a", [20.0; 3], [50.0, 50.0]);
    // Дотик гранями.
    add(&mut p, "дотик", [20.0; 3], [70.0, 50.0]);
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    // Прошивка на міліметр.
    let c = add(&mut p, "c", [20.0; 3], [50.0, 69.0]);
    assert_eq!(p.overlapping_instances(1).unwrap(), [(a, c)]);
    p.set_printable(c, false).unwrap();
    assert!(p.overlapping_instances(1).unwrap().is_empty(), "не друкується — не заважає");
    // Стоїть під піднятою плитою: проєкції збігаються, тіла — ні.
    let plate = add(&mut p, "полиця", [60.0, 60.0, 4.0], [180.0, 180.0]);
    p.translate(plate, DVec3::new(0.0, 0.0, 40.0)).unwrap();
    let under = add(&mut p, "під нею", [20.0; 3], [180.0, 180.0]);
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    p.translate(under, DVec3::new(0.0, 0.0, 30.0)).unwrap();
    assert_eq!(p.overlapping_instances(1).unwrap(), [(plate, under)]);
}

#[test]
fn a_peg_in_a_real_hole_and_parts_of_one_object_are_fine() {
    let mut p = project();
    let block = add(&mut p, "блок", [40.0, 40.0, 20.0], [128.0; 2]);
    let peg = add(&mut p, "штифт", [10.0, 10.0, 25.0], [128.0; 2]);
    assert_eq!(p.overlapping_instances(1).unwrap(), [(block, peg)]);
    p.add_primitive_volume(block, VolumeKind::NegativeVolume, "отвір", cuboid(12.0, 12.0, 60.0)).unwrap();
    assert!(p.overlapping_instances(1).unwrap().is_empty(), "штифт стоїть у вирізаному отворі");
    // Деталь усередині деталі того самого об’єкта — задум автора.
    let mut p = project();
    let key = add(&mut p, "збірка", [40.0; 3], [128.0; 2]);
    p.add_primitive_volume(key, VolumeKind::Part, "вставка", cuboid(10.0, 10.0, 10.0)).unwrap();
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    // А дві копії в одному місці — перетин.
    p.duplicate_instance(key).unwrap();
    assert_eq!(p.overlapping_instances(1).unwrap().len(), 1);
}

#[test]
fn curved_and_rotated_bodies_are_compared_by_shape_not_by_box() {
    let mut p = project();
    let mesh = Primitive::Cylinder.mesh();
    let size = mesh.bounds().unwrap().size();
    let a = p.add_mesh_object("a", mesh.clone(), 1, [100.0; 2], BED.0, BED.1).unwrap();
    // По діагоналі рамки перетинаються, а круги — ні.
    let near = size.x * 0.75;
    let b = p.add_mesh_object("b", mesh, 1, [100.0 + near; 2], BED.0, BED.1).unwrap();
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    p.translate(b, DVec3::new(-size.x * 0.2, -size.x * 0.2, 0.0)).unwrap();
    assert_eq!(p.overlapping_instances(1).unwrap(), [(a, b)]);
}

#[test]
fn a_model_larger_than_the_bed_names_the_largest_scale_that_fits() {
    let mut p = project();
    assert_eq!(p.nothing_to_print(1, &VOLUME).unwrap(), Some(NothingToPrint::Empty));
    let key = add(&mut p, "плита", [400.0, 300.0, 30.0], [128.0; 2]);
    let Some(NothingToPrint::TooBig { key: found, name, percent }) = p.nothing_to_print(1, &VOLUME).unwrap() else {
        panic!("завелика модель — не порожня пластина");
    };
    assert_eq!((found, name.as_str(), percent), (key, "плита", 64.0));
    // Сама на пластині лишається посеред столу, а не їде за нього.
    assert!(!p.place_beside(&[vec![key]], 1, BED, 5.0, &[], Default::default()).unwrap());
    assert_eq!(p.instance_bounds(key).unwrap().unwrap().center().truncate(), DVec3::splat(128.0).truncate());
    assert_eq!(p.shrink_to_fit(key, &VOLUME, 5.0).unwrap(), 64.0);
    assert!(inside(&p, key));
    assert_eq!(p.nothing_to_print(1, &VOLUME).unwrap(), None);
    // Ще на відсоток більша вже не влізла б.
    p.scale(key, DVec3::splat(65.0 / 64.0)).unwrap();
    assert!(matches!(VOLUME.fit(p.instance_bounds(key).unwrap().unwrap()), Fit::TooBig(_)));
    p.set_printable(key, false).unwrap();
    assert_eq!(p.nothing_to_print(1, &VOLUME).unwrap(), Some(NothingToPrint::AllDisabled));
}

#[test]
fn height_and_current_scale_count_too() {
    let mut p = project();
    let key = add(&mut p, "вежа", [20.0, 20.0, 100.0], [128.0; 2]);
    p.scale(key, DVec3::splat(4.0)).unwrap();
    let bounds = p.instance_bounds(key).unwrap().unwrap();
    let Fit::TooBig(factor) = VOLUME.fit(bounds) else { panic!("400 мм заввишки") };
    assert_eq!(fitting_percent(p.instance(key).unwrap(), factor), 256.0);
    assert_eq!(BuildVolume { height: None, ..volume() }.fit(bounds), Fit::Inside, "без відомої висоти її не перевіряємо");
}

#[test]
fn shrinking_does_not_land_on_a_neighbour() {
    let mut p = project();
    let small = add(&mut p, "куб", [20.0; 3], [128.0; 2]);
    let before = p.instance(small).unwrap().clone();
    let big = add(&mut p, "ваза", [10.0, 10.0, 400.0], [128.0; 2]);
    p.shrink_to_fit(big, &VOLUME, 5.0).unwrap();
    assert_eq!(p.instance(small).unwrap(), &before);
    assert!(p.overlapping_instances(1).unwrap().is_empty());
    assert!(inside(&p, big));
}

/// Велика сцена: пошук перетинів не має бути помітним навіть у debug-збірці.
#[test]
fn a_large_scene_is_checked_quickly() {
    let mut p = project();
    let mesh = Primitive::Sphere.mesh();
    let size = mesh.bounds().unwrap().size().x;
    let step = size * 0.8;
    for i in 0..100 {
        let at = [f64::from(i % 10) * step + 20.0, f64::from(i / 10) * step + 20.0];
        p.add_mesh_object("куля", mesh.clone(), 1, at, [0.0; 2], [1e4; 2]).unwrap();
    }
    let started = std::time::Instant::now();
    assert!(p.overlapping_instances(1).unwrap().len() >= 180);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

fn layered(first: f64, height: f64, raft: f64) -> BuildVolume {
    BuildVolume { layers: Some(Layers { first, height, raft }), ..volume() }
}

fn percent_of(p: &Project, key: InstanceRef, volume: &BuildVolume) -> f64 {
    match p.fit(key, volume).unwrap().unwrap() {
        Fit::TooBig(factor) => fitting_percent(p.instance(key).unwrap(), factor),
        other => panic!("{other:?}"),
    }
}

/// 320 мм × 80 % = рівно 256 мм: з шаром 0,24 чи 0,28 останній шар вищий за принтер, і рушій
/// відмовляє (−104 у Bambu Studio, −51 в OrcaSlicer).
#[test]
fn the_last_layer_must_fit_not_just_the_model() {
    let mut p = project();
    let vase = add(&mut p, "ваза", [30.0, 30.0, 320.0], [128.0; 2]);
    assert_eq!(percent_of(&p, vase, &layered(0.2, 0.2, 0.0)), 80.0);
    for height in [0.08, 0.24, 0.28] {
        assert_eq!(percent_of(&p, vase, &layered(0.2, height, 0.0)), 79.0, "{height}");
    }
    assert_eq!(percent_of(&p, vase, &layered(0.3, 0.2, 0.0)), 79.0);
    assert_eq!(percent_of(&p, vase, &layered(0.2, 0.2, 0.5)), 79.0, "підкладка");
    // Межі виміряно на рушіях: 255,9 мм ще ріжеться, 255,93 і 256 — уже ні.
    let draft = layered(0.2, 0.24, 0.0);
    for (height, fits) in [(255.8, true), (255.9, true), (255.93, false), (256.0, false)] {
        let mut p = project();
        let key = add(&mut p, "вежа", [30.0, 30.0, height], [128.0; 2]);
        assert_eq!(p.fit(key, &draft).unwrap() == Some(Fit::Inside), fits, "{height}");
    }
    // Власна товщина шару об’єкта важливіша за процес.
    let object = p.objects.iter_mut().find(|o| o.id == vase.object).unwrap();
    object.config.insert("layer_height".into(), "0.28".into());
    assert_eq!(percent_of(&p, vase, &layered(0.2, 0.2, 0.0)), 79.0);
}

fn corner_zone() -> BuildVolume {
    let mut volume = volume();
    volume.zones.push([0.0; 2], [18.0, 28.0]);
    volume
}

#[test]
fn an_excluded_corner_limits_the_size_and_the_place() {
    let volume = corner_zone();
    let mut p = project();
    let slab = add(&mut p, "плита", [256.0, 256.0, 4.0], [128.0; 2]);
    // Поруч із кутом лишається 238 мм завширшки.
    assert_eq!(percent_of(&p, slab, &volume), 92.0);
    p.shrink_to_fit(slab, &volume, 6.0).unwrap();
    assert_eq!(p.fit(slab, &volume).unwrap(), Some(Fit::Inside));
    assert!(min(&p, slab).x >= 18.0);

    // Впритул до зони — вже перетин: OrcaSlicer 2.5 таку деталь не ріже. Поруч є місце, коли деталь
    // вужча за 238 мм; рівно 238 — уже завелика, хоч би якою була сітка.
    for (size, x, y, fit) in [
        (100.0, 68.0, 60.0, Fit::Excluded),
        (100.0, 68.001, 60.0, Fit::Inside),
        (237.9, 137.05, 128.0, Fit::Inside),
    ] {
        let mut p = project();
        let key = add(&mut p, "куб", [size, size, 5.0], [x, y]);
        assert_eq!(p.fit(key, &volume).unwrap(), Some(fit), "{size} у {x} {y}");
    }
    let mut p = project();
    let exact = add(&mut p, "плита", [238.0, 256.0, 4.0], [137.0, 128.0]);
    assert!(matches!(p.fit(exact, &volume).unwrap(), Some(Fit::TooBig(f)) if f > 0.999 && f < 1.0));
    p.shrink_to_fit(exact, &volume, 6.0).unwrap();
    assert!(min(&p, exact).x > 18.0001);

    // Круглій вазі кут не заважає: вміщується на всю ширину.
    let mut p = project();
    let vase = p.add_mesh_object("ваза", Primitive::Cylinder.mesh(), 1, [128.0; 2], BED.0, BED.1).unwrap();
    let size = p.instance_bounds(vase).unwrap().unwrap().size();
    p.scale(vase, DVec3::new(256.0, 256.0, 10.0) / size).unwrap();
    p.drop_to_bed(vase).unwrap();
    assert_eq!(p.fit(vase, &volume).unwrap(), Some(Fit::Inside));

    // Стоїть у зоні, але поза нею місце є: допоможе «Розкласти», а не менший масштаб.
    for preset in [ArrangePreset::Dense, ArrangePreset::QuickPrint, ArrangePreset::LessMovement] {
        for size in [40.0, 226.0] {
            let mut p = project();
            let key = add(&mut p, "куб", [size, size, 5.0], [size / 2.0 + 1.0; 2]);
            assert_eq!(p.fit(key, &volume).unwrap(), Some(Fit::Excluded), "{preset:?} {size}");
            p.arrange_in(1, None, &volume, ArrangeOptions::new(preset), true).unwrap();
            assert_eq!(p.fit(key, &volume).unwrap(), Some(Fit::Inside), "{preset:?} {size}");
        }
    }
}

#[test]
fn arranging_a_full_plate_keeps_out_of_the_excluded_corner() {
    let volume = corner_zone();
    for preset in [ArrangePreset::Dense, ArrangePreset::QuickPrint, ArrangePreset::LessMovement] {
        let mut p = project();
        for i in 0..16 {
            add(&mut p, &format!("куб {i}"), [40.0, 40.0, 5.0], [30.0; 2]);
        }
        p.arrange_in(1, None, &volume, ArrangeOptions::new(preset), true).unwrap();
        for plate in p.plates.iter().map(|p| p.index).collect::<Vec<_>>() {
            assert_eq!(p.left_out(plate, &volume).unwrap(), [], "{preset:?}");
        }
    }
}

#[test]
fn a_skirt_and_the_reach_of_one_nozzle_take_room() {
    let mut p = project();
    let slab = add(&mut p, "плита", [320.0, 320.0, 4.0], [128.0; 2]);
    let skirt = BuildVolume { margin: 11.0, ..volume() };
    assert_eq!(percent_of(&p, slab, &skirt), 73.0);
    p.shrink_to_fit(slab, &skirt, 6.0).unwrap();
    assert!(min(&p, slab).x >= 11.0);
    assert_eq!(p.fit(slab, &skirt).unwrap(), Some(Fit::Inside));

    // H2D: стіл 350 мм, кожне сопло дістає 325.
    let h2d = BuildVolume {
        hi: [350.0, 320.0],
        reach: [Some(([0.0; 2], [325.0, 320.0])), Some(([25.0, 0.0], [350.0, 320.0]))],
        ..volume()
    };
    let mut p = project();
    let bar = add(&mut p, "планка", [350.0, 50.0, 4.0], [175.0, 160.0]);
    assert_eq!(percent_of(&p, bar, &h2d), 92.0);
    p.shrink_to_fit(bar, &h2d, 6.0).unwrap();
    assert_eq!(p.fit(bar, &h2d).unwrap(), Some(Fit::Inside));
    // 310 мм посередині не дістає жодне сопло; «Розкласти» зсуває в зону одного.
    let mut p = project();
    let bar = add(&mut p, "планка", [310.0, 50.0, 4.0], [175.0, 160.0]);
    assert_eq!(p.fit(bar, &h2d).unwrap(), Some(Fit::Outside));
    p.arrange_in(1, None, &h2d, ArrangeOptions::new(ArrangePreset::Dense), true).unwrap();
    assert_eq!(p.fit(bar, &h2d).unwrap(), Some(Fit::Inside));
}
