//! Лише розбір, без GPU:
//! `parse_bench <файл.gcode> [повторів]` — час читання й розбору, мс;
//! `parse_bench hash <файл.gcode>…` — контрольна сума траєкторії (або помилка) кожного файлу,
//! щоб порівняти дві збірки побітово.

/// Траєкторія текстом: `Debug` чисел f32 точний, порядок конфігу сталий.
fn dump(t: &gcode::Toolpath) -> String {
    let config: std::collections::BTreeMap<_, _> = t.stats.config.iter().collect();
    let stats = gcode::GcodeStats { config: Default::default(), ..t.stats.clone() };
    format!("{:?}{:?}{:?}{:?}{:?}{stats:?}{config:?}", t.layers, t.segments, t.markers, t.estimate, t.filament)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "hash") {
        for path in &args[1..] {
            use std::hash::{Hash as _, Hasher as _};
            let text = gcode::parse_file(path).map_or_else(|e| format!("помилка: {:#}", e.root_cause()), |t| dump(&t));
            let mut h = std::hash::DefaultHasher::new();
            text.hash(&mut h);
            println!("{:016x} {} {path}", h.finish(), text.len());
        }
        return;
    }
    let path = args.first().expect("parse_bench <файл.gcode> [повторів]");
    for _ in 0..args.get(1).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let started = std::time::Instant::now();
        let text = std::fs::read_to_string(path).unwrap();
        let read = started.elapsed();
        let toolpath = gcode::parse(&text).unwrap();
        let parse = started.elapsed() - read;
        println!("читання {:.1} розбір {:.1} сегментів {}", read.as_secs_f64() * 1e3, parse.as_secs_f64() * 1e3, toolpath.segments.len());
    }
}
