//! Рух мишею кількох вибраних об’єктів разом: логіка без вікна, щоб її перевіряли тести.
//! Сцена «Підготовки» малює кожен інстанс окремою сіткою з матрицею (`sync_scene_items`),
//! тож груповий рух — лише нові матриці, без перебудови пластини.
use glam::{DVec3, Vec3};
use project::{InstanceRef, Project};

/// Натискання без Shift/Ctrl на об’єкт, що вже входить у множинний вибір: вибір лишається,
/// як у Figma чи Finder; згортається до цього об’єкта лише простий клік (`after_release`).
pub(crate) fn keeps_group(selected: &[InstanceRef], key: InstanceRef) -> bool {
    selected.len() > 1 && selected.contains(&key)
}

/// Хто з вибору рухається: об’єкти заблокованих пластин лишаються на місці.
pub(crate) fn movable(project: &Project, keys: &[InstanceRef]) -> Vec<InstanceRef> {
    keys.iter()
        .copied()
        .filter(|k| {
            project
                .instance(*k)
                .is_ok_and(|i| i.plate.is_none_or(|n| !project.plate_locked(n)))
        })
        .collect()
}

/// Той самий зсув для всіх; рух цілого об’єкта міняє лише матрицю інстансу, тож булеве
/// прев’ю (`boolean_cache.rs`) лишається чинним і виріз їде разом з моделлю.
pub(crate) fn translate_all(project: &mut Project, keys: &[InstanceRef], delta: DVec3) {
    for key in keys {
        let _ = project.translate(*key, delta);
    }
}

/// Вибір після відпускання: простий клік по члену групи згортає вибір до нього.
pub(crate) fn after_release(
    selected: &[InstanceRef],
    pressed: Option<InstanceRef>,
    moved: bool,
) -> Vec<InstanceRef> {
    match pressed {
        Some(key) if !moved => vec![key],
        _ => selected.to_vec(),
    }
}

/// Розкладка пластин у сцені: номер і зсув кожної справжньої пластини, межі столу.
pub(crate) struct Layout {
    pub plates: Vec<(u32, Vec3)>,
    pub lo: [f64; 2],
    pub hi: [f64; 2],
}

impl Layout {
    fn offset(&self, number: Option<u32>) -> Vec3 {
        number
            .and_then(|n| self.plates.iter().find(|(p, _)| *p == n))
            .map_or(Vec3::ZERO, |(_, o)| *o)
    }

    /// Пластина, над якою світова точка; `None` — поза пластинами.
    fn plate_at(&self, point: Vec3) -> Option<u32> {
        self.plates.iter().find_map(|(number, offset)| {
            let q = point - *offset;
            (q.x >= self.lo[0] as f32
                && q.x <= self.hi[0] as f32
                && q.y >= self.lo[1] as f32
                && q.y <= self.hi[1] as f32)
                .then_some(*number)
        })
    }
}

/// Після відпускання: об’єкт переходить на пластину, над якою опинився центр його рамки
/// (або за межі пластин), зі збереженням світового положення. Заблокована пластина
/// перенесених об’єктів не приймає.
pub(crate) fn settle(project: &mut Project, key: InstanceRef, layout: &Layout) {
    let Ok(current) = project.instance(key).map(|i| i.plate) else {
        return;
    };
    let source = layout.offset(current);
    let Some(center) = project
        .instance_bounds(key)
        .ok()
        .flatten()
        .map(|b| b.center().as_vec3() + source)
    else {
        return;
    };
    let target = layout.plate_at(center);
    let locked = target.is_some_and(|n| project.plate_locked(n));
    if current != target && !locked && project.move_to_plate(key, target).is_ok() {
        let _ = project.translate(key, (source - layout.offset(target)).as_dvec3());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::history::{Entry, History, Selection};

    fn cube() -> project::IndexedMesh {
        let positions = (0..8)
            .map(|i| {
                [
                    f64::from(i & 1) * 10.0,
                    f64::from((i >> 1) & 1) * 10.0,
                    f64::from((i >> 2) & 1) * 10.0,
                ]
            })
            .collect();
        project::IndexedMesh {
            positions,
            triangles: vec![[0, 1, 2], [1, 3, 2], [4, 6, 5], [5, 6, 7]],
            ..Default::default()
        }
    }

    /// Дві пластини поруч (друга зсунута на 300 мм по X) і три об’єкти на першій.
    fn scene() -> (Project, Vec<InstanceRef>, Layout) {
        let mut project = Project::default();
        let first = project.add_plate("1").unwrap();
        let second = project.add_plate("2").unwrap();
        let mut keys = Vec::new();
        for id in 1..=3u32 {
            let mut instance = project::Instance {
                plate: Some(first),
                ..Default::default()
            };
            instance.transform =
                project::DAffine3::from_translation(DVec3::new(f64::from(id) * 20.0, 20.0, 0.0));
            project.objects.push(project::Object {
                id,
                volumes: vec![project::Volume {
                    mesh: std::sync::Arc::new(cube()),
                    ..Default::default()
                }],
                instances: vec![instance],
                ..Default::default()
            });
            keys.push(InstanceRef {
                object: id,
                instance: 0,
            });
        }
        let layout = Layout {
            plates: vec![(first, Vec3::ZERO), (second, Vec3::new(300.0, 0.0, 0.0))],
            lo: [0.0, 0.0],
            hi: [256.0, 256.0],
        };
        (project, keys, layout)
    }

    fn position(project: &Project, key: InstanceRef) -> DVec3 {
        project.instance(key).unwrap().transform.translation
    }

    #[test]
    fn press_on_group_member_keeps_selection_and_click_collapses_it() {
        let (_, keys, _) = scene();
        assert!(keeps_group(&keys, keys[1]));
        assert!(!keeps_group(&keys[..1], keys[0]), "a single object is a plain selection");
        let outside = InstanceRef {
            object: 9,
            instance: 0,
        };
        assert!(!keeps_group(&keys, outside));
        assert_eq!(after_release(&keys, Some(keys[1]), false), vec![keys[1]]);
        assert_eq!(after_release(&keys, Some(keys[1]), true), keys);
        assert_eq!(after_release(&keys, None, false), keys);
    }

    #[test]
    fn group_moves_by_the_same_vector() {
        let (mut project, keys, _) = scene();
        let before: Vec<_> = keys.iter().map(|k| position(&project, *k)).collect();
        let group = movable(&project, &keys);
        let delta = DVec3::new(5.0, -3.0, 0.0);
        // Кілька рухів миші — сума зсувів.
        translate_all(&mut project, &group, delta * 0.5);
        translate_all(&mut project, &group, delta * 0.5);
        for (key, start) in keys.iter().zip(before) {
            assert!((position(&project, *key) - start - delta).length() < 1e-9);
        }
    }

    #[test]
    fn locked_plate_members_stay_and_rest_of_group_moves() {
        let (mut project, mut keys, layout) = scene();
        let second = layout.plates[1].0;
        // Третій — на заблокованій другій пластині.
        project.instance_mut(keys[2]).unwrap().plate = Some(second);
        project.set_plate_locked(second, true).unwrap();
        let group = movable(&project, &keys);
        assert_eq!(group, keys[..2]);
        let locked_before = position(&project, keys[2]);
        translate_all(&mut project, &group, DVec3::new(10.0, 0.0, 0.0));
        assert_eq!(position(&project, keys[2]), locked_before);
        keys.truncate(2);
        assert!(movable(&project, &keys).len() == 2);
    }

    #[test]
    fn group_lands_on_the_plate_under_each_object() {
        let (mut project, keys, layout) = scene();
        let second = layout.plates[1].0;
        // Зсув на 250 мм: перший (x 20…30 → 270…280) — між пластинами, другий і третій
        // (центри 295 і 315) — над другою пластиною, лише третій у її межах.
        let group = movable(&project, &keys);
        translate_all(&mut project, &group, DVec3::new(250.0, 0.0, 0.0));
        let world: Vec<_> = keys.iter().map(|k| position(&project, *k)).collect();
        for key in &group {
            settle(&mut project, *key, &layout);
        }
        let plate = |k: InstanceRef| project.instance(k).unwrap().plate;
        assert_eq!(plate(keys[0]), None, "center 275 is off the plates");
        assert_eq!(plate(keys[1]), None, "center 295 is still off the second plate");
        assert_eq!(plate(keys[2]), Some(second));
        // Світове положення те саме: локальні координати другої пластини — мінус її зсув.
        let local = position(&project, keys[2]);
        assert!((local + DVec3::new(300.0, 0.0, 0.0) - world[2]).length() < 1e-9);
    }

    #[test]
    fn locked_target_plate_does_not_accept_group_members() {
        let (mut project, keys, layout) = scene();
        let second = layout.plates[1].0;
        project.set_plate_locked(second, true).unwrap();
        let group = movable(&project, &keys);
        translate_all(&mut project, &group, DVec3::new(300.0, 0.0, 0.0));
        for key in &group {
            settle(&mut project, *key, &layout);
        }
        for key in &keys {
            assert_eq!(project.instance(*key).unwrap().plate, Some(layout.plates[0].0));
        }
    }

    #[test]
    fn whole_group_move_is_one_undo_step() {
        let (mut project, keys, layout) = scene();
        let before: Vec<_> = keys.iter().map(|k| position(&project, *k)).collect();
        let mut history = History::default();
        // Як `begin_pointer` → `end_drag`: один знімок до жесту, один запис після.
        let entry = Entry {
            label: "Переміщення".into(),
            project: project.clone(),
            selection: Selection::default(),
        };
        let group = movable(&project, &keys);
        for _ in 0..5 {
            translate_all(&mut project, &group, DVec3::new(1.0, 2.0, 0.0));
        }
        for key in &group {
            settle(&mut project, *key, &layout);
        }
        assert!(history.record(entry, &project));
        assert_eq!(history.undo_label(), Some("Переміщення"));
        assert!(history.undo(&mut project, Selection::default()).is_some());
        for (key, start) in keys.iter().zip(before) {
            assert_eq!(position(&project, *key), start);
        }
        assert_eq!(history.undo_label(), None, "exactly one step");
    }
}
