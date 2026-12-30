//! Вигляд без перспективи в справжньому кадрі: розмір, перекриття й «Фото».

use glam::Vec3;
use viewer::{Camera, Mesh, Renderer, ToolpathGpuExt as _};

const SIZE: u32 = 200;

fn cube(size: f32, at: Vec3) -> Mesh {
    let mut mesh = Mesh::calibration_cube();
    let (lo, hi) = mesh.bounds().unwrap();
    for p in &mut mesh.positions {
        *p = ((Vec3::from(*p) - (lo + hi) / 2.) * size / (hi.x - lo.x) + at).to_array();
    }
    mesh
}

fn join(parts: &[Mesh]) -> Mesh {
    Mesh {
        positions: parts.iter().flat_map(|m| m.positions.clone()).collect(),
        normals: parts.iter().flat_map(|m| m.normals.clone()).collect(),
    }
}

/// Стовпці кадру, де в рядку точки `at` намальовано щось, крім тла.
fn columns(renderer: &mut Renderer, camera: &Camera, at: Vec3) -> Vec<u32> {
    let frame = renderer.render(SIZE, SIZE, camera);
    let y = ((0.5 - camera.project_point(at, 1.).unwrap().y * 0.5) * SIZE as f32) as u32;
    let row = |x: u32| &frame[((y * SIZE + x) * 4) as usize..][..3];
    (0..SIZE).filter(|x| row(*x) != row(0)).collect()
}

#[test]
fn size_does_not_depend_on_depth_and_the_nearer_part_covers_the_farther() {
    let Some(mut renderer) = viewer::test_renderer("orthographic_size") else { return };
    renderer.set_show_bed(false);
    let mut camera = Camera { target: Vec3::new(0., 0., 20.), distance: 200., ..Camera::default() };
    camera.set_angles(-90., 0.);
    let width = |renderer: &mut Renderer, camera: &Camera, y: f32| {
        let at = Vec3::new(0., y, 20.);
        renderer.set_mesh(&cube(20., at));
        columns(renderer, camera, at).len() as i32
    };
    let depths = [-150., 0., 900.];
    let perspective = depths.map(|y| width(&mut renderer, &camera, y));
    camera.set_orthographic(true, camera.target);
    let flat = depths.map(|y| width(&mut renderer, &camera, y));
    assert!(perspective[0] > perspective[1] * 2 && perspective[2] * 3 < perspective[1], "{perspective:?}");
    assert!(flat.iter().all(|w| (w - flat[1]).abs() <= 1), "{flat:?}");
    // 20 мм у кадрі заввишки 2·200·tg 17.5°.
    let expected = 20. / camera.pixel_size(1., SIZE);
    assert!((flat[1] as f32 - expected).abs() <= 1.5, "{} / {expected}", flat[1]);

    // Глибина: кадр не залежить від порядку сіток, навіть коли між поверхнями 0.05 мм, — ні
    // зблизька, ні за сотні міліметрів від точки огляду.
    for y in [-100., 0., 1500.] {
        let (near, far) = (cube(20., Vec3::new(0., y, 20.)), cube(30., Vec3::new(0., y + 5.05, 20.)));
        renderer.set_mesh(&join(&[near.clone(), far.clone()]));
        let a = renderer.render(SIZE, SIZE, &camera);
        renderer.set_mesh(&join(&[far, near]));
        assert!(a == renderer.render(SIZE, SIZE, &camera), "y = {y}");
    }
}

#[test]
fn photo_keeps_perspective_and_simplified_lines_look_the_same() {
    let Some(mut renderer) = viewer::test_renderer("orthographic_photo") else { return };
    let mut text = String::from("; filament_colour = #E8702A\nM83\n");
    for layer in 1..=20 {
        let z = layer as f32 * 0.2;
        text += &format!("; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42\nG1 X100 Y100\n");
        for i in 1..=80 {
            text += &format!("G1 X{:.2} E.02\n", 100. + i as f32 * 0.4);
        }
    }
    let toolpath = gcode::parse(&text).unwrap();
    let camera = Camera { target: Vec3::new(116., 100., 2.), distance: 900., ..Camera::default() };
    let flat = Camera { orthographic: true, ..camera.clone() };

    let built = toolpath.build(renderer.device(), &Default::default());
    assert!(built.gpu.lod.is_some());
    renderer.set_toolpath(&built.gpu);
    let simple = renderer.render(SIZE, SIZE, &flat);
    renderer.set_toolpath_lod(false);
    let full = renderer.render(SIZE, SIZE, &flat);
    let far = simple.iter().zip(&full).filter(|(a, b)| a.abs_diff(**b) > 24).count();
    assert!(far < 40, "{far} каналів відрізняються");

    let photo = toolpath.build_photo(renderer.device());
    renderer.set_toolpath(&photo.gpu);
    renderer.set_photo(Some(Default::default()));
    let a = renderer.render(SIZE, SIZE, &camera);
    renderer.set_photo(None);
    renderer.set_photo(Some(Default::default()));
    assert!(a == renderer.render(SIZE, SIZE, &flat), "«Фото» малюється з перспективою");
}
