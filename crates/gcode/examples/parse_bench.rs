//! Лише розбір: `parse_bench <файл> [повторів]`, мс.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    for _ in 0..a.get(2).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let t = std::time::Instant::now();
        let s = std::fs::read_to_string(&a[1]).unwrap();
        let read = t.elapsed();
        let p = gcode::parse(&s).unwrap();
        println!("read {:.0} parse {:.0} сегментів {}", read.as_secs_f64() * 1e3, (t.elapsed() - read).as_secs_f64() * 1e3, p.segments.len());
    }
}
