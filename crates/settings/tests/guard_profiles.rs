//! «Без хибних тривог»: запобіжники на незмінених системних профілях справжніх рушіїв.
//!
//! Вручну, на копії каталогу профілів (справжній лише читається):
//! `SLICENV_GUARD_PROFILES='bambu=<…>/resources/profiles;orca=<…>/resources/profiles' \
//!   cargo test -p settings --test guard_profiles -- --ignored --nocapture`
//!
//! Для кожного принтера — його типові процес, філамент і стіл (`default_*`), а для принтерів
//! Bambu Lab ще кожен сумісний процес з типовим філаментом і кожен сумісний філамент з
//! типовим процесом. Тест падає, якщо зауваження є
//! в Bambu Studio чи на принтерах Bambu Lab в OrcaSlicer; сторонні вендори OrcaSlicer лише
//! звітують (там трапляються справжні хиби профілів: процес для сопла 0.4 на соплі 0.8).

use std::collections::BTreeMap;
use std::path::Path;

use settings::{
    Schema,
    guard::{Inputs, Issue, Lookup, check},
};
use slicer::{Kind, PresetStore};

/// Незмінений системний профіль: жодне значення не правка.
struct System(serde_json::Map<String, serde_json::Value>);

impl Lookup for System {
    fn lookup(&self, key: &str) -> Option<&serde_json::Value> {
        self.0.get(key)
    }
    fn is_edited(&self, _key: &str) -> bool {
        false
    }
}

struct Tally {
    combos: usize,
    /// Час самої перевірки (без читання профілів).
    spent: std::time::Duration,
    issues: BTreeMap<String, Vec<String>>,
}

fn run(store: &PresetStore, schema: &Schema, checks_bed: bool, machine: &str, process: &str, filament: &str, bed: &str, tally: &mut Tally) -> Vec<Issue> {
    let flat = |kind, name: &str| System(store.flatten(kind, name).unwrap_or_default());
    let (m, f, p) = (flat(Kind::Machine, machine), flat(Kind::Filament, filament), flat(Kind::Process, process));
    let started = std::time::Instant::now();
    let issues = check(&Inputs { schema, machine: &m, filament: &f, process: &p, bed_type: Some(bed), checks_bed });
    tally.spent += started.elapsed();
    tally.combos += 1;
    for issue in &issues {
        tally
            .issues
            .entry(format!("{:?} {}", issue.rule, issue.key))
            .or_default()
            .push(format!("{machine} | {process} | {filament} | {bed}: {}", issue.message()));
    }
    issues
}

#[test]
#[ignore = "потрібні справжні профілі рушіїв: SLICENV_GUARD_PROFILES"]
fn system_profiles_raise_no_false_alarms() {
    let spec = std::env::var("SLICENV_GUARD_PROFILES").expect("SLICENV_GUARD_PROFILES");
    let own = std::env::temp_dir().join(format!("slicenv-guard-own-{}", std::process::id()));
    let mut strict_issues = 0;
    for part in spec.split(';').filter(|s| !s.is_empty()) {
        let (engine, dir) = part.split_once('=').expect("engine=dir");
        let schema = match engine {
            "bambu" => Schema::load().unwrap(),
            "orca" => Schema::load_orca().unwrap(),
            other => panic!("невідомий рушій {other}"),
        };
        let store = PresetStore::open_with_own_root(Path::new(dir), &own).unwrap();
        let mut defaults = Tally { combos: 0, spent: Default::default(), issues: BTreeMap::new() };
        let mut processes = Tally { combos: 0, spent: Default::default(), issues: BTreeMap::new() };
        let mut filaments = Tally { combos: 0, spent: Default::default(), issues: BTreeMap::new() };
        let machines: Vec<String> = store.compatible(Kind::Machine, "").into_iter().map(|p| p.name.clone()).collect();
        let mut vendors = std::collections::BTreeSet::new();
        for machine in &machines {
            let Some(sel) = store.defaults_for_machine(machine) else { continue };
            let vendor = store.vendor_for_machine(machine).unwrap_or_default();
            vendors.insert(vendor.clone());
            // Як у застосунку: Bambu Studio перевіряє стіл завжди, OrcaSlicer — для Bambu Lab.
            let checks_bed = engine == "bambu" || vendor == "BBL";
            let found = run(&store, &schema, checks_bed, machine, &sel.process, &sel.filament, &sel.bed_type, &mut defaults);
            if engine == "bambu" || vendor == "BBL" {
                strict_issues += found.len();
            }
            if vendor == "BBL" {
                for filament in store.compatible(Kind::Filament, machine) {
                    if filament.name != sel.filament && filament.compatible_printers.contains(machine) {
                        strict_issues += run(&store, &schema, checks_bed, machine, &sel.process, &filament.name, &sel.bed_type, &mut filaments).len();
                    }
                }
                for process in store.compatible(Kind::Process, machine) {
                    // `compatible` пускає й процеси батьківського принтера (A1 0.2 успадковує
                    // A1 0.4 в OrcaSlicer); рушій показує лише прямо сумісні.
                    if process.name != sel.process && process.compatible_printers.contains(machine) {
                        strict_issues += run(&store, &schema, checks_bed, machine, &process.name, &sel.filament, &sel.bed_type, &mut processes).len();
                    }
                }
            }
        }
        let report = |title: &str, t: &Tally| {
            let total: usize = t.issues.values().map(Vec::len).sum();
            let per = t.spent.as_secs_f64() * 1e6 / t.combos.max(1) as f64;
            println!("\n[{engine}] {title}: поєднань {}, зауважень {total}, перевірка {per:.1} мкс", t.combos);
            for (rule, cases) in &t.issues {
                println!("  {rule}: {}", cases.len());
                // SLICENV_GUARD_ALL=1 — усі випадки, а не перші чотири.
                let shown = if std::env::var_os("SLICENV_GUARD_ALL").is_some() { cases.len() } else { 4 };
                for case in cases.iter().take(shown) {
                    println!("    {case}");
                }
            }
            total
        };
        println!("\n[{engine}] {dir}: принтерів {}, вендорів {}", machines.len(), vendors.len());
        report("принтер + типові процес, філамент і стіл", &defaults);
        report("Bambu Lab: кожен сумісний процес + типовий філамент", &processes);
        report("Bambu Lab: типовий процес + кожен сумісний філамент", &filaments);
    }
    let _ = std::fs::remove_dir_all(&own);
    assert_eq!(strict_issues, 0, "зауваження на системних профілях Bambu Studio чи Bambu Lab");
}
