//! Шлях «G-code → буфери Preview і “Фото”» без вікна; опис — docs/TESTING.md.
//! `load_bench <файл.gcode> [повторів]` — розбір, звичайні шари, «Фото», потім обидва буфери разом,
//! як робить вхід у «Перегляд» із «Фото», мс.
//! `load_bench <файл.gcode> peak one|both` — найбільша пам’ять процесу (Linux): буфери по черзі чи разом.
//! `load_bench <файл.gcode> frames [photo] [slider]` — час кадру 1920×1200: обертання або повзунок шарів.
use std::time::{Duration, Instant};
use viewer::ToolpathGpuExt as _;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn both(toolpath: &gcode::Toolpath, device: &viewer::wgpu::Device) -> [viewer::BuiltToolpath; 2] {
    std::thread::scope(|scope| {
        let photo = scope.spawn(|| toolpath.build_photo(device));
        [toolpath.build(device, &gcode::ViewOptions::default()), photo.join().unwrap()]
    })
}

fn peak(r: &viewer::Renderer, path: &str, together: bool) {
    let t = gcode::parse_file(path).unwrap();
    let kept = if together {
        both(&t, r.device())
    } else {
        [t.build(r.device(), &gcode::ViewOptions::default()), t.build_photo(r.device())]
    };
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = |key: &str| status.lines().find(|l| l.starts_with(key)).unwrap_or("немає").to_owned();
    println!("{} {} валиків {}", line("VmHWM"), line("VmRSS"), kept[1].gpu.total_instances);
}

/// Кадри після 25 мс простою, як між подіями миші.
fn frames(mut r: viewer::Renderer, path: &str, photo: bool, slider: bool) {
    let t = gcode::parse_file(path).unwrap();
    let b = if photo { t.build_photo(r.device()) } else { t.build(r.device(), &gcode::ViewOptions::default()) };
    r.set_toolpath(&b.gpu);
    if photo {
        let table = viewer::MaterialTable::builtin();
        let material = table.resolve(table.default, [0.85; 3]);
        r.set_photo(Some(viewer::PhotoSettings { materials: vec![material], ..Default::default() }));
    }
    r.set_all_layers_visible();
    r.set_show_bed(true);
    let (lo, hi) = t.bounds().unwrap();
    let mut camera = viewer::Camera::default();
    let (w, h) = (1920, 1200);
    camera.frame_scene(lo, hi, w as f32 / h as f32);
    let mut times = Vec::new();
    for k in 0..45 {
        std::thread::sleep(Duration::from_millis(25));
        if slider {
            r.set_visible_layers(0..t.layer_count().saturating_sub(1 + k * 3).max(1));
        } else {
            camera.orbit(4., 1.);
        }
        let started = Instant::now();
        r.submit_frame(w, h, &camera).unwrap();
        while r.has_pending_frame() {
            r.wait_frame(Duration::from_secs(1)).unwrap();
        }
        if k >= 5 {
            times.push(ms(started.elapsed()));
        }
    }
    times.sort_by(f64::total_cmp);
    println!("кадр: min {:.1} p50 {:.1} p90 {:.1}", times[0], times[20], times[36]);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |word: &str| args.iter().skip(2).any(|a| a == word);
    let path = args.get(1).expect("load_bench <файл.gcode> [повторів]");
    let r = viewer::Renderer::new().expect("GPU");
    if has("frames") {
        return frames(r, path, has("photo"), has("slider"));
    }
    if has("peak") {
        return peak(&r, path, has("both"));
    }
    println!("розбір,шари,фото,разом");
    for _ in 0..args.get(2).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let started = Instant::now();
        let t = gcode::parse_file(path).unwrap();
        let parse = started.elapsed();
        let started = Instant::now();
        let view = t.build(r.device(), &gcode::ViewOptions::default());
        let build = started.elapsed();
        drop(view);
        let started = Instant::now();
        drop(t.build_photo(r.device()));
        let photo = started.elapsed();
        let started = Instant::now();
        let kept = both(&t, r.device());
        let together = started.elapsed();
        drop(kept);
        println!("{:.0},{:.0},{:.0},{:.0}", ms(parse), ms(build), ms(photo), ms(together));
    }
}
