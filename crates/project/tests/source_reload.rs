//! Вихідний файл об’єкта: запам’ятовується під час імпорту, переживає збереження, а сітка
//! перечитується на місці зі збереженням трансформацій, налаштувань і модифікаторів.
use project::{history::*, *};
use std::{collections::BTreeSet, fs, path::Path};

const LO: [f64; 2] = [0.0, 0.0];
const HI: [f64; 2] = [256.0, 256.0];

fn empty() -> Project {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    p
}

/// Брусок `x × 10 × 5` мм у STL.
fn write_bar(path: &Path, x: f64) {
    let mut p = empty();
    let key = p.add_mesh_object("bar", bar(x), 1, [128.0, 128.0], LO, HI).unwrap();
    p.export_stl(&[key], path).unwrap();
}

fn bar(x: f64) -> IndexedMesh {
    let mut mesh = Primitive::Cube.mesh();
    let b = mesh.bounds().unwrap();
    let s = b.size();
    for p in &mut mesh.positions {
        p[0] = (p[0] - b.min.x) / s.x * x;
        p[1] = (p[1] - b.min.y) / s.y * 10.0;
        p[2] = (p[2] - b.min.z) / s.z * 5.0;
    }
    mesh
}

#[test]
fn reloaded_mesh_keeps_transforms_settings_and_modifiers_and_undo_restores_it() {
    let dir = tempfile::tempdir().unwrap();
    let stl = dir.path().join("bar.stl");
    write_bar(&stl, 20.0);
    let mut p = empty();
    let key = p
        .add_model(read_model(&stl).unwrap(), 1, [100.0, 100.0], LO, HI)
        .unwrap()[0];
    p.rotate(key, DQuat::from_rotation_z(0.5)).unwrap();
    p.scale(key, DVec3::splat(1.5)).unwrap();
    p.translate(key, DVec3::new(10.0, -5.0, 0.0)).unwrap();
    p.set_object_config(key.object, Config::from([("wall_loops".into(), "5".into())]))
        .unwrap();
    p.add_primitive_volume(key, VolumeKind::Modifier, "mod", Primitive::Cube.mesh())
        .unwrap();
    let before = p.clone();
    let object = p.object(key.object).unwrap();
    let instance = p.instance(key).unwrap().transform;
    let (volume_transform, modifier) = (object.volumes[0].transform, object.volumes[1].clone());
    let old = p.instance_bounds(key).unwrap().unwrap();

    // Файл змінився: брусок удвічі довший.
    write_bar(&stl, 40.0);
    let changed = BTreeSet::from([fs::canonicalize(&stl).unwrap()]);
    assert_eq!(p.source_files(), changed);
    let loaded = p.read_changed_sources(&changed);
    assert_eq!(loaded.len(), 1, "модифікатор без джерела не перечитується");
    let mut history = History::default();
    let entry = Entry {
        label: "Перезавантаження".into(),
        project: p.clone(),
        selection: Selection::default(),
    };
    let report = p.apply_reloaded(loaded).unwrap();
    assert_eq!(report, ReplaceReport { replaced: 1, skipped: 0 });
    assert!(history.record(entry, &p));

    let object = p.object(key.object).unwrap();
    assert_eq!(p.instance(key).unwrap().transform, instance);
    assert_eq!(object.volumes[0].transform, volume_transform);
    assert_eq!(object.volumes[1], modifier);
    assert_eq!(object.config.get("wall_loops").map(String::as_str), Some("5"));
    let size = object.volumes[0].mesh.bounds().unwrap().size();
    assert!((size.x - 40.0).abs() < 1e-4, "нова сітка: {size:?}");
    let b = p.instance_bounds(key).unwrap().unwrap();
    // Модифікатор (куб 20 мм) ширший за брусок по Y і вищий — центр і низ рамки на місці.
    assert!((b.center().y - old.center().y).abs() < 1e-4);
    assert!((b.min.z - old.min.z).abs() < 1e-6);
    assert_eq!(object.volumes[0].source_file(), Some(fs::canonicalize(&stl).unwrap()));

    history.undo(&mut p, Selection::default()).unwrap();
    assert_eq!(p, before);
}

#[test]
fn unreadable_file_is_reported_and_the_old_mesh_stays() {
    let dir = tempfile::tempdir().unwrap();
    let stl = dir.path().join("bar.stl");
    write_bar(&stl, 20.0);
    let mut p = empty();
    let key = p
        .add_model(read_model(&stl).unwrap(), 1, [100.0, 100.0], LO, HI)
        .unwrap()[0];
    let before = p.clone();
    // Обірваний запис: заголовок бінарного STL без граней.
    fs::write(&stl, [0u8; 40]).unwrap();
    let loaded = p.read_changed_sources(&p.source_files());
    assert!(loaded.iter().all(|(_, _, mesh, _)| mesh.is_err()));
    let report = p.apply_reloaded(loaded).unwrap();
    assert_eq!(report, ReplaceReport { replaced: 0, skipped: 1 });
    assert_eq!(p, before);
    assert!(p.instance_bounds(key).unwrap().is_some());
}

#[test]
fn source_path_survives_save_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let stl = dir.path().join("деталь.stl");
    write_bar(&stl, 20.0);
    let mut p = empty();
    p.add_model(read_model(&stl).unwrap(), 1, [100.0, 100.0], LO, HI)
        .unwrap();
    let saved = dir.path().join("project.3mf");
    p.save_3mf(&saved).unwrap();
    let loaded = Project::load_3mf(&saved).unwrap();
    assert_eq!(loaded.source_files(), p.source_files());
    // Bambu Studio пише той самий ключ у model_settings.config.
    let mut zip = zip::ZipArchive::new(fs::File::open(&saved).unwrap()).unwrap();
    let mut settings = String::new();
    std::io::Read::read_to_string(
        &mut zip.by_name("Metadata/model_settings.config").unwrap(),
        &mut settings,
    )
    .unwrap();
    assert!(settings.contains("key=\"source_file\""), "{settings}");
}

#[test]
fn imported_3mf_remembers_object_positions_and_reloads_from_the_archive() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("two.3mf");
    let save = |a: f64, b: f64| {
        let mut source = empty();
        source.add_mesh_object("a", bar(a), 1, [60.0, 60.0], LO, HI).unwrap();
        source.add_mesh_object("b", bar(b), 1, [160.0, 60.0], LO, HI).unwrap();
        source.save_3mf(&file).unwrap();
    };
    save(20.0, 30.0);
    let mut p = empty();
    let keys = p
        .add_model(read_model(&file).unwrap(), 1, [128.0, 128.0], LO, HI)
        .unwrap();
    assert_eq!(keys.len(), 2);
    let origin = fs::canonicalize(&file).unwrap();
    assert_eq!(p.source_files(), BTreeSet::from([origin.clone()]));
    let config = &p.object(keys[1].object).unwrap().volumes[0].config;
    assert_eq!(config.get(SOURCE_OBJECT_ID).map(String::as_str), Some("1"));
    assert_eq!(config.get(SOURCE_VOLUME_ID).map(String::as_str), Some("0"));

    // Ключі переживають збереження проєкту.
    let saved = dir.path().join("project.3mf");
    p.save_3mf(&saved).unwrap();
    let mut p = Project::load_3mf(&saved).unwrap();
    assert_eq!(p.source_files(), BTreeSet::from([origin.clone()]));

    save(25.0, 50.0);
    let loaded = p.read_changed_sources(&BTreeSet::from([origin.clone()]));
    let report = p.apply_reloaded(loaded).unwrap();
    assert_eq!(report.replaced, 2);
    let width = |i: usize| {
        p.object(keys[i].object).unwrap().volumes[0].mesh.bounds().unwrap().size().x
    };
    assert!((width(0) - 25.0).abs() < 1e-4 && (width(1) - 50.0).abs() < 1e-4);
    // Повторне перечитування не стирає позиції в архіві.
    assert_eq!(p.source_files(), BTreeSet::from([origin]));
}
