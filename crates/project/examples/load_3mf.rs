//! Відкриття 3MF: `load_3mf <файл> [повторів]`, мс.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    for _ in 0..a.get(2).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let t = std::time::Instant::now();
        let p = project::Project::load(std::path::Path::new(&a[1])).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        // Контрольна сума сіток: дві збірки мають прочитати те саме.
        let mut h = 0u64;
        for v in p.objects.iter().flat_map(|o| &o.volumes) {
            for x in v.mesh.positions.iter().flatten().map(|x| x.to_bits()).chain(v.mesh.triangles.iter().flatten().map(|&i| u64::from(i))) {
                h = (h ^ x).wrapping_mul(0x100000001b3).rotate_left(17);
            }
            h ^= v.mesh.triangle_attributes.len() as u64;
        }
        println!("{ms:.0} об’єктів {} сітки {h:016x}", p.objects.len());
    }
}
