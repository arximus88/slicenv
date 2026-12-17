//! Порівняння на справжніх керованих рушіях (skill `real-engine-test`): тимчасовий
//! HOME/XDG_*, рушії з `~/.local/share/slicenv/engines` лише ЧИТАЮТЬСЯ (запуск
//! AppRun, `.opc`-каталог імпортується в тимчасову бібліотеку). Фікстура —
//! синтетичний 3MF з `tools/bench/fixture_3mf.py`. Менше 2 рушіїв або немає
//! `python3` — тест друкує «пропущено» і проходить: це не підтвердження.
//!
//! Запуск (без підміни HOME: тест ізолюється сам, рушії шукає у справжньому HOME):
//! `cargo test -p slicer --test compare_real -- --nocapture`
#![cfg(target_os = "linux")]

use std::{fs, path::{Path, PathBuf}, process::Command};

use slicer::{
    compare::{AlignMode, CompareEngine, CompareOptions, CompareRequest},
    Engine, Selection, SliceCancellation,
};

const MACHINE: &str = "Bambu Lab A1 0.4 nozzle";
const PROCESS: &str = "0.20mm Standard @BBL A1";
const FILAMENT: &str = "Bambu PLA Basic @BBL A1";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn json_tree(root: &Path) -> bool {
    root.join("BBL.json").is_file() && root.join("BBL/machine").is_dir()
}

/// Керовані рушії справжнього HOME у вигляді специфікацій порівняння: «orca:2.4.2».
fn specs(managed: &[Engine]) -> Vec<CompareEngine> {
    managed
        .iter()
        .map(|engine| {
            let folder = engine
                .path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            CompareEngine {
                spec: format!("{}:{folder}", engine.kind.name()),
                engine: engine.clone(),
            }
        })
        .collect()
}

#[test]
fn real_managed_engines_compare_on_bench_fixture() {
    let real = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let managed = Engine::managed(&real.join(".local/share/slicenv/engines"));
    let python = Command::new("python3").arg("-V").output().is_ok();
    if managed.len() < 2 || !python {
        eprintln!(
            "пропущено: керованих рушіїв {}, треба щонайменше 2 (python3: {python})",
            managed.len()
        );
        return;
    }
    // Ні рушій, ні Slicenv не мають бачити справжній профіль користувача.
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let runtime = scratch.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // SAFETY: єдиний тест у цьому бінарнику, інших потоків, що читають оточення, немає.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
        std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
        std::env::set_var("XDG_STATE_HOME", home.join(".local/state"));
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::remove_var("SLICENV_PROFILE_ROOT");
        std::env::remove_var("ORCA_PROFILE_ROOT");
    }
    // Фікстура з рідними пресетами A1 першого рушія, у якого є JSON-каталог:
    // project_settings.config у 3MF — інакше Orca 2.4.2 CLI падає після G-code.
    let profiles = managed
        .iter()
        .filter_map(|e| e.path.parent().map(|p| p.join("resources/profiles")))
        .find(|p| json_tree(p))
        .expect("у жодного керованого рушія немає JSON-каталогу resources/profiles");
    let model = scratch.path().join("sphere-small.3mf");
    let fixture = Command::new("python3")
        .arg("-I")
        .arg(repo().join("tools/bench/fixture_3mf.py"))
        .args(["small", model.to_string_lossy().as_ref(), "--profiles", profiles.to_string_lossy().as_ref()])
        .output()
        .expect("fixture_3mf.py");
    assert!(fixture.status.success(), "{}", String::from_utf8_lossy(&fixture.stderr));

    let engines = specs(&managed);
    for (align, label) in [(AlignMode::AsIs, "як є"), (AlignMode::Aligned, "вирівняно")] {
        let request = CompareRequest {
            input: model.clone(),
            plate: 1,
            engines: engines.clone(),
            selection: Selection {
                machine: MACHINE.into(),
                process: PROCESS.into(),
                filament: FILAMENT.into(),
                bed_type: "Textured PEI Plate".into(),
            },
            align,
            allow_newer_file: None,
        };
        let rows = slicer::compare::compare(&request, &CompareOptions::default(), &SliceCancellation::default());
        eprintln!("=== Порівняння ({label}) — {} рушіїв ===", rows.len());
        for row in &rows {
            let Some(m) = &row.metrics else {
                eprintln!("{:<24} ПОМИЛКА: {}", row.label, row.error.as_deref().unwrap_or("?"));
                continue;
            };
            eprintln!(
                "{:<24} {:>7.0} с (модель {:>6.0} с), {:>3} шарів, {:>6.2} г, {:>7.2} мм, змін філаменту {:?}, конфіг {:>4} ключів",
                row.label,
                m.total_time_s,
                m.model_time_s,
                m.layers,
                m.filament_g.unwrap_or_default(),
                m.filament_mm.unwrap_or_default(),
                m.filament_changes,
                m.config.len(),
            );
            if let Some(d) = &row.deltas {
                eprintln!(
                    "    дельти до {}: час {:+.1} %, модель {:+.1} %, філамент {:+.2} %, диф конфігу: змін {} / додано {} / прибрано {} / шум {}",
                    rows[0].label,
                    d.total_time_pct.unwrap_or_default(),
                    d.model_time_pct.unwrap_or_default(),
                    d.filament_g_pct.unwrap_or_default(),
                    row.config_diff.as_ref().unwrap().changed.len(),
                    row.config_diff.as_ref().unwrap().added.len(),
                    row.config_diff.as_ref().unwrap().removed.len(),
                    row.config_diff.as_ref().unwrap().noise_filtered,
                );
            }
            if let Some(a) = &row.aligned {
                eprintln!(
                    "    вирівняно {} ключів (з них форсовано {}), не перенесено: {}",
                    a.aligned,
                    a.forced,
                    a.unaligned
                        .iter()
                        .map(|k| format!("{} ({})", k.key, k.reason))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
        }
        assert!(
            rows.iter().filter(|r| r.metrics.is_some()).count() >= 2,
            "щонайменше 2 рушії мали нарізати ({label})"
        );
    }
}
