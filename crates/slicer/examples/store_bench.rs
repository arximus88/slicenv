//! Читання каталогу профілів рушія: `store_bench orca|bambu=<AppRun> [повторів] [hash]`.
//! Лише з тимчасовими HOME/XDG_* (skill real-engine-test).
use slicer::{Engine, EngineKind, PresetStore};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (kind, path) = a[1].split_once('=').unwrap();
    let kind = if kind == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
    let engine = Engine { kind, path: path.into() };
    let mut store = PresetStore::open_for_engine(&engine)?;
    for _ in 0..a.get(2).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let t = std::time::Instant::now();
        store = store.reload()?;
        println!("{:.0}", t.elapsed().as_secs_f64() * 1e3);
    }
    if a.iter().any(|v| v == "hash") {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::hash::DefaultHasher::new();
        let machines = store.compatible(slicer::Kind::Machine, "");
        for (i, m) in machines.iter().enumerate() {
            format!("{m:?} {:?}", store.vendor_for_machine(&m.name)).hash(&mut h);
            if i % 40 == 0 {
                for kind in [slicer::Kind::Process, slicer::Kind::Filament] {
                    for p in store.compatible(kind, &m.name) {
                        format!("{p:?} {:?}", store.flatten(kind, &p.name).ok()).hash(&mut h);
                    }
                }
            }
        }
        println!("hash {} принтерів {:016x}", machines.len(), h.finish());
    }
    Ok(())
}
