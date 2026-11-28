use project::*;
use std::{path::Path, time::Instant};

fn cat_frame() -> Project {
    Project::load_3mf(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cat_frame_all.3mf"),
    )
    .unwrap()
}

#[test]
fn both_cat_frame_rings_fit() {
    for prefix in ["top_", "bot_"] {
        let mut p = cat_frame();
        p.objects.retain(|o| o.name.starts_with(prefix));
        assert_eq!(p.objects.len(), 4);
        p.sync_plates();
        let start = Instant::now();
        p.arrange_contours(
            1,
            None,
            [0.; 2],
            [256.; 2],
            ArrangeOptions::new(ArrangePreset::Dense),
            false,
        )
        .unwrap();
        eprintln!("{prefix} {:?}", start.elapsed());
        assert_spacing(&p, 3.0);
        for (_, b) in p.plate_bounds(Some(1)).unwrap() {
            assert!(b.min.x >= 0.5 && b.min.y >= 0.5 && b.max.x <= 255.5 && b.max.y <= 255.5);
        }
        let before = p.clone();
        p.arrange_contours(
            1,
            None,
            [0.; 2],
            [256.; 2],
            ArrangeOptions::new(ArrangePreset::LessMovement),
            false,
        )
        .unwrap();
        assert_eq!(p, before);
    }
}

#[test]
fn overflow_keeps_all_instances_and_is_atomic_for_oversized_parts() {
    let mut p = cat_frame();
    let opts = ArrangeOptions::new(ArrangePreset::Dense);
    let original = p.clone();
    let err = p
        .arrange_contours(1, None, [0.; 2], [256.; 2], opts, false)
        .unwrap_err();
    let capacity = err.downcast_ref::<ArrangeCapacity>().unwrap();
    assert_eq!(capacity.total, 8);
    assert!((4..8).contains(&capacity.fitted));
    assert_eq!(p, original);
    let report = p
        .arrange_contours(1, None, [0.; 2], [256.; 2], opts, true)
        .unwrap();
    assert_eq!(report.total, 8);
    assert_eq!(report.on_first, capacity.fitted);
    assert_spacing(&p, 3.0);
    assert_eq!(p.plates.iter().map(|p| p.objects.len()).sum::<usize>(), 8);
    let before = p.clone();
    assert!(
        p.arrange_contours(1, None, [0.; 2], [20.; 2], opts, true)
            .is_err()
    );
    assert_eq!(p, before);
}

fn assert_spacing(p: &Project, gap: f64) {
    use glam::DVec2;

    fn edges(t: &[DVec2; 3]) -> [(DVec2, DVec2); 3] {
        [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])]
    }

    fn range(t: &[DVec2; 3], axis: DVec2) -> (f64, f64) {
        let [a, b, c] = t.map(|x| x.dot(axis));
        (a.min(b).min(c), a.max(b).max(c))
    }

    fn separation(a: &[DVec2; 3], b: &[DVec2; 3], axis: DVec2) -> f64 {
        let (a0, a1) = range(a, axis);
        let (b0, b1) = range(b, axis);
        (b0 - a1).max(a0 - b1)
    }

    fn distance(p: DVec2, a: DVec2, b: DVec2) -> f64 {
        let edge = b - a;
        let t = ((p - a).dot(edge) / edge.length_squared()).clamp(0., 1.);
        p.distance(a + t * edge)
    }

    for plate in &p.plates {
        let sets: Vec<Vec<_>> = plate
            .objects
            .iter()
            .map(|&key| {
                p.world_triangles(key)
                    .unwrap()
                    .into_iter()
                    .map(|(_, _, t)| t.map(DVec3::truncate))
                    .filter(|t| (t[1] - t[0]).perp_dot(t[2] - t[0]).abs() > 1e-9)
                    .collect()
            })
            .collect();
        for (i, set) in sets.iter().enumerate() {
            for other in &sets[..i] {
                for a in set {
                    for b in other {
                        let threshold = gap - 1e-7;
                        if [DVec2::X, DVec2::Y]
                            .into_iter()
                            .any(|axis| separation(a, b, axis) >= threshold)
                        {
                            continue;
                        }
                        assert!(
                            edges(a)
                                .into_iter()
                                .chain(edges(b))
                                .any(|(p, q)| separation(a, b, (q - p).perp()) > 0.),
                            "overlapping projected triangles: {a:?}, {b:?}"
                        );
                        for (points, segments) in [(a, b), (b, a)] {
                            for &point in points {
                                for (start, end) in edges(segments) {
                                    assert!(
                                        distance(point, start, end) >= threshold,
                                        "projected triangles too close: {a:?}, {b:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "release timing"]
fn arrange_timings() {
    let opts = ArrangeOptions::new(ArrangePreset::Dense);
    for count in [10, 20, 30] {
        let mut p = Project::default();
        p.add_plate("").unwrap();
        for id in 0..count {
            let mesh = match id % 3 {
                0 => Primitive::Cylinder.mesh(),
                1 => Primitive::Torus.mesh(),
                _ => Primitive::Cube.mesh(),
            };
            p.objects.push(Object {
                id: id + 1,
                volumes: vec![Volume {
                    mesh: mesh.into(),
                    ..Volume::default()
                }],
                instances: vec![Instance::default()],
                ..Object::default()
            });
        }
        p.sync_plates();
        let mut timings: Vec<_> = (0..9)
            .map(|_| {
                let mut sample = p.clone();
                let start = Instant::now();
                sample
                    .arrange_contours(1, None, [0.; 2], [256.; 2], opts, false)
                    .unwrap();
                start.elapsed()
            })
            .collect();
        timings.sort();
        eprintln!(
            "{count} parts: median {:?}, maximum {:?}",
            timings[4], timings[8]
        );
    }
}

#[test]
fn selection_respects_clearance_from_fixed_part_outside_bed() {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    let mesh = Primitive::Cube.mesh();
    p.objects.push(Object {
        id: 1,
        volumes: vec![Volume {
            mesh: mesh.into(),
            ..Volume::default()
        }],
        instances: vec![Instance::default(), Instance::default()],
        ..Object::default()
    });
    p.sync_plates();
    let fixed = InstanceRef {
        object: 1,
        instance: 0,
    };
    let moving = InstanceRef {
        object: 1,
        instance: 1,
    };
    p.translate(fixed, DVec3::new(-11., 10., 0.)).unwrap();
    let before = p.clone();
    let mut opts = ArrangeOptions::new(ArrangePreset::Dense);
    opts.margin = 0.;
    assert!(
        p.arrange_contours(1, Some(&[moving]), [0.; 2], [21., 20.], opts, false)
            .is_err()
    );
    assert_eq!(p, before);
    p.arrange_contours(1, Some(&[moving]), [0.; 2], [22., 20.], opts, false)
        .unwrap();
    assert_eq!(p.instance(fixed).unwrap(), before.instance(fixed).unwrap());
    assert_spacing(&p, 3.);
}

#[test]
fn less_movement_resolves_overlap_without_moving_the_first_part() {
    let mut p = Project::default();
    p.add_plate("").unwrap();
    p.objects.push(Object {
        id: 1,
        volumes: vec![Volume {
            mesh: Primitive::Cube.mesh().into(),
            ..Volume::default()
        }],
        instances: vec![Instance::default(), Instance::default()],
        ..Object::default()
    });
    p.sync_plates();
    let first = InstanceRef {
        object: 1,
        instance: 0,
    };
    let second = InstanceRef {
        object: 1,
        instance: 1,
    };
    p.translate(first, DVec3::new(40.125, 40.125, 0.)).unwrap();
    p.translate(second, DVec3::new(58.125, 40.125, 0.)).unwrap();
    let original = p.instance(first).unwrap().clone();
    let opts = ArrangeOptions::new(ArrangePreset::LessMovement);
    p.arrange_contours(1, None, [0.; 2], [256.; 2], opts, false)
        .unwrap();
    assert_eq!(p.instance(first).unwrap(), &original);
    let moved = p.instance(second).unwrap().transform.translation;
    assert!((62.125..=62.625).contains(&moved.x), "{}", moved.x);
    assert!((moved.y - 40.125).abs() <= 0.25);
    let before = p.clone();
    p.arrange_contours(1, None, [0.; 2], [256.; 2], opts, false)
        .unwrap();
    assert_eq!(p, before);
}
