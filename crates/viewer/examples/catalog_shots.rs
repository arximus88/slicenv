//! Знімки зразка каталогу філаментів: `catalog_shots <тека> <розмір> <пресет>:<#RRGGBB>[:назва]…`
//! `--set <ключ>=<число>` — правка пресета для підбору (roughness, specular, lobe, relief…).

use anyhow::{Context as _, Result};
use viewer::{MaterialTable, photo::material::parse_hex, specimen};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, size) = (std::path::PathBuf::from(&args[0]), args[1].parse()?);
    std::fs::create_dir_all(&out)?;
    let table = MaterialTable::builtin();
    let mut renderer = viewer::Renderer::new()?;
    let vases = specimen::Specimen::new(&renderer);
    let mut sets = Vec::new();
    let mut shots = Vec::new();
    let mut rest = args[2..].iter();
    while let Some(a) = rest.next() {
        if a == "--set" {
            let (k, v) = rest.next().context("--set k=v")?.split_once('=').context("k=v")?;
            sets.push((k.to_owned(), v.parse::<f32>()?));
        } else {
            shots.push(a);
        }
    }
    for s in shots {
        let mut p = s.split(':');
        let (preset, color) = (p.next().context("пресет")?, p.next().context("колір")?);
        let name = p.next().unwrap_or(preset);
        let mut m = table.resolve(table.index_of(preset).context("пресет")?, parse_hex(color).context("колір")?);
        if name == "petg-matte" {
            specimen::petg_matte(&mut m);
        }
        for (k, v) in &sets {
            *match k.as_str() {
                "roughness" => &mut m.roughness,
                "metallic" => &mut m.metallic,
                "specular" => &mut m.specular,
                "sheen" => &mut m.sheen,
                "anisotropy" => &mut m.anisotropy,
                "translucency" => &mut m.translucency,
                "lobe" => &mut m.lobe,
                "relief" => &mut m.relief,
                "black" => &mut m.color_rule.black,
                other => anyhow::bail!("--set {other}"),
            } = *v;
        }
        let started = std::time::Instant::now();
        vases.shot(&mut renderer, m, size)?.save(out.join(format!("{name}.png")))?;
        eprintln!("{name}: {:.0} мс", started.elapsed().as_secs_f64() * 1e3);
    }
    Ok(())
}
