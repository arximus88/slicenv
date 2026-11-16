//! `cargo run -p slicer --example slice -- model.3mf [пластина] [принтер] [bambu|orca]
//!     [--allow-newer-file] [--process НАЗВА] [--filament НАЗВА] [--set розділ.ключ=значення]…
//!     [--out файл.gcode.3mf]` — нарізка без GUI.
//! Профілі: з проєкту (якщо 3MF і вони сумісні), інакше вибрані в Bambu Studio; з принтером —
//! його типові. `--set process.layer_height=0.08` (розділ `machine`, `process` чи `filament`)
//! змінює ключ поверх профілю, як правка в панелі. `--out` — копія результату.

use std::path::PathBuf;

use serde_json::Value;
use slicer::{Overrides, PresetStore, SliceRequest, project_selection};

fn main() -> anyhow::Result<()> {
    let mut positional = Vec::new();
    let (mut allow_newer_file, mut process, mut filament, mut out_path) = (false, None, None, None);
    let mut overrides = Overrides::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--allow-newer-file" => allow_newer_file = true,
            "--process" => process = args.next(),
            "--filament" => filament = args.next(),
            "--out" => out_path = args.next().map(PathBuf::from),
            "--set" => {
                let s = args.next().ok_or_else(|| anyhow::anyhow!("--set розділ.ключ=значення"))?;
                let (key, value) = s.split_once('=').ok_or_else(|| anyhow::anyhow!("--set {s}: немає ="))?;
                let (section, key) = key.split_once('.').ok_or_else(|| anyhow::anyhow!("--set {s}: немає розділу"))?;
                let map = match section {
                    "machine" => &mut overrides.machine,
                    "process" => &mut overrides.process,
                    "filament" => &mut overrides.filament,
                    other => anyhow::bail!("невідомий розділ {other}"),
                };
                map.insert(key.to_owned(), Value::String(value.to_owned()));
            }
            _ => positional.push(a),
        }
    }
    let mut positional = positional.into_iter();
    let input = PathBuf::from(positional.next().expect("шлях до моделі"));
    let plate = positional.next().map_or(Ok(1), |p| p.parse())?;

    let machine = positional.next();
    let kind = match positional.next().as_deref() {
        Some("orca") => slicer::EngineKind::Orca,
        Some("bambu") | None => slicer::EngineKind::Bambu,
        Some(other) => anyhow::bail!("невідомий рушій {other}"),
    };
    let engine = slicer::Engine::discover(kind)?;
    let store = PresetStore::open_for_engine(&engine)?;
    println!(
        "Рушій: {} · профілі: {}",
        engine.probe()?.version,
        store.root().display()
    );
    let mut selection = if let Some(machine) = machine {
        store
            .defaults_for_machine(&machine)
            .ok_or_else(|| anyhow::anyhow!("немає сумісних типових профілів для {machine}"))?
    } else {
        project_selection(&input)
            .or_else(|| store.studio_selection())
            .ok_or_else(|| anyhow::anyhow!("немає ні профілів проєкту, ні вибору в Bambu Studio"))?
    };
    if let Some(p) = process {
        selection.process = p;
    }
    if let Some(f) = filament {
        selection.filament = f;
    }
    let selection = store.sanitize(selection);
    println!("{selection:#?}");

    let out = slicer::slice_with_engine(
        &engine,
        &store,
        &SliceRequest {
            allow_newer_file,
            input,
            plate,
            selection,
            overrides,
        },
    )?;
    let t = out.print_time.as_secs();
    println!(
        "{} — {}:{:02} год, {:.2} г, шар {} мм (нарізано за {:.1} с)",
        out.gcode_3mf.display(),
        t / 3600,
        t % 3600 / 60,
        out.filament_grams,
        out.layer_height,
        out.elapsed.as_secs_f64()
    );
    if let Some(path) = out_path {
        std::fs::copy(&out.gcode_3mf, &path)?;
        println!("→ {}", path.display());
    }
    Ok(())
}
