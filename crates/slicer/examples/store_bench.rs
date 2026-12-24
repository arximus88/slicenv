//! Каталог профілів рушія: `store_bench orca|bambu=<AppRun> [повторів] [hash]`, мс.
//! Рядок — повне перечитування (`reload`, у застосунку йде у фоні) і копія сховища з
//! перечитуванням власних пресетів (потік інтерфейсу після збереження). `hash` — контрольна сума
//! каталогу, щоб порівняти дві збірки. Лише з тимчасовими HOME/XDG_* (skill real-engine-test).
use slicer::{Engine, EngineKind, Kind, PresetStore};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let (kind, path) = args[1].split_once('=').expect("orca=<AppRun> або bambu=<AppRun>");
    let kind = if kind == "orca" { EngineKind::Orca } else { EngineKind::Bambu };
    let mut store = PresetStore::open_for_engine(&Engine { kind, path: path.into() })?;
    for _ in 0..args.get(2).and_then(|v| v.parse().ok()).unwrap_or(5) {
        let started = std::time::Instant::now();
        store = store.reload()?;
        let reload = started.elapsed();
        let mut copy = store.clone();
        let clone = started.elapsed() - reload;
        copy.rescan_own(Kind::Process);
        let rescan = started.elapsed() - reload - clone;
        println!("reload {:.1} копія {:.1} rescan_own {:.1}", reload.as_secs_f64() * 1e3, clone.as_secs_f64() * 1e3, rescan.as_secs_f64() * 1e3);
    }
    if args.iter().any(|v| v == "hash") {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::hash::DefaultHasher::new();
        let machines = store.compatible(Kind::Machine, "");
        for (i, m) in machines.iter().enumerate() {
            format!("{m:?} {:?}", store.vendor_for_machine(&m.name)).hash(&mut h);
            // Розгортання всіх значень — для кожного 40-го принтера, інакше це хвилини.
            if i % 40 == 0 {
                for kind in [Kind::Process, Kind::Filament] {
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
