//! Перевірка `compatible_printers_condition` на встановлених профілях OrcaSlicer 2.4.2.
//!
//! Бере лише читання профілів; власні пресети — у тимчасовій теці. Запуск —
//! `-- --ignored`; без профілів тест падає.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;
use slicer::{Kind, PresetStore, condition::eval_condition};

const MACHINES: [&str; 3] = [
    "Bambu Lab A1 0.4 nozzle",
    "MyKlipper 0.4 nozzle",
    // Умови Orca 2.4.2 написані для Prusa: тут вони мусять давати true, інакше тест порожній.
    "Prusa CORE One 0.4 nozzle",
];

fn profiles_root() -> Option<PathBuf> {
    // Тести йдуть із тимчасовим HOME, тож рушій задається явно, як у preset_export_engine.rs:
    // `SLICENV_TEST_ENGINE=<…/orca/2.4.2/AppRun>` → `<…>/resources/profiles`.
    if let Some(engine) = std::env::var_os("SLICENV_TEST_ENGINE") {
        let root = Path::new(&engine).parent()?.join("resources/profiles");
        return root.is_dir().then_some(root);
    }
    let home = std::env::var_os("HOME")?;
    let root = Path::new(&home)
        .join(".local/share/slicenv/engines/orca/2.4.2/resources/profiles");
    root.is_dir().then_some(root)
}

fn collect_process_json(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(read) = fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_process_json(&path, out);
            continue;
        }
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let in_process = path.components().any(|c| c.as_os_str() == "process");
        if !in_process {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let Ok(json) = serde_json::from_str::<Value>(&text) else { continue };
        if let Some(name) = json.get("name").and_then(Value::as_str) {
            out.insert(name.to_owned());
        }
    }
}

#[test]
#[ignore = "потрібні профілі OrcaSlicer 2.4.2: SLICENV_TEST_ENGINE або керований рушій"]
fn conditions_evaluate_without_unknowns_on_installed_orca_profiles() {
    let Some(root) = profiles_root() else {
        panic!(
            "немає профілів Orca 2.4.2 (SLICENV_TEST_ENGINE=<…/orca/2.4.2/AppRun> або ~/.local/share/slicenv/engines/orca/2.4.2)"
        );
    };
    let own = tempfile::tempdir().expect("тимчасова тека власних пресетів");
    let store = PresetStore::open_with_own_root(&root, own.path()).expect("відкриття профілів");

    let mut names = BTreeSet::new();
    collect_process_json(&root, &mut names);
    let conditioned: Vec<_> = names
        .iter()
        .filter_map(|name| store.get(Kind::Process, name))
        .filter(|p| {
            p.instantiable
                && p.compatible_printers.is_empty()
                && !p.compatible_printers_condition.trim().is_empty()
        })
        .collect();
    let unique: BTreeSet<&str> = conditioned
        .iter()
        .map(|p| p.compatible_printers_condition.as_str())
        .collect();
    eprintln!(
        "process-профілів з порожнім списком і умовою: {} (унікальних умов: {})",
        conditioned.len(),
        unique.len()
    );
    assert!(!conditioned.is_empty(), "у встановлених профілях немає умов");

    for machine in MACHINES {
        let mut config = store
            .flatten(Kind::Machine, machine)
            .unwrap_or_else(|e| panic!("flatten {machine}: {e}"));
        // Рушій дає в конфігу принтера всі відомі опції з дефолтами; у JSON-профілях
        // `printer_notes` часто відсутнє, а його дефолт — порожній рядок.
        config
            .entry("printer_notes")
            .or_insert_with(|| Value::String(String::new()));

        let mut true_count = 0usize;
        let mut false_count = 0usize;
        let mut failures = Vec::new();
        for preset in &conditioned {
            let expr = &preset.compatible_printers_condition;
            match eval_condition(expr, &config) {
                Some(true) => true_count += 1,
                Some(false) => false_count += 1,
                None => failures.push(format!("{}: {expr}", preset.name)),
            }
        }
        eprintln!(
            "{machine}: умов true={true_count}, false={false_count}, None={}",
            failures.len()
        );
        assert!(
            failures.is_empty(),
            "умови дали None для {machine}: {failures:#?}"
        );

        let now = store.compatible(Kind::Process, machine);
        let with_conditions = store.compatible_with_conditions(Kind::Process, machine);
        if machine.starts_with("Prusa") {
            assert!(true_count > 0, "на {machine} жодна умова не дала true");
            assert!(
                with_conditions.len() > now.len(),
                "{machine}: умови не додали жодного процесу"
            );
        }
        eprintln!(
            "{machine}: process зараз={}, з умовами={}",
            now.len(),
            with_conditions.len()
        );
        assert!(with_conditions.len() >= now.len());
        for preset in &now {
            assert!(
                with_conditions.iter().any(|p| p.name == preset.name),
                "compatible_with_conditions втратив {} для {machine}",
                preset.name
            );
        }
    }
}
