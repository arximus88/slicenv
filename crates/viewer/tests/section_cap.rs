//! Зафарбований зріз «Вигляду у розрізі»: кадр читається назад.

use std::sync::Arc;

use glam::{DAffine3, DVec3, Vec2, Vec3};
use project::IndexedMesh;
use viewer::{Camera, Renderer, Solid, pick::{PickMesh, Source}};

const SIZE: u32 = 200;

/// Куби (розмір, центр, обхід назовні) однією сіткою.
fn boxes(parts: &[(f64, DVec3, bool)]) -> IndexedMesh {
    let mut out = IndexedMesh::default();
    for &(size, at, outward) in parts {
        let cube = IndexedMesh::cuboid(DVec3::splat(size));
        let (lo, hi) = cube.positions.iter().fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(DVec3::from(*p)), hi.max(DVec3::from(*p)))
        });
        let base = out.positions.len() as u32;
        out.positions.extend(cube.positions.iter().map(|p| (DVec3::from(*p) - (lo + hi) * 0.5 + at).to_array()));
        out.triangles.extend(cube.triangles.iter().map(|t| {
            let [a, b, c] = t.map(|i| i + base);
            if outward { [a, b, c] } else { [a, c, b] }
        }));
    }
    out
}

struct Scene {
    renderer: Renderer,
    camera: Camera,
    items: Vec<(Source, DAffine3)>,
}

impl Scene {
    fn new(name: &str, items: Vec<(IndexedMesh, DAffine3)>) -> Option<Self> {
        let mut renderer = viewer::test_renderer(name)?;
        renderer.set_show_bed(false);
        let mut gpu = Vec::new();
        let mut sources = Vec::new();
        for (i, (mesh, place)) in items.into_iter().enumerate() {
            let (local, origin) = viewer::local_mesh(&mesh);
            renderer.set_volume_mesh(i as u64 + 1, &local);
            let matrix = glam::DMat4::from(place * DAffine3::from_translation(origin)).as_mat4();
            gpu.push((i as u64 + 1, matrix));
            sources.push((Source::Indexed(Arc::new(mesh)), place));
        }
        renderer.set_scene_items(&gpu);
        let mut camera = Camera { target: Vec3::ZERO, distance: 150., ..Camera::default() };
        camera.set_angles(-70., 55.);
        Some(Self { renderer, camera, items: sources })
    }

    fn frame(&mut self, plane: [f32; 4], cap: bool, bvh: bool) -> Vec<u8> {
        self.renderer.set_clip_plane(Some(plane));
        let solids = self.items.iter().filter(|_| cap).map(|(source, placement)| Solid {
            source: source.clone(),
            index: bvh.then(|| Arc::new(PickMesh::build(source.clone()))),
            placement: *placement,
        });
        // Той самий зріз не перераховується, тож перехід «перебір ↔ BVH» — через порожній.
        self.renderer.set_section_cap(Vec::new());
        self.renderer.set_section_cap(solids.collect());
        self.renderer.render(SIZE, SIZE, &self.camera)
    }

    /// Чи зафарбовано зріз у точках сцени — однаково з BVH і без нього.
    fn filled(&mut self, plane: [f32; 4], points: &[Vec3]) -> Vec<bool> {
        let bare = self.frame(plane, false, false);
        let [scan, bvh] = [false, true].map(|bvh| self.frame(plane, true, bvh));
        let index = |p: &Vec3| {
            let at = (self.camera.project_point(*p, 1.).unwrap() * Vec2::new(0.5, -0.5) + 0.5) * SIZE as f32;
            (at.y as usize * SIZE as usize + at.x as usize) * 4
        };
        points
            .iter()
            .map(|p| {
                let i = index(p);
                let [a, b] = [&scan, &bvh].map(|frame| frame[i..i + 4] != bare[i..i + 4]);
                assert_eq!(a, b, "BVH і перебір розійшлися в {p}");
                a
            })
            .collect()
    }
}

/// Площина, що лишає видимим бік `−normal` від точки `at`.
fn plane(normal: Vec3, at: f32) -> [f32; 4] {
    [normal.x, normal.y, normal.z, -at]
}

const CUT: [f32; 4] = [0., 0., 1., 0.];

#[test]
fn solid_cube_is_filled_on_every_axis_and_projection() {
    let cube = || vec![(boxes(&[(40., DVec3::ZERO, true)]), DAffine3::IDENTITY)];
    let Some(mut scene) = Scene::new("cap_axes", cube()) else { return };
    for orthographic in [false, true] {
        scene.camera.orthographic = orthographic;
        for (normal, yaw, pitch) in [
            (Vec3::Z, -70., 55.),
            (Vec3::X, 20., 30.),
            (Vec3::Y, 70., 30.),
            (-Vec3::Z, -70., -55.),
            (-Vec3::X, -160., 30.),
            (-Vec3::Y, -110., 30.),
            (Vec3::X, 20., -40.),
            (Vec3::new(0.5, 0.3, 0.8).normalize(), 30., 50.),
        ] {
            scene.camera.set_angles(yaw, pitch);
            let (u, v) = normal.any_orthonormal_pair();
            let points = [Vec3::ZERO, u * 12., v * -12., u * 45., v * 45.];
            assert_eq!(scene.filled(plane(normal, 0.), &points), [true, true, true, false, false], "{normal} {yaw} {pitch}");
        }
    }
    // Площина точно по верхній грані: зріз рівний, нижня грань зрізу не дає.
    scene.camera.orthographic = false;
    scene.camera.set_angles(-70., 55.);
    assert_eq!(scene.filled(plane(Vec3::Z, 20.), &[Vec3::new(3., 4., 20.)]), [true]);
    assert_eq!(scene.filled(plane(Vec3::Z, -20.), &[Vec3::new(3., 4., -20.)]), [false]);
    // Без площини зріз зникає разом з нею.
    scene.renderer.set_clip_plane(None);
    let whole = scene.renderer.render(SIZE, SIZE, &scene.camera);
    scene.frame(CUT, true, true);
    scene.renderer.set_clip_plane(None);
    assert!(scene.renderer.render(SIZE, SIZE, &scene.camera) == whole);
}

/// Та сама площина, схований інший бік: зріз на тому самому місці, штрихований і видний з рентгеном.
#[test]
fn flipped_plane_keeps_the_cap_in_place() {
    let hollow = boxes(&[(40., DVec3::ZERO, true), (20., DVec3::ZERO, false)]);
    let Some(mut scene) = Scene::new("cap_flipped", vec![(hollow, DAffine3::IDENTITY)]) else { return };
    for (axis, yaw, pitch) in [(Vec3::X, 20., 30.), (Vec3::Y, 70., 30.), (Vec3::Z, 20., 50.)] {
        let (u, v) = axis.any_orthonormal_pair();
        let center = axis * 5.;
        let points = [center, center + u * 14., center - v * 15., center + u * 45.];
        for (normal, yaw, pitch) in [(axis, yaw, pitch), (-axis, yaw + 180., -pitch)] {
            scene.camera.set_angles(yaw, pitch);
            let cut = plane(normal, normal.dot(center));
            for xray in [false, true] {
                scene.renderer.set_xray(xray);
                assert_eq!(scene.filled(cut, &points), [false, true, true, false], "{normal} рентген {xray}");
            }
            scene.renderer.set_xray(false);
            scene.renderer.set_section_hatch(false);
            let plain = scene.frame(cut, true, true);
            scene.renderer.set_section_hatch(true);
            let differ = plain.chunks(4).zip(scene.frame(cut, true, true).chunks(4)).filter(|(a, b)| a != b).count();
            assert!(differ > 300, "{normal}: штриховки немає, {differ} px");
        }
    }
}

#[test]
fn inner_cavity_stays_open() {
    let hollow = boxes(&[(40., DVec3::ZERO, true), (20., DVec3::ZERO, false)]);
    let Some(mut scene) = Scene::new("cap_cavity", vec![(hollow, DAffine3::IDENTITY)]) else { return };
    let points = [Vec3::ZERO, Vec3::new(5., -5., 0.), Vec3::new(15., 0., 0.), Vec3::new(0., -15., 0.)];
    assert_eq!(scene.filled(CUT, &points), [false, false, true, true]);
}

#[test]
fn overlapping_mirrored_and_scaled_solids_are_united() {
    let cube = |size| boxes(&[(size, DVec3::ZERO, true)]);
    let at = |x, scale| DAffine3::from_translation(DVec3::X * x) * DAffine3::from_scale(scale);
    for (name, second) in [
        ("cap_overlap", at(10., DVec3::ONE)),
        ("cap_mirror", at(10., DVec3::new(-1., 1., 1.))),
        ("cap_scale", at(10., DVec3::new(0.5, -2., 1.)) * DAffine3::from_rotation_z(std::f64::consts::PI)),
    ] {
        let items = vec![(cube(30.), at(-10., DVec3::ONE)), (cube(30.), second)];
        let Some(mut scene) = Scene::new(name, items) else { return };
        // Лише перший, спільне, лише другий, повз.
        let points = [-20., 3.5, 16., 40.].map(|x| Vec3::new(x, 2., 0.));
        assert_eq!(scene.filled(CUT, &points), [true, true, true, false], "{name}");
    }
}

#[test]
fn open_mesh_does_not_flood_and_small_hole_is_healed() {
    // Сфера без одного трикутника біля площини: розрив малий, зріз лишається.
    let mut sphere = IndexedMesh::sphere(20., 64, 32);
    let near = |mesh: &IndexedMesh, t: &[u32; 3], z: f64| {
        let d = t.map(|i| mesh.positions[i as usize][2] - z);
        d.iter().any(|d| *d > 0.) && d.iter().any(|d| *d < 0.)
    };
    let (lo, hi) = sphere.positions.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[2]), hi.max(p[2])));
    let z = (lo + hi) * 0.5 + 0.7;
    let hole = sphere.triangles.iter().position(|t| near(&sphere, t, z)).unwrap();
    sphere.triangles.remove(hole);
    let Some(mut scene) = Scene::new("cap_hole", vec![(sphere, DAffine3::IDENTITY)]) else { return };
    scene.camera.target.z = z as f32;
    let at = |x, y| Vec3::new(x, y, z as f32);
    assert_eq!(scene.filled(plane(Vec3::Z, z as f32), &[at(0., 0.), at(10., 5.), at(30., 0.)]), [true, true, false]);

    // Куб без бічної стінки: замикати нічим, кадр — як без зрізу.
    let mut open = boxes(&[(40., DVec3::ZERO, true)]);
    let positions = open.positions.clone();
    open.triangles.retain(|t| !t.iter().all(|i| positions[*i as usize][0] > 19.));
    let Some(mut scene) = Scene::new("cap_open", vec![(open, DAffine3::IDENTITY)]) else { return };
    assert!(scene.frame(CUT, true, false) == scene.frame(CUT, false, false));
}

#[test]
fn hatch_has_a_steady_step_and_stays_in_the_plane() {
    let cube = vec![(boxes(&[(40., DVec3::ZERO, true)]), DAffine3::IDENTITY)];
    let Some(mut scene) = Scene::new("cap_hatch", cube) else { return };
    scene.camera.orthographic = true;
    scene.camera.set_angles(-90., 90.);
    // Яскравість рядка крізь середину зрізу.
    let row = |frame: &[u8]| -> Vec<i32> {
        (60..140).map(|x| i32::from(frame[((SIZE / 2 * SIZE + x) * 4 + 1) as usize])).collect()
    };
    scene.renderer.set_section_hatch(false);
    for color in [[0.02, 0.02, 0.02], [0.95, 0.95, 0.95], [0.0, 0.682, 0.259]] {
        scene.renderer.set_model_color(color);
        for (distance, scale) in [(60., 1.), (70., 1.), (80., 1.), (95., 1.), (110., 1.), (60., 2.)] {
            scene.camera.distance = distance;
            scene.renderer.set_scale_factor(scale);
            scene.renderer.set_section_hatch(false);
            let plain = row(&scene.frame(CUT, true, false));
            assert!(plain.iter().all(|v| *v == plain[0]), "без штриховки зріз рівний");
            scene.renderer.set_section_hatch(true);
            let lines = row(&scene.frame(CUT, true, false));
            let marked: Vec<bool> = lines.iter().map(|v| (v - plain[0]).abs() > 8).collect();
            let count = marked.windows(2).filter(|w| !w[0] && w[1]).count() as f32;
            // Уздовж рядка діагоналі рідші в √2 разів; згасання міняє крок щонайбільше вдвічі.
            let step = 80. / count / std::f32::consts::SQRT_2 / scale;
            assert!((4.5..=14.).contains(&step), "{color:?} {distance} ×{scale}: крок {step}");
        }
    }
    scene.renderer.set_scale_factor(1.);
    // Рух площини вздовж нормалі ліній не зсуває.
    let a = row(&scene.frame(plane(Vec3::Z, 0.), true, false));
    let b = row(&scene.frame(plane(Vec3::Z, 7.3), true, false));
    assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() <= 2));
}

#[test]
fn xray_keeps_the_inside_visible_through_the_section() {
    let hollow = boxes(&[(40., DVec3::ZERO, true), (20., DVec3::Z * -5., false)]);
    let Some(mut scene) = Scene::new("cap_xray", vec![(hollow, DAffine3::IDENTITY)]) else { return };
    scene.renderer.set_xray(true);
    let points = [Vec3::new(15., 0., 0.), Vec3::ZERO, Vec3::X * 45.];
    assert_eq!(scene.filled(CUT, &points), [true, false, false]);
    scene.renderer.set_xray(false);
    assert_eq!(scene.filled(CUT, &points), [true, false, false]);
}
