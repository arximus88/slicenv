//! Тести CPU-рендера `render_view` / `pick` (IDEAS п. 15): куб у відомій позиції,
//! очікувані проєкції видів, перекриття ближчим об’єктом, порожній кут, ліміти.
mod common;

use mcp::render;
use mcp::session::*;
use mcp::Session;
use serde_json::{Value, json};

fn open(allow_edit: bool) -> (Session, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut s = Session::new(allow_edit);
    s.open_project(OpenArgs {
        path: path.to_str().unwrap().into(),
    })
    .unwrap();
    (s, dir)
}

fn args<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

/// Піксель точки за опублікованою камерою кадру — той самий контракт, що й у агента.
fn pixel_of(camera: &Value, p: [f64; 3]) -> (u32, u32) {
    let v = |key: &str| {
        let a = camera[key].as_array().unwrap();
        [
            a[0].as_f64().unwrap(),
            a[1].as_f64().unwrap(),
            a[2].as_f64().unwrap(),
        ]
    };
    let (t, r, u) = (v("target_mm"), v("right"), v("up"));
    let d = [p[0] - t[0], p[1] - t[1], p[2] - t[2]];
    let dot = |a: [f64; 3]| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
    let ppm = camera["px_per_mm"].as_f64().unwrap();
    let size = camera["size_px"].as_f64().unwrap();
    let sx = dot(r) * ppm + size / 2.0;
    let sy = size / 2.0 - dot(u) * ppm;
    (
        sx.floor().clamp(0.0, size - 1.0) as u32,
        sy.floor().clamp(0.0, size - 1.0) as u32,
    )
}

/// `render_view` і `pick` з однаковими параметрами кадру.
fn render_and_pick(
    s: &mut Session,
    frame: Value,
    point: [f64; 3],
) -> (Value, Value) {
    let render = s.render_view(args(frame.clone())).unwrap();
    let (x, y) = pixel_of(&render["camera"], point);
    let mut pick = frame;
    pick["x"] = json!(x);
    pick["y"] = json!(y);
    (render, s.pick(args(pick)).unwrap())
}

fn decode_png(render: &Value) -> (u32, u32, Vec<u8>) {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(render["image_base64"].as_str().unwrap())
        .unwrap();
    let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    (info.width, info.height, buf)
}

fn close(a: &Value, expected: [f64; 3], eps: f64) {
    let got = a.as_array().unwrap();
    for (g, e) in got.iter().zip(expected) {
        assert!(
            (g.as_f64().unwrap() - e).abs() < eps,
            "точка {got:?} не близька до {expected:?}"
        );
    }
}

/// Точка з pick: `exact` — вісь грані (промінь влучає в площину точно), `loose` — у площині
/// грані, де центр пікселя може бути до півтора міліметрів від запитаної точки.
fn assert_point(pick: &Value, exact: [(usize, f64); 1], loose: [(usize, f64); 2]) {
    let point = pick["point_mm"].as_array().unwrap();
    for (axis, expected) in exact {
        let got = point[axis].as_f64().unwrap();
        assert!(
            (got - expected).abs() < 1e-3,
            "вісь {axis} очікувалась {expected}, отримано {got} ({pick})"
        );
    }
    for (axis, expected) in loose {
        let got = point[axis].as_f64().unwrap();
        assert!(
            (got - expected).abs() < 1.5,
            "вісь {axis} очікувалась ~{expected}, отримано {got} ({pick})"
        );
    }
}

#[test]
fn top_view_covers_cubes_and_pick_returns_the_surface() {
    let (mut s, _dir) = open(false);
    // Куб 1: 20 мм у x 30–50, y 40–60, z 0–20; куб 2: 10 мм у x 100–110, y 40–50.
    let (render, pick) = render_and_pick(
        &mut s,
        json!({"plate": 1, "view": "top", "size": 256}),
        [40.0, 50.0, 10.0],
    );
    assert_eq!(render["size_px"], 256);
    assert_eq!(render["view"], "top");
    assert_eq!(render["triangles"], 24);
    assert!(render["render_ms"].as_u64().is_some(), "час рендера в меті");
    assert_eq!(render["bed_mm"]["max"], json!([256.0, 256.0]), "стіл без профілів — 256 мм");
    assert_eq!(render["objects"].as_array().unwrap().len(), 2);
    assert_eq!(render["objects"][0]["color"], "#00AE42", "типовий колір моделі");
    assert_eq!(render["camera"]["projection"], "orthographic");

    let (w, h, rgb) = decode_png(&render);
    assert_eq!((w, h), (256, 256));
    let px = |x: u32, y: u32| rgb[((y * 256 + x) * 3) as usize..][..3].to_vec();
    // Центр куба 1 — зелена модель (ламберт), порожній кут — темне синє тло.
    let (x, y) = pixel_of(&render["camera"], [40.0, 50.0, 10.0]);
    let object = px(x, y);
    assert!(
        object[1] > object[0] && object[1] > object[2],
        "піксель куба не зелений: {object:?}"
    );
    let (x, y) = pixel_of(&render["camera"], [250.0, 250.0, 0.0]);
    let background = px(x, y);
    assert!(background[2] > background[1], "тло не темносинє: {background:?}");

    // Pick у центр куба 1: вид згори, найближча поверхня — верх (z = 20).
    assert_eq!(pick["hit"], true, "{pick}");
    assert_eq!(pick["object"], 1);
    assert_eq!(pick["name"], "cube1");
    assert_point(&pick, [(2, 20.0)], [(0, 40.0), (1, 50.0)]);
    close(&pick["normal"], [0.0, 0.0, 1.0], 1e-4);

    // Порожній кут: порожньо, але промінь показує точку на столі.
    let (render, pick) = render_and_pick(
        &mut s,
        json!({"plate": 1, "view": "top", "size": 256}),
        [200.0, 128.0, 0.0],
    );
    let _ = render;
    assert_eq!(pick["hit"], false, "{pick}");
    close(&pick["bed_point_mm"], [200.0, 128.0, 0.0], 1.5);

    // Куб 2 теж під своїм місцем.
    let (_, pick) = render_and_pick(
        &mut s,
        json!({"plate": 1, "view": "top", "size": 256}),
        [105.0, 45.0, 0.0],
    );
    assert_eq!(pick["object"], 2, "{pick}");
    assert_point(&pick, [(2, 10.0)], [(0, 105.0), (1, 45.0)]);
}

#[test]
fn named_views_give_expected_projections() {
    let (mut s, _dir) = open(false);
    // Спереду (з −Y): промінь упирається в передню грань куба 1 (y = 40).
    let (_, pick) = render_and_pick(
        &mut s,
        json!({"view": "front", "size": 256}),
        [40.0, 50.0, 10.0],
    );
    assert_eq!(pick["hit"], true, "{pick}");
    assert_eq!(pick["object"], 1);
    assert_point(&pick, [(1, 40.0)], [(0, 40.0), (2, 10.0)]);
    close(&pick["normal"], [0.0, -1.0, 0.0], 1e-4);

    // Справа (з +X): бокова грань x = 50.
    let (_, pick) = render_and_pick(
        &mut s,
        json!({"view": "right", "size": 256}),
        [45.0, 50.0, 10.0],
    );
    assert_eq!(pick["object"], 1, "{pick}");
    assert_point(&pick, [(0, 50.0)], [(1, 50.0), (2, 10.0)]);

    // Зліва (з −X): бокова грань x = 30.
    let (_, pick) = render_and_pick(
        &mut s,
        json!({"view": "left", "size": 256}),
        [45.0, 50.0, 10.0],
    );
    assert_eq!(pick["object"], 1, "{pick}");
    assert_point(&pick, [(0, 30.0)], [(1, 50.0), (2, 10.0)]);

    // Ізометрія (ракурс застосунку) і довільний ракурс теж підходять для pick.
    let (_, pick) = render_and_pick(
        &mut s,
        json!({"view": "iso", "size": 256}),
        [40.0, 50.0, 10.0],
    );
    assert_eq!(pick["object"], 1, "{pick}");
    let (_, pick) = render_and_pick(
        &mut s,
        json!({"azimuth_deg": -60.0, "elevation_deg": 20.0, "size": 256}),
        [40.0, 50.0, 10.0],
    );
    assert_eq!(pick["object"], 1, "{pick}");
    assert!(pick["point_mm"].as_array().unwrap().iter().all(|v| v.as_f64().unwrap() >= 0.0));
}

#[test]
fn nearer_object_overshadows_the_farther_one() {
    let (mut s, _dir) = open(true);
    // Куб 2 (10 мм) → x 45–55, y 45–55: перекриває частину куба 1 (x 30–50, y 40–60).
    s.transform_object(args(json!({"object": 2, "translate": [-55.0, 5.0, 0.0]})))
        .unwrap();
    // У перекритті згори ближчий верх куба 1 (z = 20 проти z = 10).
    let (_, pick) = render_and_pick(&mut s, json!({"view": "top", "size": 256}), [40.0, 50.0, 5.0]);
    assert_eq!(pick["object"], 1, "ближчий зверху перекриває: {pick}");
    // Позаду межі куба 1 (x > 50) видно саме куб 2.
    let (_, pick) = render_and_pick(&mut s, json!({"view": "top", "size": 256}), [52.0, 50.0, 5.0]);
    assert_eq!(pick["object"], 2, "{pick}");
    // Спереду передня грань куба 1 (y = 40) закриває куб 2 (y = 45).
    let (_, pick) = render_and_pick(&mut s, json!({"view": "front", "size": 256}), [47.0, 50.0, 5.0]);
    assert_eq!(pick["object"], 1, "спереду ближчий куб 1 перекриває: {pick}");
    assert_point(&pick, [(1, 40.0)], [(0, 47.0), (2, 5.0)]);
}

#[test]
fn limits_and_clear_errors() {
    let (mut s, dir) = open(false);
    for (bad, expect) in [
        (json!({"size": 1025}), "від 64 до 1024"),
        (json!({"size": 10}), "від 64 до 1024"),
        (json!({"plate": 7}), "немає пластини 7"),
        (json!({"view": "top", "azimuth_deg": 30.0}), "або view, або"),
        (json!({"elevation_deg": 91.0}), "від −90 до 90"),
    ] {
        let err = s.render_view(args(bad.clone())).unwrap_err();
        assert!(err.to_string().contains(expect), "{bad}: {err:#}");
    }
    // Заборонене розширення і неіснуючий файл.
    let err = s
        .render_view(args(json!({"path": dir.path().join("x.gcode").to_str().unwrap()})))
        .unwrap_err();
    assert!(err.to_string().contains("3mf"), "{err:#}");
    let err = s
        .render_view(args(json!({"path": dir.path().join("немає.3mf").to_str().unwrap()})))
        .unwrap_err();
    assert!(err.to_string().contains("не вдалося відкрити"), "{err:#}");
    // Піксель поза кадром.
    let err = s
        .pick(args(json!({"x": 5000, "y": 0, "size": 256})))
        .unwrap_err();
    assert!(err.to_string().contains("поза кадром"), "{err:#}");

    // Ліміт трикутників: 1 000 001 вироджених трикутників — зрозуміла помилка.
    let mut project = project::Project::default();
    project.add_plate("").unwrap();
    let mesh = project::IndexedMesh {
        positions: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
        triangles: vec![[0, 1, 2]; render::MAX_TRIANGLES + 1],
        ..Default::default()
    };
    project.objects.push(project::Object {
        id: 1,
        name: "важкий".into(),
        volumes: vec![project::Volume {
            name: "part".into(),
            mesh: std::sync::Arc::new(mesh),
            ..Default::default()
        }],
        instances: vec![project::Instance::default()],
        ..Default::default()
    });
    project.sync_plates();
    let mut heavy =
        Session::from_project(project, dir.path().join("важкий.3mf"), false, false);
    let err = heavy.render_view(args(json!({"view": "top"}))).unwrap_err();
    assert!(err.to_string().contains("трикутників"), "{err:#}");
}

#[test]
fn path_renders_read_only_and_session_stays() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = common::write_fixture(dir.path());
    // Без відкритого проєкту шлях працює сам.
    let mut s = Session::new(false);
    let render = s
        .render_view(args(json!({"path": fixture.to_str().unwrap(), "view": "top", "size": 128})))
        .unwrap();
    assert_eq!(render["objects"].as_array().unwrap().len(), 2);
    assert_eq!(render["source"], json!(fixture));
    assert!(
        s.project_summary().unwrap_err().to_string().contains("open_project"),
        "проєкт не відкривався"
    );
    let mut pick = json!({"path": fixture.to_str().unwrap(), "view": "top", "size": 128});
    let (x, y) = pixel_of(&render["camera"], [40.0, 50.0, 10.0]);
    pick["x"] = json!(x);
    pick["y"] = json!(y);
    let pick = s.pick(args(pick)).unwrap();
    assert_eq!(pick["hit"], true, "{pick}");
    assert_eq!(pick["object"], 1);

    // Відкритий проєкт не змінюється від кадру за шляхом.
    let (mut s, _dir) = open(false);
    let before = s.project_summary().unwrap();
    s.render_view(args(json!({"path": fixture.to_str().unwrap(), "view": "top", "size": 128})))
        .unwrap();
    assert_eq!(s.project_summary().unwrap(), before);
}

#[test]
fn renders_100k_triangles_quickly() {
    // Сфера 200 × 250 сегментів — 100 000 трикутників, як просить IDEAS п. 15.
    let (rings, segs) = (200usize, 250usize);
    let mut positions = Vec::new();
    for i in 0..=rings {
        let phi = std::f64::consts::PI * i as f64 / rings as f64;
        for j in 0..=segs {
            let theta = 2.0 * std::f64::consts::PI * j as f64 / segs as f64;
            positions.push([
                10.0 * phi.sin() * theta.cos() + 128.0,
                10.0 * phi.sin() * theta.sin() + 128.0,
                10.0 * phi.cos() + 10.0,
            ]);
        }
    }
    let at = |i: usize, j: usize| (i * (segs + 1) + j) as u32;
    let mut triangles = Vec::with_capacity(rings * segs * 2);
    for i in 0..rings {
        for j in 0..segs {
            triangles.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
            triangles.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    let mut project = project::Project::default();
    project.add_plate("").unwrap();
    project.objects.push(project::Object {
        id: 1,
        name: "сфера".into(),
        volumes: vec![project::Volume {
            name: "part".into(),
            mesh: std::sync::Arc::new(project::IndexedMesh {
                positions,
                triangles,
                ..Default::default()
            }),
            ..Default::default()
        }],
        instances: vec![project::Instance::default()],
        ..Default::default()
    });
    project.sync_plates();
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::from_project(project, dir.path().join("сфера.3mf"), false, false);
    let render = s
        .render_view(args(json!({"view": "iso", "size": 768})))
        .unwrap();
    assert_eq!(render["triangles"], 100_000);
    let ms = render["render_ms"].as_u64().unwrap();
    eprintln!("render_view 100k △, 768 px: {ms} мс");
    let (_, _, rgb) = decode_png(&render);
    let object_pixels = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|p| p[1] > p[0] && p[1] > p[2])
        .count();
    assert!(object_pixels > 1000, "модель не в кадрі: {object_pixels} пікселів");
}
