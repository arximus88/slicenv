//! Стенд згладжування «Фото»: синтетична хвиляста трубка з тонкими шарами й кілька
//! ракурсів (зсередини під ковзним кутом, загальний, середній план, дрібні шари здалеку).
//! Пише PNG кожного ракурсу й час кадру (медіана), без застосунку:
//!
//! ```sh
//! cargo run --release -p viewer --example photo_aa -- /tmp/aa [--size 1300x900] [--ss 2]
//!     [--layer 0.08] [--views inside,wall,overview,medium,far] [--frames N] [--png]
//!     [--tag назва] [--write-gcode tube.gcode] [--shape tube|flower]
//!     [--material basic|translucent|petg|matte] [--color RRGGBB] [--color2 RRGGBB]
//! ```
//! `--shape flower` — «квітка»: п’ять пелюсток із кривиною в плані, поворот за висотою й
//! груба полілінія (хорди 0.5–2 мм, як дає рушій на органічних формах); між пелюстками —
//! справжні гострі кути (злам > 40°). Ракурси для неї: `overview`, `medium`, `close`.
//! `--ss k` — суперсемплінг для порівняння: кадр у k раз більший, зменшений фільтром на CPU.
//! `--frames N` — накопичення N кадрів (як у в’юпорті, коли камера стоїть); 0 — лише
//! перший кадр. `--png` — через `render_photo_png` (як «Зберегти зображення…»).
//! `--write-gcode` — лише записати G-code трубки (щоб відкрити його в застосунку).

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context as _, Result};
use glam::Vec3;
use viewer::{Camera, MaterialTable, PhotoSettings, Stage, ToolpathGpuExt as _};

/// Хвиляста трубка зі стінкою з двох периметрів.
fn tube_gcode(layer: f32, height: f32) -> String {
    let mut out = String::from("G90\nM83\n");
    let (cx, cy) = (128.0f32, 128.0f32);
    let layers = (height / layer).round() as usize;
    const CHORDS: usize = 720;
    for l in 0..layers {
        let z = layer * (l + 1) as f32;
        let _ = writeln!(out, ";LAYER_CHANGE\n;Z:{z:.3}\n;HEIGHT:{layer}\nG1 Z{z:.3} F600");
        let radius = |a: f32, inset: f32| 9.0 + 0.8 * (3.0 * a + z * 0.25).sin() + 1.2 * (z * 0.3).sin() + inset;
        let rings: Vec<(f32, &str)> = vec![(0.42, "Outer wall"), (0.0, "Inner wall")];
        for (inset, feature) in rings {
            let _ = writeln!(out, "; FEATURE: {feature}\n; LINE_WIDTH: 0.42");
            for k in 0..=CHORDS {
                let a = std::f32::consts::TAU * k as f32 / CHORDS as f32;
                let r = radius(a, inset);
                let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
                if k == 0 {
                    let _ = writeln!(out, "G0 X{x:.3} Y{y:.3} F12000");
                } else {
                    let _ = writeln!(out, "G1 X{x:.3} Y{y:.3} E0.01 F6000");
                }
            }
        }
    }
    out
}

/// «Квітка»: стінка з двох периметрів, п’ять пелюсток, поворот за висотою. Кожна хорда
/// 0.5–2 мм (псевдовипадково), тож на кривій сусідні сегменти розходяться на ±3–15°; у
/// впадинах між пелюстками (|sin| → 0) — гострий злам.
fn flower_gcode(layer: f32, height: f32) -> String {
    let mut out = String::from("G90\nM83\n");
    let (cx, cy) = (128.0f32, 128.0f32);
    let layers = (height / layer).round() as usize;
    let tau = std::f32::consts::TAU;
    let hash = |i: u32| {
        let mut x = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
        x ^= x >> 15;
        x = x.wrapping_mul(0x2C1B_3C6D);
        x ^= x >> 12;
        (x & 0xffff) as f32 / 65535.0
    };
    for l in 0..layers {
        let z = layer * (l + 1) as f32;
        let _ = writeln!(out, ";LAYER_CHANGE\n;Z:{z:.3}\n;HEIGHT:{layer}\nG1 Z{z:.3} F600");
        let twist = z * 0.04;
        // Пелюстки ширшають догори, як у вази-квітки.
        let bulge = 1.0 + 0.35 * (z / height * std::f32::consts::PI).sin();
        let radius = |a: f32, inset: f32| 8.0 * bulge + 3.0 * (2.5 * (a - twist)).sin().abs() + inset;
        // Кути вершин спільні для обох периметрів (рушій дає схожу, але не однакову сітку).
        let mut angles = vec![0.0f32];
        let mut k = 0u32;
        while *angles.last().unwrap() < tau {
            let a = *angles.last().unwrap();
            let chord = 0.5 + 1.5 * hash(k.wrapping_add(l as u32 * 977));
            k += 1;
            angles.push((a + chord / radius(a, 0.0)).min(tau));
            if angles.last() == Some(&tau) {
                break;
            }
        }
        for (inset, feature) in [(0.0f32, "Outer wall"), (-0.42, "Inner wall")] {
            let _ = writeln!(out, "; FEATURE: {feature}\n; LINE_WIDTH: 0.42");
            for (i, &a) in angles.iter().enumerate() {
                let r = radius(a, inset);
                let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
                if i == 0 {
                    let _ = writeln!(out, "G0 X{x:.3} Y{y:.3} F12000");
                } else {
                    let _ = writeln!(out, "G1 X{x:.3} Y{y:.3} E0.01 F6000");
                }
            }
        }
    }
    out
}

/// Восьмикутна призма: злам 45° на вершинах (косий стик, але вище порогу згладжування —
/// кут має лишитись гострим), кожна грань розбита на три сегменти без зламу.
fn octagon_gcode(layer: f32, height: f32) -> String {
    let mut out = String::from("G90\nM83\n");
    let (cx, cy) = (128.0f32, 128.0f32);
    let layers = (height / layer).round() as usize;
    for l in 0..layers {
        let z = layer * (l + 1) as f32;
        let _ = writeln!(out, ";LAYER_CHANGE\n;Z:{z:.3}\n;HEIGHT:{layer}\nG1 Z{z:.3} F600");
        for (inset, feature) in [(0.0f32, "Outer wall"), (-0.42, "Inner wall")] {
            let _ = writeln!(out, "; FEATURE: {feature}\n; LINE_WIDTH: 0.42");
            let corner = |k: usize| {
                let a = std::f32::consts::TAU * (k % 8) as f32 / 8.0 + 0.2;
                let r = 10.0 + inset;
                glam::Vec2::new(cx + r * a.cos(), cy + r * a.sin())
            };
            let p0 = corner(0);
            let _ = writeln!(out, "G0 X{:.3} Y{:.3} F12000", p0.x, p0.y);
            for k in 0..8 {
                let (a, b) = (corner(k), corner(k + 1));
                for j in 1..=3 {
                    let p = a.lerp(b, j as f32 / 3.0);
                    let _ = writeln!(out, "G1 X{:.3} Y{:.3} E0.01 F6000", p.x, p.y);
                }
            }
        }
    }
    out
}

/// Камера з ока в точку.
fn look(c: &mut Camera, eye: Vec3, target: Vec3) {
    let d = eye - target;
    c.target = target;
    c.distance = d.length();
    c.pitch = (d.z / c.distance).asin();
    c.yaw = d.y.atan2(d.x);
}

fn view(name: &str, lo: Vec3, hi: Vec3) -> Camera {
    let mut c = Camera::default();
    let center = (lo + hi) * 0.5;
    match name {
        // Як на знімку власника: око всередині трубки біля верху, погляд уздовж осі вниз,
        // стінка під ковзним кутом.
        "inside" => {
            let eye = Vec3::new(center.x + 6.5, center.y - 1.0, hi.z - 6.0);
            look(&mut c, eye, Vec3::new(center.x - 4.0, center.y + 1.0, lo.z + 4.0));
        }
        // Ще ближче: око за ~1 мм від стінки, погляд уздовж неї під ковзним кутом.
        "wall" => {
            let eye = Vec3::new(center.x + 7.6, center.y, center.z + 6.0);
            look(&mut c, eye, Vec3::new(center.x + 4.0, center.y + 9.0, center.z - 4.0));
        }
        "overview" => {
            c.frame_tight(lo, hi);
            c.yaw = -60f32.to_radians();
            c.pitch = 25f32.to_radians();
        }
        "medium" => {
            c.target = Vec3::new(center.x, lo.y + 1.0, center.z);
            c.yaw = -80f32.to_radians();
            c.pitch = 12f32.to_radians();
            c.distance = 28.0;
        }
        // Дрібні шари здалеку майже на рівні ока: шар — 2–3 пікселі.
        "far" => {
            c.frame_tight(lo, hi);
            c.distance *= 0.7;
            c.yaw = -60f32.to_radians();
            c.pitch = 4f32.to_radians();
        }
        // Крупний план опуклої пелюстки збоку, трохи згори (відблиски вздовж шарів).
        "close" => {
            c.target = Vec3::new(center.x + 1.5, lo.y + 3.0, center.z + 2.0);
            c.yaw = -75f32.to_radians();
            c.pitch = 18f32.to_radians();
            c.distance = 16.0;
        }
        other => panic!("невідомий ракурс {other}"),
    }
    c
}

fn shape_gcode(shape: &str, layer: f32) -> String {
    match shape {
        "flower" => flower_gcode(layer, 19.6),
        "octagon" => octagon_gcode(layer, 12.0),
        _ => tube_gcode(layer, 30.0),
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().context("тека для PNG")?);
    let (mut w, mut h, mut ss, mut layer, mut frames, mut png) = (1300u32, 900u32, 1u32, 0.08f32, 0u32, false);
    let mut views = vec!["inside".to_string(), "wall".into(), "overview".into(), "medium".into(), "far".into()];
    let mut tag = String::from("base");
    let (mut shape, mut material) = (String::from("tube"), String::from("basic"));
    let mut color = [0.82f32, 0.82, 0.8];
    let mut color2 = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--size" => {
                let s = args.next().context("--size WxH")?;
                let (a, b) = s.split_once('x').context("--size WxH")?;
                (w, h) = (a.parse()?, b.parse()?);
            }
            "--ss" => ss = args.next().context("--ss")?.parse()?,
            "--layer" => layer = args.next().context("--layer")?.parse()?,
            "--frames" => frames = args.next().context("--frames")?.parse()?,
            "--png" => png = true,
            "--shape" => shape = args.next().context("--shape")?,
            "--material" => material = args.next().context("--material")?,
            "--color" => {
                let hex = u32::from_str_radix(&args.next().context("--color RRGGBB")?, 16)?;
                color = [16, 8, 0].map(|s| ((hex >> s) & 0xff) as f32 / 255.0);
            }
            // Другий колір двоколірної нитки (Dual Silk).
            "--color2" => {
                let hex = u32::from_str_radix(&args.next().context("--color2 RRGGBB")?, 16)?;
                color2 = Some([16, 8, 0].map(|s| ((hex >> s) & 0xff) as f32 / 255.0));
            }
            "--write-gcode" => {
                let path = args.next().context("--write-gcode шлях")?;
                std::fs::write(&path, shape_gcode(&shape, layer))?;
                return Ok(());
            }
            "--tag" => tag = args.next().context("--tag")?,
            "--views" => views = args.next().context("--views")?.split(',').map(str::to_string).collect(),
            other => anyhow::bail!("невідомий аргумент {other}"),
        }
    }
    std::fs::create_dir_all(&dir)?;
    let toolpath = gcode::parse(&shape_gcode(&shape, layer))?;
    let mut renderer = viewer::Renderer::new()?;
    eprintln!("{}", renderer.adapter_summary());
    let built = toolpath.build_photo(renderer.device());
    renderer.set_toolpath(&built.gpu);
    renderer.set_all_layers_visible();
    let table = MaterialTable::builtin();
    let preset = table.index_of(&material).with_context(|| format!("немає пресету {material}"))?;
    renderer.set_photo(Some(PhotoSettings {
        materials: vec![viewer::PhotoMaterial { color2, ..table.resolve(preset, color) }],
        stage: Stage::Floor,
        ..Default::default()
    }));
    let (lo, hi) = toolpath.bounds().context("порожньо")?;
    for name in &views {
        let camera = view(name, lo, hi);
        let (rw, rh) = (w * ss, h * ss);
        let mut times = Vec::new();
        let mut pixels = Vec::new();
        for _ in 0..7 {
            if png {
                let started = std::time::Instant::now();
                let data = renderer.render_photo_png(rw, rh, &camera)?;
                times.push(started.elapsed());
                pixels = data;
                continue;
            }
            pixels = renderer.render(rw, rh, &camera);
            let mut total = renderer.last_frame_time;
            for _ in 0..frames {
                pixels = renderer.render(rw, rh, &camera);
                total += renderer.last_frame_time;
            }
            // Час першого кадру (рух камери) і, з накопиченням, сума до збіжності.
            times.push(if frames > 0 { total } else { renderer.last_frame_time });
            // Скинути накопичення: інший кадр між повторами.
            let mut moved = camera.clone();
            moved.yaw += 0.3;
            let _ = renderer.render(rw, rh, &moved);
        }
        times.sort();
        let median: Duration = times[times.len() / 2];
        let image = if png {
            image::load_from_memory(&pixels)?.to_rgba8()
        } else {
            for px in pixels.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            image::RgbaImage::from_raw(rw, rh, pixels).context("розмір")?
        };
        let image = if ss > 1 {
            image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle)
        } else {
            image
        };
        let path = dir.join(format!("{name}-{tag}.png"));
        image.save(&path)?;
        println!("{name}\t{tag}\t{:.2} ms\t{}", median.as_secs_f64() * 1e3, path.display());
    }
    Ok(())
}
