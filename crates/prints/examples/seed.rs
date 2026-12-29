//! Запис для перевірки інтерфейсу з `SLICENV_FAKE_PRINTER`, лише з тимчасовим `XDG_STATE_HOME`:
//! `cargo run -p prints --example seed -- <принтер> <назва> <проєкт> <пластина> <файл.gcode.3mf>`.
use std::{path::Path, time::SystemTime};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [printer, name, project, plate, file] = args.as_slice() else {
        eprintln!("seed <printer> <name> <project> <plate> <file.gcode.3mf>");
        std::process::exit(2);
    };
    let root = paths::state_dir().join("prints");
    let job = prints::NewJob {
        printer,
        route: prints::Route::Cloud,
        name,
        project,
        plate: plate.parse().unwrap_or(1),
        source: Path::new(file),
    };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    prints::prepare(&root, &job, &prints::Limits::default())?.finish(None, now)?;
    println!("{}", root.display());
    Ok(())
}
