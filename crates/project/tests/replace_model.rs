//! Заміна моделі новою версією: 3MF із трьох деталей (скоба, гвинт, п’ятка) з діапазонами висот.
use project::*;
use std::{collections::BTreeMap, path::Path, sync::Arc};

const BED: ([f64; 2], [f64; 2]) = ([0.0; 2], [256.0; 2]);

fn block(x: f64, y: f64, z: f64) -> IndexedMesh {
    let mut mesh = Primitive::Cube.mesh();
    let b = mesh.bounds().unwrap();
    for p in &mut mesh.positions {
        for (a, size) in [x, y, z].into_iter().enumerate() {
            p[a] = (p[a] - b.min[a]) / b.size()[a] * size;
        }
    }
    mesh
}

fn cfg(list: &[(&str, &str)]) -> Config {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

type Detail<'a> = (&'a str, [f64; 3]);
const V1: &[Detail] = &[("скоба", [40., 20., 10.]), ("гвинт", [8., 8., 30.]), ("п’ятка", [12., 12., 4.])];

/// Файл від конструктора: кожна деталь — об’єкт із діапазоном висот на всю висоту.
fn write(path: &Path, details: &[Detail], walls: &str) {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    p.archive.insert("Metadata/layer_config_ranges.xml".into(), Arc::from(b"<objects/>".as_slice()));
    for (i, (name, [x, y, z])) in details.iter().enumerate() {
        let at = [40.0 + 60.0 * i as f64, 60.0];
        let key = p.add_mesh_object(name, block(*x, *y, *z), 1, at, BED.0, BED.1).unwrap();
        p.set_layer_ranges(
            key.object,
            vec![LayerRange { max_z: *z, config: cfg(&[("wall_loops", walls)]), ..Default::default() }],
        )
        .unwrap();
    }
    p.save_3mf(path).unwrap();
}

fn model(details: &[Detail], walls: &str) -> ImportedModel {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v.3mf");
    write(&path, details, walls);
    read_model(&path).unwrap()
}

fn project() -> Project {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    p.add_model(model(V1, "3"), 1, [128.0; 2], BED.0, BED.1).unwrap();
    p
}

fn options() -> ReplaceOptions {
    ReplaceOptions {
        objects: None,
        mapping: BTreeMap::new(),
        plate: None,
        bed: BED,
        arrange: ArrangeOptions { spacing: 5.0, margin: 0.0, ..ArrangeOptions::new(Default::default()) },
        overflow: false,
    }
}

fn id(p: &Project, name: &str) -> u32 {
    p.objects.iter().find(|o| o.name == name).unwrap().id
}

fn key(p: &Project, name: &str) -> InstanceRef {
    InstanceRef { object: id(p, name), instance: 0 }
}

fn bounds(p: &Project, name: &str) -> Bounds {
    p.instance_bounds(key(p, name)).unwrap().unwrap()
}

fn warned(out: &ModelReplacement, text: &str) -> bool {
    out.warnings.iter().any(|w| w.contains(text))
}

fn paint(p: &mut Project, name: &str, attr: &str) {
    let object = id(p, name);
    let volume = &mut p.objects.iter_mut().find(|o| o.id == object).unwrap().volumes[0];
    Arc::make_mut(&mut volume.mesh).triangle_attributes.insert(0, cfg(&[(attr, "4")]));
}

#[test]
fn keeps_placement_settings_and_filament_and_leaves_unchanged_details_alone() {
    let mut p = project();
    let bracket = key(&p, "скоба");
    p.rotate(bracket, DQuat::from_rotation_z(0.5)).unwrap();
    p.scale(bracket, DVec3::splat(1.5)).unwrap();
    p.translate(bracket, DVec3::new(0.0, 60.0, 0.0)).unwrap();
    p.drop_to_bed(bracket).unwrap();
    p.set_object_config(bracket.object, cfg(&[("extruder", "2"), ("wall_loops", "6")])).unwrap();
    p.add_primitive_volume(bracket, VolumeKind::Modifier, "мій", Primitive::Cube.mesh()).unwrap();
    paint(&mut p, "скоба", "paint_supports");
    paint(&mut p, "гвинт", "paint_seam");
    let before = p.clone();

    let mut v2 = V1.to_vec();
    v2[0].1 = [50., 20., 25.];
    let mut new = model(&v2, "3");
    new.objects[0].config = cfg(&[("extruder", "1"), ("wall_loops", "4"), ("brim_type", "no_brim")]);
    let out = p.replace_model(&new, &options()).unwrap();

    assert_eq!(out.replaced.iter().map(|r| r.changed).collect::<Vec<_>>(), [true, false, false]);
    assert!(out.added.is_empty() && out.missing.is_empty());
    let (old, now) = (before.object(bracket.object).unwrap(), p.object(bracket.object).unwrap());
    assert_eq!((&now.config, &now.volumes[1]), (&old.config, &old.volumes[1]));
    assert!(now.instances[0].transform.abs_diff_eq(old.instances[0].transform, 1e-9));
    let (a, b) = (before.instance_bounds(bracket).unwrap().unwrap(), bounds(&p, "скоба"));
    assert!((a.center() - b.center()).truncate().length() < 1e-6);
    assert!(b.min.z.abs() < 1e-9 && (b.size().z - 37.5).abs() < 1e-6);

    // Розбіжності перелічено, діапазони лишилися старі й тепер нижчі за деталь.
    let r = &out.replaced[0];
    let keys: Vec<_> = r.setting_differences.iter().map(|d| (d.key.as_str(), d.project.as_deref())).collect();
    assert_eq!(keys, [("brim_type", None), ("extruder", Some("2")), ("wall_loops", Some("6"))]);
    assert_eq!(r.file_layer_ranges.as_ref().unwrap()[0].max_z, 25.0);
    assert_eq!(p.object_layer_ranges(bracket.object), before.object_layer_ranges(bracket.object));
    assert!(warned(&out, "end at 10.00 mm but the object is now 37.50 mm"), "{:?}", out.warnings);

    // Фарбування: зі зміненої сітки зникло й назване, на незміненій лишилося.
    assert!(now.volumes[0].mesh.triangle_attributes.is_empty());
    assert!(warned(&out, "is lost (supports)") && !warned(&out, "seam"), "{:?}", out.warnings);
    let screw = id(&p, "гвинт");
    assert_eq!(p.object(screw).unwrap().volumes[0].mesh, before.object(screw).unwrap().volumes[0].mesh);
    assert_eq!(bounds(&p, "гвинт"), bounds(&before, "гвинт"));

    // Збережений файл несе нову сітку й діапазони людини.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved.3mf");
    p.save_3mf(&path).unwrap();
    let q = Project::load_3mf(&path).unwrap();
    assert!((bounds(&q, "скоба").size().z - 37.5).abs() < 1e-6);
    assert_eq!(q.object_layer_ranges(id(&q, "скоба")).unwrap()[0].max_z, 10.0);
}

#[test]
fn ranges_of_the_person_are_kept_and_file_ranges_reported() {
    let mut p = project();
    let out = p.replace_model(&model(V1, "5"), &options()).unwrap();
    assert!(out.replaced.iter().all(|r| !r.changed && r.file_layer_ranges.is_some()));
    assert_eq!(p.object_layer_ranges(id(&p, "гвинт")).unwrap()[0].config["wall_loops"], "3");
    let out = p.replace_model(&model(V1, "3"), &options()).unwrap();
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn new_details_are_placed_in_free_space_and_missing_ones_stay() {
    let mut p = project();
    let heel = bounds(&p, "п’ятка");
    let v2 = [V1[0], V1[1], ("ручка", [70., 30., 6.])];
    let out = p.replace_model(&model(&v2, "3"), &options()).unwrap();
    assert_eq!(out.missing, [id(&p, "п’ятка")]);
    assert_eq!(bounds(&p, "п’ятка"), heel);
    assert_eq!(out.added, [key(&p, "ручка")]);
    assert_eq!(p.object_layer_ranges(id(&p, "ручка")).unwrap().len(), 1);
    let new = bounds(&p, "ручка");
    for name in ["скоба", "гвинт", "п’ятка"] {
        let b = bounds(&p, name);
        assert!((0..2).any(|a| new.max[a] <= b.min[a] || b.max[a] <= new.min[a]), "{name}");
    }
    assert!(warned(&out, "renamed"));
    assert_eq!(p.plates[0].objects.len(), 4);
}

#[test]
fn ambiguous_names_need_an_explicit_mapping() {
    let mut p = project();
    let copy = p.duplicate_object(id(&p, "гвинт")).unwrap();
    let screw = id(&p, "гвинт");
    let before = p.clone();
    let mut v2 = V1.to_vec();
    v2[1].1[2] = 35.0;
    let new = model(&v2, "3");
    let err = format!("{:#}", p.replace_model(&new, &options()).unwrap_err());
    assert!(err.contains(&format!("{screw} “гвинт”")) && err.contains(&format!("{copy} “гвинт”")), "{err}");
    assert_eq!(p, before);

    let mapping = |list: &[(&str, &[u32])]| ReplaceOptions {
        mapping: list.iter().map(|(n, ids)| (n.to_string(), ids.to_vec())).collect(),
        ..options()
    };
    let out = p.clone().replace_model(&new, &mapping(&[("гвинт", &[screw])])).unwrap();
    assert!(out.missing.is_empty() && warned(&out, &format!("{copy} “гвинт” was not updated")));
    p.replace_model(&new, &mapping(&[("гвинт", &[screw, copy])])).unwrap();
    for object in [screw, copy] {
        let b = p.instance_bounds(InstanceRef { object, instance: 0 }).unwrap().unwrap();
        assert!((b.size().z - 35.0).abs() < 1e-6);
    }

    // Порожні й однакові назви у файлі: лише за номером.
    let mut p = project();
    let blank = model(&[("", [40., 20., 12.]), ("", [8., 8., 31.])], "3");
    assert!(format!("{:#}", p.replace_model(&blank, &options()).unwrap_err()).contains("#2 “”"));
    let (a, b) = (id(&p, "скоба"), id(&p, "гвинт"));
    let out = p.replace_model(&blank, &mapping(&[("#1", &[a]), ("#2", &[b])])).unwrap();
    assert_eq!(out.missing, [id(&p, "п’ятка")]);
    assert!((bounds(&p, "гвинт").size().z - 31.0).abs() < 1e-6);
    for bad in [&[("#3", &[a][..])][..], &[("нема", &[a])], &[("#1", &[99])], &[("#1", &[a]), ("#2", &[a])], &[("#1", &[])]] {
        assert!(p.replace_model(&blank, &mapping(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn objects_limit_the_replacement_and_single_details_always_match() {
    let mut p = project();
    let mut v2 = V1.to_vec();
    v2[0].1[2] = 11.0;
    v2[1].1[2] = 31.0;
    let only = ReplaceOptions { objects: Some(vec![id(&p, "гвинт")]), ..options() };
    let out = p.replace_model(&model(&v2, "3"), &only).unwrap();
    assert_eq!((out.replaced.len(), out.added.len(), out.missing.len()), (1, 0, 0));
    assert!((bounds(&p, "скоба").size().z - 10.0).abs() < 1e-6);
    assert!(warned(&out, "“скоба” from the file was skipped"));

    let stl = ImportedModel::from_mesh("model".into(), block(8., 8., 40.), None);
    let before = p.clone();
    let err = format!("{:#}", p.replace_model(&stl, &options()).unwrap_err());
    assert!(err.contains("no object in the file matches"), "{err}");
    assert_eq!(p, before);
    p.replace_model(&stl, &only).unwrap();
    assert!((bounds(&p, "гвинт").size().z - 40.0).abs() < 1e-6);
    // Вміст без файлу: старе джерело не має повернути стару сітку.
    assert!(p.object(id(&p, "гвинт")).unwrap().volumes[0].source_file().is_none());
}

#[test]
fn failure_changes_nothing() {
    let mut p = project();
    let before = p.clone();
    // Скоба замінюється, а нова деталь більша за стіл.
    let huge = model(&[("скоба", [45., 20., 10.]), ("плита", [300., 300., 5.])], "3");
    assert!(p.replace_model(&huge, &options()).is_err());
    assert_eq!(p, before);
    p.set_plate_locked(1, true).unwrap();
    let locked = p.clone();
    let err = p.replace_model(&model(&[("скоба", [45., 20., 10.])], "3"), &options()).unwrap_err();
    assert!(err.to_string().contains("is locked"));
    assert_eq!(p, locked);
}

#[test]
fn rotated_detail_is_dropped_and_overlap_is_only_a_warning() {
    let mut p = project();
    let screw = key(&p, "гвинт");
    p.lay_on_normal(screw, DVec3::X).unwrap();
    let heel = bounds(&p, "п’ятка");
    let mut v2 = V1.to_vec();
    v2[1].1 = [14., 14., 130.];
    let out = p.replace_model(&model(&v2, "3"), &options()).unwrap();
    let b = bounds(&p, "гвинт");
    assert!(b.min.z.abs() < 1e-9 && (b.size().z - 14.0).abs() < 1e-6 && (b.size().x - 130.0).abs() < 1e-6);
    assert!(warned(&out, "overlaps"), "{:?}", out.warnings);
    assert_eq!(bounds(&p, "п’ятка"), heel);

    // Рамки перекриваються, а контури — ні: діагональна планка поруч із кубиком.
    let mut p = Project::default();
    p.add_plate("").unwrap();
    let bar = p.add_mesh_object("планка", block(100., 4., 5.), 1, [100.; 2], BED.0, BED.1).unwrap();
    p.rotate(bar, DQuat::from_rotation_z(std::f64::consts::FRAC_PI_4)).unwrap();
    p.add_mesh_object("куб", block(10., 10., 5.), 1, [125., 75.], BED.0, BED.1).unwrap();
    let new = ImportedModel::from_mesh("планка".into(), block(102., 4., 5.), None);
    assert!(p.replace_model(&new, &options()).unwrap().warnings.is_empty());
    let new = ImportedModel::from_mesh("планка".into(), block(400., 4., 5.), None);
    assert!(warned(&p.replace_model(&new, &options()).unwrap(), "sticks out of the bed"));
}

fn assembly(parts: &[(&str, f64, [f64; 3])]) -> ImportedModel {
    let volume = |(name, x, [a, b, c]): &(&str, f64, [f64; 3])| Volume {
        name: name.to_string(),
        mesh: block(*a, *b, *c).into(),
        transform: DAffine3::from_translation(DVec3::new(*x, 0., 0.)),
        ..Default::default()
    };
    let object = Object {
        name: "вузол".into(),
        volumes: parts.iter().map(volume).collect(),
        instances: vec![Instance::default()],
        ..Default::default()
    };
    ImportedModel { name: "вузол".into(), objects: vec![object], layer_ranges: Vec::new() }
}

#[test]
fn parts_of_one_object_keep_the_layout_of_the_new_file() {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    let v1 = assembly(&[("a", 0., [10., 10., 5.]), ("b", 10., [10., 10., 5.])]);
    let key = p.add_model(v1, 1, [100.; 2], BED.0, BED.1).unwrap()[0];
    p.set_volume_config(key.object, 1, cfg(&[("extruder", "2")])).unwrap();
    // «a» довша, «b» відсунуто впритул, додано «c».
    let v2 = assembly(&[("a", 0., [20., 10., 5.]), ("b", 20., [10., 10., 5.]), ("c", 30., [5., 10., 5.])]);
    let out = p.replace_model(&v2, &options()).unwrap();
    assert_eq!(out.replaced[0].added_parts, ["c"]);
    let volumes = p.object(key.object).unwrap().volumes.clone();
    assert_eq!(volumes[1].config["extruder"], "2");
    let x = |i: usize| volumes[i].transform.transform_point3(volumes[i].mesh.bounds().unwrap().min).x;
    assert!((x(1) - x(0) - 20.).abs() < 1e-9 && (x(2) - x(1) - 10.).abs() < 1e-9);

    let out = p.replace_model(&assembly(&[("a", 0., [21., 10., 5.]), ("b", 21., [10., 10., 5.])]), &options()).unwrap();
    assert_eq!(out.replaced[0].missing_parts, ["c"]);
    assert_eq!(p.object(key.object).unwrap().volumes.len(), 3);
    let before = p.clone();
    let err = p.replace_model(&assembly(&[("", 0., [9.; 3]), ("", 9., [9.; 3])]), &options()).unwrap_err();
    assert!(format!("{err:#}").contains("parts cannot be matched"), "{err:#}");
    assert_eq!(p, before);
}

/// Замінює скобу (10 мм) з діапазонами `ranges` новою висотою; результат — після збереження й читання.
fn resize_with_ranges(ranges: &[(f64, f64)], height: f64) -> (Vec<(f64, f64)>, ModelReplacement) {
    let mut p = project();
    let bracket = id(&p, "скоба");
    let ranges = ranges.iter().zip(5..).map(|(&(min_z, max_z), walls)| LayerRange {
        min_z,
        max_z,
        config: cfg(&[("wall_loops", &walls.to_string())]),
        ..Default::default()
    });
    p.set_layer_ranges(bracket, ranges.collect()).unwrap();
    let before = p.clone();
    let out = p.replace_model(&model(&[("скоба", [40., 20., height])], "3"), &options()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved.3mf");
    p.save_3mf(&path).unwrap();
    let saved = Project::load_3mf(&path).unwrap();
    let read = |p: &Project, name| -> Vec<LayerRange> {
        p.object_layer_ranges(id(p, name)).unwrap().into_iter().cloned().collect()
    };
    let (old, new) = (read(&before, "скоба"), read(&saved, "скоба"));
    assert!(old.iter().map(|r| &r.config).eq(new.iter().map(|r| &r.config)), "значення людини");
    let screw = |p: &Project| read(p, "гвинт").iter().map(|r| (r.min_z, r.max_z)).collect::<Vec<_>>();
    assert_eq!(screw(&before), screw(&saved), "інші об’єкти");
    (new.iter().map(|r| (r.min_z, r.max_z)).collect(), out)
}

#[test]
fn full_height_range_grows_with_the_detail_and_reaches_the_saved_file() {
    let (ranges, out) = resize_with_ranges(&[(0., 10.)], 25.);
    assert_eq!(ranges, [(0., 25.)]);
    assert_eq!(out.replaced[0].extended_layer_range, Some((10., 25.)));
    assert!(warned(&out, "extended from 10.00 to 25.00") && !warned(&out, "end at"), "{:?}", out.warnings);
    // Допуск на округлення й діапазон із запасом над деталлю.
    assert_eq!(resize_with_ranges(&[(0., 9.96)], 25.).0, [(0., 25.)]);
    assert_eq!(resize_with_ranges(&[(0., 20.)], 25.).0, [(0., 25.)]);
    let (ranges, out) = resize_with_ranges(&[(0., 30.)], 25.);
    assert_eq!((ranges, out.replaced[0].extended_layer_range), (vec![(0., 30.)], None));

    // Два діапазони поспіль: росте лише верхній, незалежно від порядку.
    assert_eq!(resize_with_ranges(&[(0., 4.), (4., 10.)], 25.).0, [(0., 4.), (4., 25.)]);
    assert_eq!(resize_with_ranges(&[(4., 10.), (0., 4.)], 25.).0, [(4., 25.), (0., 4.)]);
}

#[test]
fn partial_ranges_and_shorter_details_keep_their_ranges() {
    let (ranges, out) = resize_with_ranges(&[(0., 5.)], 25.);
    assert_eq!((ranges, out.replaced[0].extended_layer_range), (vec![(0., 5.)], None));
    assert!(warned(&out, "end at 5.00 mm but the object is now 25.00 mm") && !warned(&out, "extended"));
    let (ranges, out) = resize_with_ranges(&[(0., 10.)], 6.);
    assert_eq!((ranges, out.replaced[0].extended_layer_range), (vec![(0., 10.)], None));
    assert!(!warned(&out, "end at") && !warned(&out, "extended"), "{:?}", out.warnings);
}

#[test]
fn range_height_follows_rotation_scale_and_the_tallest_copy() {
    // Гвинт 8×8×30 лежить: висота 8, у більшої копії — 16.
    let grow = |max_z: f64| {
        let mut p = project();
        let screw = key(&p, "гвинт");
        p.lay_on_normal(screw, DVec3::X).unwrap();
        let copy = p.duplicate_instance(screw).unwrap();
        p.scale(copy, DVec3::splat(2.0)).unwrap();
        p.drop_to_bed(copy).unwrap();
        let range = LayerRange { max_z, config: cfg(&[("wall_loops", "5")]), ..Default::default() };
        p.set_layer_ranges(screw.object, vec![range]).unwrap();
        let before = p.clone();
        p.replace_model(&model(&[("гвинт", [11., 11., 30.])], "3"), &options()).unwrap();
        let top = p.object_layer_ranges(screw.object).unwrap()[0].max_z;
        assert_ne!(p, before);
        top
    };
    assert_eq!((grow(16.), grow(8.)), (22., 8.));
}
