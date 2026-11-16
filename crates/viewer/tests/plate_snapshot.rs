//! `Renderer::render_plate_view` (MCP `render_plate`): PNG потрібного розміру зі столом і моделлю.
use viewer::Mesh;

fn cube(lo: [f32; 3], side: f32) -> Mesh {
    let mut mesh = Mesh::default();
    let p = |x: f32, y: f32, z: f32| [lo[0] + x * side, lo[1] + y * side, lo[2] + z * side];
    let quads = [
        ([0., 0., 1.], [p(0., 0., 1.), p(1., 0., 1.), p(1., 1., 1.), p(0., 1., 1.)]),
        ([0., 0., -1.], [p(0., 0., 0.), p(0., 1., 0.), p(1., 1., 0.), p(1., 0., 0.)]),
        ([1., 0., 0.], [p(1., 0., 0.), p(1., 1., 0.), p(1., 1., 1.), p(1., 0., 1.)]),
        ([-1., 0., 0.], [p(0., 0., 0.), p(0., 0., 1.), p(0., 1., 1.), p(0., 1., 0.)]),
        ([0., 1., 0.], [p(0., 1., 0.), p(0., 1., 1.), p(1., 1., 1.), p(1., 1., 0.)]),
        ([0., -1., 0.], [p(0., 0., 0.), p(1., 0., 0.), p(1., 0., 1.), p(0., 0., 1.)]),
    ];
    for (n, [a, b, c, d]) in quads {
        mesh.positions.extend([a, b, c, a, c, d]);
        mesh.normals.extend([n; 6]);
    }
    mesh
}

fn decode(png: &[u8]) -> image::RgbaImage {
    image::load_from_memory(png).unwrap().to_rgba8()
}

#[test]
fn plate_snapshot_shows_bed_and_model() {
    let Some(mut renderer) = viewer::test_renderer("plate_snapshot_shows_bed_and_model") else {
        return;
    };
    renderer.set_model_color([1.0, 0.0, 0.0]);
    let empty = renderer
        .render_plate_view(&Mesh::default(), [0.0, 0.0], [256.0, 256.0], 256, true)
        .unwrap();
    let with_cube = renderer
        .render_plate_view(&cube([108.0, 108.0, 0.0], 40.0), [0.0, 0.0], [256.0, 256.0], 256, true)
        .unwrap();
    let iso = renderer
        .render_plate_view(&cube([108.0, 108.0, 0.0], 40.0), [0.0, 0.0], [256.0, 256.0], 320, false)
        .unwrap();
    let (empty, with_cube, iso) = (decode(&empty), decode(&with_cube), decode(&iso));
    assert_eq!(with_cube.dimensions(), (256, 256));
    assert_eq!(iso.dimensions(), (320, 320));
    // Згори куб у центрі столу: центр кадру червоний, на порожньому столі — ні.
    let red = |px: &image::Rgba<u8>| px[0] > 120 && px[1] < 80 && px[2] < 80;
    assert!(red(with_cube.get_pixel(128, 128)), "{:?}", with_cube.get_pixel(128, 128));
    assert!(!red(empty.get_pixel(128, 128)), "{:?}", empty.get_pixel(128, 128));
    // Тло непрозоре: це знімок в’юпорта, не мініатюра на прозорому тлі.
    assert!(empty.pixels().all(|px| px[3] == 255));
    assert_ne!(empty.get_pixel(128, 128), empty.get_pixel(2, 2), "стіл видно на тлі");
}
