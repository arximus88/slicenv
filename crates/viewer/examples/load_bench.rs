//! Замір шляху «G-code → буфери Preview і “Фото”» без вікна (docs/research/v020-perf.md).
//! `load_bench <файл.gcode> [повторів] [hash]` — рядок CSV на повтор, мс; `hash` — ще й
//! контрольні суми розбору та інстансів, щоб порівняти дві збірки побітово.
use std::time::Instant;
use viewer::ToolpathGpuExt as _;

struct Fnv(u64);
impl Fnv {
    fn add(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(0x100000001b3).rotate_left(23);
    }
    fn f(&mut self, v: f32) {
        self.add(u64::from(v.to_bits()));
    }
}

fn hash_toolpath(t: &gcode::Toolpath) -> u64 {
    let mut h = Fnv(0xcbf29ce484222325);
    for s in &t.segments {
        for v in [s.from.x, s.from.y, s.from.z, s.to.x, s.to.y, s.to.z, s.width, s.height, s.feedrate, s.extruded, s.time] {
            h.f(v);
        }
        h.add(s.role as u64 | (s.tool as u64) << 8 | (s.fan as u64) << 16 | (s.accel as u64) << 24 | (s.temp as u64) << 40 | (s.is_extrusion as u64) << 56);
    }
    for m in &t.markers {
        for v in [m.pos.x, m.pos.y, m.pos.z, m.width, m.height] {
            h.f(v);
        }
        h.add(m.kind as u64 | u64::from(m.segment) << 8);
    }
    for l in &t.layers {
        h.f(l.z);
        h.f(l.height);
        h.add(l.segment_range.start as u64);
        h.add(l.segment_range.end as u64);
        h.add(l.time_estimate.map_or(0, |d| d.as_nanos() as u64));
    }
    for b in format!("{:?} {:?}", t.estimate, t.filament).bytes() {
        h.add(u64::from(b));
    }
    let mut c: Vec<_> = t.stats.config.iter().collect();
    c.sort();
    for b in format!("{c:?} {:?} {:?}", t.stats.total_estimated_time, t.stats.total_filament_length_mm).bytes() {
        h.add(u64::from(b));
    }
    h.0
}

fn hash_photo(p: &viewer::photo::bead::PhotoInstances) -> u64 {
    let mut h = Fnv(1);
    for i in &p.instances {
        for v in i.from.iter().chain(&i.to).chain(&i.color).chain([&i.width, &i.height]).chain(&i.side_from).chain(&i.side_to) {
            h.f(*v);
        }
        h.add(u64::from(i.caps));
    }
    for &s in p.instance_segment.iter().chain(&p.travel_segment) {
        h.add(u64::from(s));
    }
    for r in p.layer_ranges.iter().chain(&p.travel_layer_ranges) {
        h.add(u64::from(r.start) << 32 | u64::from(r.end));
    }
    for v in &p.travel_vertices {
        v.pos.iter().chain(&v.color).for_each(|f| h.f(*f));
    }
    h.0
}

/// Вміст GPU-буферів (інстанси, LOD і його `cover`): копія в буфер читання.
fn hash_gpu(r: &viewer::Renderer, b: &viewer::BuiltToolpath) -> u64 {
    use viewer::wgpu;
    let mut h = Fnv(2);
    let mut buffers = vec![&b.gpu.instance_buffer];
    if let Some(l) = &b.gpu.lod {
        buffers.push(&l.buffer);
        l.cover.iter().for_each(|&c| h.add(u64::from(c)));
    }
    b.instance_segment.iter().chain(&b.travel_segment).for_each(|&c| h.add(u64::from(c)));
    for src in buffers {
        let dst = r.device().create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: src.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut e = r.device().create_command_encoder(&Default::default());
        e.copy_buffer_to_buffer(src, 0, &dst, 0, src.size());
        r.queue().submit([e.finish()]);
        dst.slice(..).map_async(wgpu::MapMode::Read, |m| m.unwrap());
        r.device().poll(wgpu::PollType::wait_indefinitely()).unwrap();
        for w in dst.slice(..).get_mapped_range().unwrap().as_chunks::<4>().0 {
            h.add(u64::from(u32::from_le_bytes(*w)));
        }
    }
    h.0
}

fn cpu() -> f64 {
    // utime + stime процесу, мс (/proc/self/stat, тік 10 мс).
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let f: Vec<_> = s.rsplit(')').next().unwrap_or("").split_whitespace().collect();
    f.get(11..13).map_or(0.0, |v| v.iter().filter_map(|x| x.parse::<f64>().ok()).sum::<f64>() * 10.0)
}

/// Кадри орбіти загального плану 1920×1200 після 25 мс простою (як між подіями миші).
fn frames(mut r: viewer::Renderer, path: &str) {
    let t = gcode::parse_file(path).unwrap();
    // `slider` — рух повзунка шарів замість орбіти: у «Фото» це перемальовує тіньові карти.
    let slider = std::env::args().any(|v| v == "slider");
    let photo = std::env::args().any(|v| v == "photo");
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
    let mut ms = Vec::new();
    for k in 0..45 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        if slider {
            r.set_visible_layers(0..t.layer_count() - 1 - k * 3);
        } else {
            camera.orbit(4., 1.);
        }
        let s = Instant::now();
        r.submit_frame(w, h, &camera).unwrap();
        while r.has_pending_frame() {
            r.wait_frame(std::time::Duration::from_secs(1)).unwrap();
        }
        if k >= 5 {
            ms.push(s.elapsed().as_secs_f64() * 1e3);
        }
    }
    ms.sort_by(f64::total_cmp);
    println!(
        "кадр мс: min {:.1} p50 {:.1} p90 {:.1}; LOD {:?} з {}; розмір лінії перельотів {} шт",
        ms[0], ms[20], ms[36], b.gpu.lod.as_ref().map(|l| l.count), b.gpu.total_instances, b.gpu.travel_count / 2
    );
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n: usize = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(1);
    let hash = a.iter().any(|v| v == "hash");
    let r = viewer::Renderer::new().expect("GPU");
    if a.iter().any(|v| v == "frames") {
        return frames(r, &a[1]);
    }
    println!("parse,build,photo_cpu,photo_all,total_photo_path,cpu_parse,cpu_build,cpu_photo");
    for _ in 0..n {
        let c0 = cpu();
        let t0 = Instant::now();
        let t = gcode::parse_file(&a[1]).unwrap();
        let parse = t0.elapsed();
        let c1 = cpu();
        let t1 = Instant::now();
        let b = t.build(r.device(), &gcode::ViewOptions::default());
        let build = t1.elapsed();
        let c2 = cpu();
        let t2 = Instant::now();
        let p = t.build_photo(r.device());
        let photo = t2.elapsed();
        let total = t0.elapsed();
        let c3 = cpu();
        // Окремо від GPU: лише CPU-частина інстансів «Фото».
        let t3 = Instant::now();
        let pi = if hash { viewer::photo::bead::instances(&t) } else { Default::default() };
        let photo_cpu = t3.elapsed();
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        println!("{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0}", ms(parse), ms(build), ms(photo_cpu), ms(photo), ms(total), c1 - c0, c2 - c1, c3 - c2);
        if hash {
            println!(
                "hash сегментів {} toolpath {:016x} photo {:016x} gpu_build {:016x} gpu_photo {:016x} instances {}",
                t.segments.len(),
                hash_toolpath(&t),
                hash_photo(&pi),
                hash_gpu(&r, &b),
                hash_gpu(&r, &p),
                b.gpu.total_instances
            );
        }
    }
}
