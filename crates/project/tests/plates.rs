//! Пакетні дії над пластинами, об’єктами й діапазонами висот.
use project::*;

const BED: ([f64; 2], [f64; 2]) = ([0.0; 2], [256.0; 2]);

fn placing() -> Placing {
    let arrange = ArrangeOptions { spacing: 5.0, margin: 0.0, ..ArrangeOptions::new(Default::default()) };
    Placing { bed: BED, arrange }
}

fn block(size: f64) -> IndexedMesh {
    let mut mesh = Primitive::Cube.mesh();
    let b = mesh.bounds().unwrap();
    for p in &mut mesh.positions {
        for (a, v) in p.iter_mut().enumerate() {
            *v = (*v - b.min[a]) / b.size()[a] * if a == 2 { 10.0 } else { size };
        }
    }
    mesh
}

/// Деталі a, b, c заданих розмірів на пластині 1; ще `extra` порожніх пластин.
fn project(sizes: [f64; 3], extra: usize) -> (Project, [InstanceRef; 3]) {
    let mut p = Project::default();
    p.add_plate("перша").unwrap();
    for _ in 0..extra {
        p.add_plate("").unwrap();
    }
    let mut n = 0.0;
    let keys = ["a", "b", "c"].map(|name| {
        n += 1.0;
        p.add_mesh_object(name, block(sizes[n as usize - 1]), 1, [n * 60.0, 60.0], BED.0, BED.1).unwrap()
    });
    (p, keys)
}

fn center(p: &Project, key: InstanceRef) -> DVec3 {
    p.instance_bounds(key).unwrap().unwrap().center()
}

fn range(min_z: f64, max_z: f64) -> LayerRange {
    LayerRange { min_z, max_z, config: [("wall_loops".into(), "4".into())].into(), ..Default::default() }
}

#[test]
fn splits_details_over_new_plates_and_centers_them() {
    let (mut p, [a, b, c]) = project([20.0; 3], 0);
    let stay = p.instance(a).unwrap().clone();
    assert_eq!(p.move_to_plates(&[(a, 1), (b, 2), (c, 3)], true, placing()).unwrap(), 2);
    assert_eq!(*p.instance(a).unwrap(), stay, "уже на місці — не рухається");
    for (key, plate) in [(b, 2), (c, 3)] {
        assert_eq!(p.instance(key).unwrap().plate, Some(plate));
        assert!((center(&p, key) - DVec3::new(128.0, 128.0, 5.0)).length() < 1e-6);
    }
    p.validate().unwrap();
    // Номер із пропуском — помилка, а не порожня пластина посередині.
    let before = p.clone();
    assert!(p.move_to_plates(&[(a, 5)], true, placing()).is_err());
    assert!(p.move_to_plates(&[(a, 4)], false, placing()).is_err());
    assert!(p.move_to_plates(&[(a, 2), (a, 3)], false, placing()).is_err());
    assert_eq!(p, before);
}

#[test]
fn moved_details_avoid_residents_and_full_plate_changes_nothing() {
    let (mut p, [a, b, c]) = project([150.0, 40.0, 150.0], 1);
    p.move_to_plates(&[(a, 2)], false, placing()).unwrap();
    let resident = p.instance(a).unwrap().clone();
    let before = p.clone();
    let err = p.move_to_plates(&[(b, 2), (c, 2)], false, placing()).unwrap_err().to_string();
    assert!(err.contains("«c»") && err.contains("object 3"), "{err}");
    assert_eq!(p, before);
    // Обмін деталями між двома зайнятими пластинами.
    p.move_to_plates(&[(c, 2), (a, 1)], false, placing()).unwrap();
    assert_eq!((p.instance(a).unwrap().plate, p.instance(c).unwrap().plate), (Some(1), Some(2)));
    assert_ne!(*p.instance(a).unwrap(), resident);
}

#[test]
fn locked_plates_refuse_every_change() {
    let (mut p, [a, b, _]) = project([20.0; 3], 2);
    p.move_to_plates(&[(b, 2)], false, placing()).unwrap();
    p.set_plate_locked(2, true).unwrap();
    let before = p.clone();
    assert!(p.move_to_plates(&[(a, 2)], false, placing()).is_err());
    assert!(p.move_to_plates(&[(b, 1)], false, placing()).is_err());
    assert!(p.remove_plate(2, PlateContents::Delete, placing()).is_err());
    assert!(p.remove_plate(1, PlateContents::MoveTo(2), placing()).is_err());
    assert!(p.remove_instances(&[a, b]).is_err());
    assert!(p.rename_object(b.object, "x").is_err());
    assert!(p.replace_layer_ranges(b.object, vec![range(0.0, 1.0)]).is_err());
    assert!(p.duplicate_to_plate(b, 1, None, false, placing()).is_err());
    let rename = PlateChange { plate: 2, name: Some("x".into()), ..Default::default() };
    assert!(p.update_plates(&[], std::slice::from_ref(&rename), None).is_err());
    assert_eq!(p, before);
    // Розблокувати й змінити можна одним викликом.
    p.update_plates(&[], &[PlateChange { locked: Some(false), ..rename }], None).unwrap();
    assert_eq!((p.plates[1].name.as_str(), p.plates[1].locked), ("x", false));
}

#[test]
fn plates_are_added_changed_and_reordered_together() {
    let (mut p, [a, ..]) = project([20.0; 3], 1);
    let add = [NewPlate { name: "нова".into(), bed_type: Some("Cool Plate".into()), locked: true }];
    let change = PlateChange { plate: 2, name: Some("друга".into()), bed_type: Some(Some("X".into())), locked: None };
    p.update_plates(&add, &[change], Some(&[3, 1, 2])).unwrap();
    let names: Vec<_> = p.plates.iter().map(|x| (x.index, x.name.as_str(), x.locked)).collect();
    assert_eq!(names, [(1, "нова", true), (2, "перша", false), (3, "друга", false)]);
    assert_eq!(p.plates[2].bed_type.as_deref(), Some("X"));
    assert_eq!(p.instance(a).unwrap().plate, Some(2), "об’єкти їдуть разом із пластиною");
    let before = p.clone();
    for order in [&[1, 2][..], &[1, 1, 2], &[1, 2, 4]] {
        assert!(p.update_plates(&[NewPlate::default()], &[], Some(order)).is_err());
    }
    assert_eq!(p, before);
}

#[test]
fn plate_removal_asks_what_to_do_with_objects() {
    let (mut p, [a, b, c]) = project([20.0; 3], 2);
    p.move_to_plates(&[(c, 3)], false, placing()).unwrap();
    let err = p.remove_plate(1, PlateContents::Refuse, placing()).unwrap_err().to_string();
    assert!(err.contains("є об’єкти"), "{err}");
    p.remove_plate(2, PlateContents::Refuse, placing()).unwrap();
    let resident = p.instance(c).unwrap().transform;
    p.remove_plate(1, PlateContents::MoveTo(2), placing()).unwrap();
    assert_eq!(p.plates.len(), 1);
    assert!([a, b, c].iter().all(|k| p.instance(*k).unwrap().plate == Some(1)));
    assert_eq!(p.instance(c).unwrap().transform, resident);
    p.remove_plate(1, PlateContents::Delete, placing()).unwrap();
    assert!(p.objects.is_empty() && p.plates.len() == 1);
}

#[test]
fn copies_share_or_own_settings() {
    let (mut p, [a, ..]) = project([20.0; 3], 1);
    p.replace_layer_ranges(a.object, vec![range(0.0, 5.0)]).unwrap();
    let shared = p.duplicate_to_plate(a, 2, None, false, placing()).unwrap();
    assert!(shared.iter().all(|k| k.object == a.object));
    let own = p.duplicate_to_plate(a, 2, Some(2), true, placing()).unwrap();
    assert_ne!(own[0].object, own[1].object);
    let copy = p.object(own[0].object).unwrap();
    assert_eq!((copy.instances.len(), copy.instances[0].plate), (1, Some(2)));
    assert_eq!(p.object_layer_ranges(own[1].object).unwrap().len(), 1);
    let before = p.clone();
    assert!(p.duplicate_to_plate(a, 400, None, false, placing()).is_err());
    assert_eq!(p, before);
}

#[test]
fn layer_ranges_are_sorted_checked_and_survive_saving() {
    let (mut p, [a, b, _]) = project([20.0; 3], 0);
    let before = p.clone();
    p.replace_layer_ranges(a.object, Vec::new()).unwrap();
    assert_eq!(p, before);
    for bad in [
        vec![range(0.0, 3.0), range(2.0, 5.0)],
        vec![range(0.0, 9.0), range(2.0, 3.0)],
        vec![range(-1.0, 3.0)],
        vec![range(3.0, 3.0)],
        vec![range(0.0, f64::NAN)],
    ] {
        assert!(p.replace_layer_ranges(a.object, bad).is_err());
    }
    assert_eq!(p, before);
    p.replace_layer_ranges(a.object, vec![range(5.0, 10.0), range(0.0, 5.0)]).unwrap();
    p.replace_layer_ranges(b.object, vec![range(1.0, 2.0)]).unwrap();
    p.replace_layer_ranges(b.object, Vec::new()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.3mf");
    p.save_3mf(&path).unwrap();
    let loaded = Project::load(&path).unwrap();
    let bounds = |id: usize| -> Vec<_> {
        let id = loaded.objects[id].id;
        loaded.object_layer_ranges(id).unwrap().iter().map(|r| (r.min_z, r.max_z)).collect()
    };
    assert_eq!((bounds(0), bounds(1)), (vec![(0.0, 5.0), (5.0, 10.0)], vec![]));
}
