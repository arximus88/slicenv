//! Автоорієнтація кількох деталей: повернуті не лишаються одна в одній і за столом.
use project::*;

const LO: [f64; 2] = [0.; 2];
const HI: [f64; 2] = [256.; 2];

/// Сітка з паралелепіпедів `(min, max)`.
fn boxes(parts: &[([f64; 3], [f64; 3])]) -> IndexedMesh {
    let mut mesh = IndexedMesh::default();
    for (lo, hi) in parts {
        let base = mesh.positions.len() as u32;
        for i in 0..8 {
            mesh.positions.push(std::array::from_fn(|a| if i >> a & 1 == 1 { hi[a] } else { lo[a] }));
        }
        for q in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            let q = q.map(|i| base + i);
            mesh.triangles.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
        }
    }
    mesh
}

/// П-подібна скоба 80 × 80, товщина 20: стоїть вертикально, після орієнтації лягає.
fn clamp() -> IndexedMesh {
    boxes(&[
        ([0., 0., 0.], [15., 20., 80.]),
        ([65., 0., 0.], [80., 20., 80.]),
        ([15., 0., 65.], [65., 20., 80.]),
    ])
}

/// Диск 24 × 24 × 3, поставлений на ребро.
fn disc() -> IndexedMesh {
    boxes(&[([0., 0., 0.], [24., 3., 24.])])
}

/// Стрижень Ø10 × 70, що стоїть.
fn rod() -> IndexedMesh {
    boxes(&[([0., 0., 0.], [10., 10., 70.])])
}

/// Деталі на пластині 1; точка — центр габаритів у XY.
fn plate(parts: Vec<(IndexedMesh, [f64; 2])>) -> (Project, Vec<InstanceRef>) {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    let mut keys = Vec::new();
    for (i, (mesh, at)) in parts.into_iter().enumerate() {
        let id = i as u32 + 1;
        p.objects.push(Object {
            id,
            volumes: vec![Volume { mesh: mesh.into(), ..Volume::default() }],
            instances: vec![Instance::default()],
            ..Object::default()
        });
        let key = InstanceRef { object: id, instance: 0 };
        let center = p.instance_bounds(key).unwrap().unwrap().center();
        p.translate(key, DVec3::new(at[0] - center.x, at[1] - center.y, 0.)).unwrap();
        keys.push(key);
    }
    p.sync_plates();
    (p, keys)
}

/// Лише поворот кожної деталі на її місці.
fn turned(p: &Project, keys: &[InstanceRef]) -> Project {
    let mut p = p.clone();
    for key in keys {
        p.orient_instance(*key).unwrap();
    }
    p
}

fn footprint(p: &Project, key: InstanceRef) -> Vec<(DVec3, DVec3)> {
    // Кожен паралелепіпед сітки — 12 трикутників; повороти в тестах кратні 90°.
    p.world_triangles(key)
        .unwrap()
        .chunks(12)
        .map(|c| {
            c.iter().flat_map(|t| t.2).fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            })
        })
        .collect()
}

/// Найменший проміжок між слідами двох деталей; від’ємний — перетин.
fn gap(p: &Project, a: InstanceRef, b: InstanceRef) -> f64 {
    let mut best = f64::INFINITY;
    for (alo, ahi) in footprint(p, a) {
        for (blo, bhi) in footprint(p, b) {
            let d = (blo - ahi).max(alo - bhi).truncate();
            best = best.min(if d.min_element() > 0. { d.length() } else { d.max_element() });
        }
    }
    best
}

fn assert_clear(p: &Project, keys: &[InstanceRef], spacing: f64) {
    for (i, a) in keys.iter().enumerate() {
        let b = p.instance_bounds(*a).unwrap().unwrap();
        assert!(b.min.z.abs() < 1e-6, "{a:?} не на столі: {b:?}");
        assert!(b.min.x > -1e-6 && b.min.y > -1e-6 && b.max.x < HI[0] + 1e-6 && b.max.y < HI[1] + 1e-6, "{b:?}");
        for b in &keys[i + 1..] {
            let gap = gap(p, *a, *b);
            assert!(gap >= spacing - 1e-6, "{a:?} і {b:?}: {gap}");
        }
    }
}

fn options() -> ArrangeOptions {
    ArrangeOptions::new(ArrangePreset::Dense)
}

#[test]
fn rotated_parts_do_not_end_up_inside_each_other() {
    let (mut p, keys) = plate(vec![
        (disc(), [92., 150.]),
        (clamp(), [128., 128.]),
        (rod(), [160., 105.]),
    ]);
    assert!(gap(&p, keys[0], keys[1]) > 0. && gap(&p, keys[1], keys[2]) > 0.);
    let rotated = turned(&p, &keys);
    assert!(gap(&rotated, keys[0], keys[1]) < 0., "сцена має відтворювати перетин");
    let report = p.orient_instances(&keys, LO, HI, options()).unwrap();
    assert_clear(&p, &keys, 3.);
    assert!(!report.moved.is_empty() && report.unplaced.is_empty(), "{report:?}");
    // Найбільша деталь лишається, відсуваються менші.
    assert_eq!(p.instance(keys[1]).unwrap(), rotated.instance(keys[1]).unwrap());
}

#[test]
fn positions_stay_when_nothing_collides() {
    // Диск у вирізі скоби: габарити перекриваються, контури — ні. Ще один — за 1 мм від неї,
    // ближче за проміжок розкладки.
    let (mut p, keys) = plate(vec![
        (clamp(), [128., 128.]),
        (disc(), [128., 128.]),
        (disc(), [181., 128.]),
    ]);
    let rotated = turned(&p, &keys);
    assert!((gap(&rotated, keys[0], keys[2]) - 1.).abs() < 1e-6);
    assert!(gap(&rotated, keys[0], keys[1]) > 0.);
    let report = p.orient_instances(&keys, LO, HI, options()).unwrap();
    assert_eq!(p, rotated);
    assert!(report.moved.is_empty() && report.unplaced.is_empty());
}

#[test]
fn only_selected_parts_give_way() {
    // Скоба лягає на невибрані диск і стрижень; відступити має вона.
    let (mut p, keys) = plate(vec![
        (clamp(), [128., 128.]),
        (disc(), [92., 150.]),
        (rod(), [160., 105.]),
    ]);
    let before = p.clone();
    let report = p.orient_instances(&keys[..1], LO, HI, options()).unwrap();
    assert_eq!(report.moved, keys[..1]);
    for key in &keys[1..] {
        assert_eq!(p.instance(*key).unwrap(), before.instance(*key).unwrap());
        assert!(gap(&p, keys[0], *key) >= 3. - 1e-6);
    }
}

#[test]
fn part_that_kept_its_orientation_stays() {
    // Скоба вже лежить: повертається тільки диск, хоч орієнтують обидва.
    let (mut p, keys) = plate(vec![(clamp(), [128., 128.]), (disc(), [30., 30.])]);
    p.orient_instance(keys[0]).unwrap();
    p.translate(keys[1], DVec3::new(-28., 98., 0.) + DVec3::X * 82.).unwrap();
    let before = p.clone();
    let report = p.orient_instances(&keys, LO, HI, options()).unwrap();
    assert!(p.instance(keys[0]).unwrap().transform.abs_diff_eq(before.instance(keys[0]).unwrap().transform, 1e-6));
    assert_eq!(report.moved, keys[1..]);
    assert_clear(&p, &keys, 3.);
}

#[test]
fn part_turned_past_the_edge_returns_to_the_bed() {
    let (mut p, keys) = plate(vec![(clamp(), [50., 12.])]);
    let report = p.orient_instances(&keys, LO, HI, options()).unwrap();
    assert_eq!(report.moved, keys);
    assert_clear(&p, &keys, 3.);
}

#[test]
fn no_room_keeps_the_orientation_and_reports() {
    let (mut p, keys) = plate(vec![(clamp(), [45., 45.]), (clamp(), [45., 70.])]);
    let rotated = turned(&p, &keys);
    let report = p.orient_instances(&keys, LO, [90.; 2], options()).unwrap();
    assert_eq!(p, rotated);
    assert_eq!(report.unplaced.len(), 1);
    assert!(report.moved.is_empty());
}

#[test]
fn an_oversized_part_does_not_block_the_rest() {
    let big = boxes(&[([0., 0., 0.], [300., 5., 90.])]);
    let (mut p, keys) = plate(vec![
        (big, [128., 50.]),
        (clamp(), [50., 200.]),
        (disc(), [14., 220.]),
    ]);
    let report = p.orient_instances(&keys, LO, HI, options()).unwrap();
    assert_eq!(report.unplaced, keys[..1]);
    assert_clear(&p, &keys[1..], 3.);
}

#[test]
fn repacks_the_turned_parts_when_a_gap_is_too_small() {
    // Дві скоби лягають поруч лише щільно: перша стоїть посередині й має посунутися.
    let (mut p, keys) = plate(vec![(clamp(), [90., 45.]), (clamp(), [90., 70.])]);
    let report = p.orient_instances(&keys, LO, [180., 90.], options()).unwrap();
    assert!(report.unplaced.is_empty(), "{report:?}");
    assert!(gap(&p, keys[0], keys[1]) >= 3. - 1e-6);
}

#[test]
fn locked_plate_only_turns() {
    let (mut p, keys) = plate(vec![(clamp(), [128., 128.]), (disc(), [92., 150.])]);
    p.set_plate_locked(1, true).unwrap();
    let rotated = turned(&p, &keys);
    p.orient_instances(&keys, LO, HI, options()).unwrap();
    assert_eq!(p, rotated);
}

#[test]
#[ignore = "release timing"]
fn dense_meshes_timing() {
    // Дві скоби по ~500 тис. трикутників лягають одна на одну.
    let fine = || {
        let mut mesh = clamp();
        while mesh.triangles.len() < 400_000 {
            let old = std::mem::take(&mut mesh.triangles);
            for [a, b, c] in old {
                let mut mid = |i: u32, j: u32| {
                    let (p, q) = (mesh.positions[i as usize], mesh.positions[j as usize]);
                    mesh.positions.push(std::array::from_fn(|k| (p[k] + q[k]) / 2.));
                    mesh.positions.len() as u32 - 1
                };
                let (ab, bc, ca) = (mid(a, b), mid(b, c), mid(c, a));
                mesh.triangles.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
            }
        }
        mesh
    };
    let (mut p, keys) = plate(vec![(fine(), [128., 128.]), (fine(), [128., 160.])]);
    let triangles = p.objects[0].volumes[0].mesh.triangles.len();
    let start = std::time::Instant::now();
    turned(&p, &keys);
    let turn = start.elapsed();
    let start = std::time::Instant::now();
    let report = p.orient_instances(&keys, LO, HI, options()).unwrap();
    eprintln!("2 × {triangles}: поворот {turn:?}, з розкладкою {:?}", start.elapsed());
    assert_eq!(report.moved.len(), 1);
}
