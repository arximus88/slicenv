//! Відкриття 3MF: `load_3mf <файл> [повторів]` — мс і контрольна сума сіток (дві збірки мають
//! прочитати те саме). Опис — docs/TESTING.md.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = std::path::Path::new(args.get(1).expect("load_3mf <файл> [повторів]"));
    for _ in 0..args.get(2).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let started = std::time::Instant::now();
        let project = project::Project::load(path).unwrap();
        let ms = started.elapsed().as_secs_f64() * 1e3;
        let mut h = 0u64;
        let mut add = |v: u64| h = (h ^ v).wrapping_mul(0x100000001b3).rotate_left(17);
        for v in project.objects.iter().flat_map(|o| &o.volumes) {
            v.mesh.positions.iter().flatten().for_each(|x| add(x.to_bits()));
            v.mesh.triangles.iter().flatten().for_each(|&i| add(u64::from(i)));
            format!("{:?}", v.mesh.triangle_attributes).bytes().for_each(|b| add(u64::from(b)));
        }
        println!("{ms:.0} об’єктів {} сітки {h:016x}", project.objects.len());
    }
}
