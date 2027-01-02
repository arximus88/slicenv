//! Нарізка рушієм, який вибрав чат, а не вікно: перелік, параметри, які той рушій приймає, і самі
//! нарізки. Активного рушія, `engines.json` і налаштувань вікна ніщо тут не змінює.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

use anyhow::{Context as _, Result};
use project::Project;
use serde_json::Value;
use settings::Schema;
use slicer::{
    Engine, EngineKind, Kind, Overrides, PresetStore, Selection,
    installed::{Installed, id_of, same_engine},
    own_engine::{BLOOD_ONLY, Program},
};

use crate::session::SliceBasis;

fn is_blood(engine: &Engine) -> bool {
    engine.kind == EngineKind::Slicenv && Program::of(&engine.path) == Program::Blood
}

/// Вбудована схема параметрів рушія: без перевірки, що саме вміє встановлена версія.
fn builtin(engine: &Engine) -> Result<Schema> {
    Ok(match engine.kind.profiles() {
        EngineKind::Bambu => Schema::load()?,
        _ if is_blood(engine) => Schema::load_blood()?,
        _ => Schema::load_orca()?,
    })
}

/// Параметри, які приймає саме ця версія рушія, з її типовими значеннями. Запускає рушій.
pub fn schema(engine: &Engine) -> Result<Schema> {
    let mut schema = builtin(engine)?;
    // Власний рушій має ті самі параметри, що й OrcaSlicer, з якого бере профілі; Blood — ще й свої.
    let mut defaults = engine.catalog()?.export_defaults()?;
    if is_blood(engine) {
        defaults.extend(BLOOD_ONLY.map(|key| (key.to_owned(), schema.options[key].default.clone())));
    }
    schema.options.retain(|key, _| defaults.contains_key(key));
    // Never offer a setting's new source default to an older executable.
    for (key, def) in &mut schema.options {
        def.default = defaults[key].clone();
    }
    // A known key can have changed type/enums between releases. An actual
    // runtime default rejected by the source catalog is not a verified editor.
    let mismatched: Vec<_> = schema
        .options
        .iter()
        .filter(|(key, def)| schema.validate(key, &def.default).is_err())
        .map(|(key, _)| key.clone())
        .collect();
    for key in mismatched {
        schema.options.remove(&key);
    }
    for pages in schema.layout.values_mut() {
        for page in pages {
            for group in &mut page.groups {
                for line in &mut group.lines {
                    line.options.retain(|k| schema.options.contains_key(k));
                }
            }
        }
    }
    Ok(schema)
}

/// [`schema`], прочитана раз за процес; рушій, що не вміє `--export-settings`, — за вбудованою.
fn known_schema(engine: &Engine) -> Result<&'static Schema> {
    static KNOWN: LazyLock<Mutex<HashMap<String, &'static Schema>>> = LazyLock::new(Default::default);
    let identity = engine.probe()?.identity;
    if let Some(schema) = KNOWN.lock().unwrap().get(&identity) {
        return Ok(schema);
    }
    let schema = schema(engine).or_else(|_| builtin(engine))?;
    Ok(*KNOWN.lock().unwrap().entry(identity).or_insert_with(|| Box::leak(Box::new(schema))))
}

/// Проєкт і правки, пристосовані до іншого рушія.
pub(crate) struct Fitted {
    pub project: Project,
    pub overrides: Overrides,
    /// Що відкинуто чи замінено — для `warnings`.
    pub notes: Vec<String>,
}

/// Те саме, що робить застосунок, коли людина міняє рушій: правки, яких новий рушій не знає або
/// чиїх значень не приймає, не переносяться, а числа поза його межами у 3MF замінюються.
pub(crate) fn fit(engine: &Engine, id: &str, project: &Project, overrides: &Overrides) -> Result<Fitted> {
    let schema = known_schema(engine).with_context(|| format!("could not read the settings of the engine {id}"))?;
    let mut overrides = overrides.clone();
    let mut notes = Vec::new();
    for (scope, values) in [
        ("process", &mut overrides.process),
        ("filament", &mut overrides.filament),
        ("machine", &mut overrides.machine),
    ] {
        values.retain(|key, value| {
            let reason = match schema.options.contains_key(key) {
                false => "does not have this setting".to_owned(),
                true => match schema.validate(key, value) {
                    Ok(_) => return true,
                    Err(_) => format!("does not accept the value {value}"),
                },
            };
            notes.push(format!(
                "the changed {scope} setting “{key}” was not applied: the engine {id} {reason}. The value from its {scope} profile is used"
            ));
            false
        });
    }
    let (project, changes) = match crate::migration::for_engine(project, schema)? {
        Some((project, changes)) => (project, changes),
        None => (project.clone(), Vec::new()),
    };
    notes.extend(changes.iter().map(|c| format!("the engine {id} does not accept this value, so it was replaced for this slice only: {c}")));
    let unknown = crate::migration::unknown_in_parts(&project, schema);
    if !unknown.is_empty() {
        notes.push(format!("the engine {id} does not have these settings of objects, parts or height ranges, so they have no effect: {}", unknown.join(", ")));
    }
    Ok(Fitted { project, overrides, notes })
}

/// Каталог профілів рушія.
pub(crate) fn store(engine: &Engine, id: &str) -> Result<PresetStore> {
    PresetStore::open_for_engine(engine).with_context(|| {
        format!("the engine {id} has no profiles to slice with. The user can select this engine once in Slicenv, which prepares its profiles")
    })
}

/// Профілі мусять бути в каталозі рушія під тими самими назвами: схожий замість них — це вже інша
/// нарізка, про яку ніхто не просив.
pub(crate) fn check_profiles(store: &PresetStore, id: &str, selection: &Selection) -> Result<()> {
    let wanted = [
        (Kind::Machine, &selection.machine),
        (Kind::Process, &selection.process),
        (Kind::Filament, &selection.filament),
    ];
    if let Some((kind, _)) = wanted.iter().find(|(_, name)| name.is_empty()) {
        anyhow::bail!("no {} profile is selected: pass it explicitly", kind.dir());
    }
    let missing: Vec<_> = wanted.into_iter().filter(|(kind, name)| store.get(*kind, name).is_none()).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let has_machine = store.get(Kind::Machine, &selection.machine).is_some();
    let parts = missing.iter().map(|(kind, name)| {
        let mut text = format!("no {} profile “{name}”", kind.dir());
        if *kind != Kind::Machine && has_machine {
            let names: Vec<_> = store.compatible(*kind, &selection.machine).iter().take(8).map(|p| format!("“{}”", p.name)).collect();
            if !names.is_empty() {
                text += &format!(" (for this printer it has, for example, {})", names.join(", "));
            }
        }
        text
    });
    anyhow::bail!(
        "the engine {id} has {}. Nothing was sliced and no similar profile was used instead: pass profiles that this engine has, or use another engine",
        parts.collect::<Vec<_>>().join("; ")
    )
}

/// Що чат знає про рушії: без шляхів.
pub(crate) fn list_json(list: &[Installed], active: Option<&Engine>) -> Value {
    let engines = list.iter().map(|i| {
        serde_json::json!({
            "id": i.id, "name": i.name, "version": i.version,
            "active": active.is_some_and(|a| same_engine(a, &i.engine)),
            "experimental": i.engine.kind == EngineKind::Slicenv,
        })
    });
    serde_json::json!({"engines": engines.collect::<Vec<_>>()})
}

/// Нарізка рушієм, якого у вікні не вибрано.
struct Slice {
    engine: Engine,
    plate: u32,
    basis: SliceBasis,
    gcode: PathBuf,
}

/// Такі нарізки належать стану проєкту, а не вікну чи сесії: чат бачить їх із `render_layers`, доки
/// проєкт і налаштування ті самі. Тримаються лише для останнього стану, щоб не тримати чужих сіток.
static SLICES: Mutex<Vec<Slice>> = Mutex::new(Vec::new());

fn slices() -> std::sync::MutexGuard<'static, Vec<Slice>> {
    SLICES.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn remember(engine: &Engine, plate: u32, basis: SliceBasis, gcode: PathBuf) {
    let mut all = slices();
    all.retain(|s| s.basis == basis && !(s.plate == plate && same_engine(&s.engine, engine)));
    all.push(Slice { engine: engine.clone(), plate, basis, gcode });
}

/// Звільняє проєкт, з якого зроблено останні нарізки.
pub fn forget_slices() {
    slices().clear();
}

pub(crate) fn sliced(engine: &Engine, id: &str, plate: u32, basis: &SliceBasis) -> Result<PathBuf> {
    let all = slices();
    let mut own = all.iter().filter(|s| s.plate == plate && same_engine(&s.engine, engine)).peekable();
    let any = own.peek().is_some();
    own.find(|s| s.basis == *basis && s.gcode.is_file()).map(|s| s.gcode.clone()).with_context(|| match any {
        true => format!("the slice of plate {plate} by the engine {id} is out of date: the project or settings changed. Call slice_plate with engine “{id}” first"),
        false => format!("plate {plate} is not sliced by the engine {id}: call slice_plate with engine “{id}” first"),
    })
}

/// Якими ще рушіями нарізано цю пластину в цьому стані.
pub(crate) fn others(plate: u32, basis: &SliceBasis) -> Vec<String> {
    let engines: Vec<_> = {
        let all = slices();
        all.iter().filter(|s| s.plate == plate && s.basis == *basis).map(|s| s.engine.clone()).collect()
    };
    engines.iter().map(id_of).collect()
}
