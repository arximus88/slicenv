//! Установлені рушії: один перелік для застосунку й `slicenv-mcp` і сталі `id` для чату.
//!
//! `id` — єдине, чим рушій називають ззовні: `orca:2.5.5`, `bambu:02.07.01.62-…`, `slicenv:rattle`,
//! `slicenv:blood`. Шлях у нього не входить, і зі шляху `id` не зробити: [`find`] лише порівнює
//! рядок із готовим переліком.
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::SystemTime,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::Value;

use crate::{Engine, EngineKind, engine::manifest_version, own_engine::Program};

/// Системи, для яких є збірка власного рушія.
pub const OWN_SUPPORTED: bool = cfg!(all(any(target_os = "linux", windows), target_arch = "x86_64"));

/// Жодна складова шляху не є символьним посиланням (інакше теку версії можна підмінити).
pub fn reject_symlinks(path: &Path) -> Result<()> {
    let mut cursor = Some(path);
    while let Some(p) = cursor {
        if p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            bail!("у шляху до рушіїв є символьне посилання: {}", p.display());
        }
        cursor = p.parent();
    }
    Ok(())
}

pub fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Маніфест теки `target`, якщо її справді створив менеджер рушіїв і програма лежить у ній.
pub fn validate_managed(target: &Path, family: &str, version: &str) -> Result<Value> {
    reject_symlinks(target)?;
    let data: Value = serde_json::from_slice(&fs::read(target.join("manifest.json"))?)
        .context("пошкоджений manifest.json")?;
    ensure!(
        data["managed"] == true && data["family"] == family && data["version"] == version,
        "тека не є керованою версією {family} {version}"
    );
    let executable = PathBuf::from(data["executable_path"].as_str().context("у маніфесті немає виконуваного файлу")?);
    ensure!(!executable.is_symlink(), "виконуваний файл — посилання");
    let inside = executable
        .canonicalize()
        .ok()
        .zip(target.canonicalize().ok())
        .is_some_and(|(exe, dir)| exe.starts_with(dir));
    ensure!(inside, "виконуваний файл поза текою версії");
    ensure!(is_executable(&executable), "виконуваного файлу немає або він не запускається");
    Ok(data)
}

/// Чинні версії однієї родини, встановлені менеджером: версія й виконуваний файл.
pub fn managed_versions(engines_dir: &Path, family: &str) -> Vec<(String, PathBuf)> {
    fs::read_dir(engines_dir.join(family))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let version = entry.file_name().into_string().ok().filter(|v| !v.starts_with('.'))?;
            let data = validate_managed(&entry.path(), family, &version).ok()?;
            Some((version, PathBuf::from(data["executable_path"].as_str()?)))
        })
        .collect()
}

/// «v2.5.0-beta» → `[2, 5, 0]`.
fn numbers(version: &str) -> Vec<u64> {
    let version = version.trim_start_matches(['v', 'V']);
    version.split(|c: char| !c.is_ascii_digit()).map_while(|p| p.parse().ok()).collect()
}

/// Найновіша версія власного рушія: номер і основна програма пакета.
pub fn newest_own(engines_dir: &Path) -> Option<(String, PathBuf)> {
    if !OWN_SUPPORTED {
        return None;
    }
    managed_versions(engines_dir, EngineKind::Slicenv.name()).into_iter().max_by_key(|(version, _)| numbers(version))
}

pub fn same_engine(a: &Engine, b: &Engine) -> bool {
    a.kind == b.kind
        && (a.path == b.path
            || fs::canonicalize(&a.path).ok().is_some_and(|p| fs::canonicalize(&b.path).ok() == Some(p)))
}

/// Усі рушії, якими можна нарізати: з `engines.json`, від менеджера, системні й власні.
pub fn engines(config: &Path, engines_dir: &Path) -> Vec<Engine> {
    let config: Value = fs::read(config).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut result: Vec<_> = config["installed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Engine::decode)
        .filter(|e| e.path.is_file())
        .collect();
    // Версії, встановлені менеджером, — навіть якщо запис у engines.json загубився.
    for engine in Engine::managed(engines_dir) {
        if !result.iter().any(|e| e.kind == engine.kind && e.path == engine.path) {
            result.push(engine);
        }
    }
    // Власний рушій: лише версії, які вміють нарізати, а не тільки показувати шари.
    for (_, path) in managed_versions(engines_dir, EngineKind::Slicenv.name()) {
        let engine = Engine { kind: EngineKind::Slicenv, path };
        if !result.iter().any(|e| same_engine(e, &engine)) {
            result.push(engine);
        }
    }
    // Швидша програма того самого пакета — лише з найновішої версії; активна стара лишається видимою.
    let blood = newest_own(engines_dir).map(|(_, path)| Program::Blood.beside(&path)).filter(|path| path.is_file());
    let active = Engine::decode(&config["active"]);
    result.retain(|e| {
        e.kind != EngineKind::Slicenv || Program::of(&e.path) == Program::Rattle || active.as_ref().is_some_and(|a| same_engine(a, e))
    });
    if let Some(engine) = blood.map(|path| Engine { kind: EngineKind::Slicenv, path })
        && !result.iter().any(|e| same_engine(e, &engine))
    {
        result.push(engine);
    }
    result.retain(|e| e.kind != EngineKind::Slicenv || crate::own_engine::can_slice(&e.path));
    for kind in [EngineKind::Bambu, EngineKind::Orca] {
        if let Ok(engine) = Engine::discover(kind)
            && !result.iter().any(|e| e.kind == engine.kind && e.path == engine.path)
        {
            result.push(engine);
        }
    }
    result.sort_by(|a, b| (a.kind.name(), &a.path).cmp(&(b.kind.name(), &b.path)));
    result
}

/// Рушій, як його бачить чат: без шляху.
#[derive(Clone, Debug)]
pub struct Installed {
    pub id: String,
    pub name: &'static str,
    pub version: String,
    pub engine: Engine,
}

/// Перелік для чату: [`engines`] і `active`, якщо застосунок працює рушієм поза переліком.
/// Невідому версію каже сам рушій (`--help`), тож не на потоці інтерфейсу.
pub fn list(active: Option<&Engine>) -> Vec<Installed> {
    list_in(&paths::config_dir().join("engines.json"), &paths::data_dir().join("engines"), active)
}

/// [`list`] з явними шляхами (тести).
pub fn list_in(config: &Path, engines_dir: &Path, active: Option<&Engine>) -> Vec<Installed> {
    describe(with_active(engines(config, engines_dir), active))
}

fn with_active(all: Vec<Engine>, active: Option<&Engine>) -> Vec<Engine> {
    let mut out: Vec<Engine> = Vec::with_capacity(all.len() + 1);
    for engine in all.into_iter().chain(active.cloned()) {
        if !out.iter().any(|e| same_engine(e, &engine)) {
            out.push(engine);
        }
    }
    out
}

/// `id` одного рушія — той самий, що в [`list`]. Інші види рушіїв не запускаються.
pub fn id_of(engine: &Engine) -> String {
    let mut all = engines(&paths::config_dir().join("engines.json"), &paths::data_dir().join("engines"));
    all.retain(|e| e.kind == engine.kind);
    let found = describe(with_active(all, Some(engine))).into_iter().find(|i| same_engine(&i.engine, engine));
    found.map_or_else(|| engine.kind.name().to_owned(), |i| i.id)
}

/// Рушій із переліку за точним `id`. Нічого іншого — ні шляху, ні частини версії — не приймає.
pub fn find<'a>(list: &'a [Installed], id: &str) -> Result<&'a Installed> {
    list.iter().find(|i| i.id == id).with_context(|| {
        let known: Vec<_> = list.iter().map(|i| i.id.as_str()).collect();
        let known = if known.is_empty() { "(none)".to_owned() } else { known.join(", ") };
        format!("there is no installed engine “{id}”. Pass one of the ids from list_engines: {known}")
    })
}

/// Версія рушія для показу й `id`; «unknown», якщо він її не каже.
fn version_of(engine: &Engine) -> String {
    type Asked = HashMap<(PathBuf, u64, Option<SystemTime>), String>;
    // І невдала відповідь запам’ятовується: зламаний рушій не затримує кожен виклик.
    static ASKED: LazyLock<Mutex<Asked>> = LazyLock::new(Default::default);
    if let Some(version) = manifest_version(engine) {
        return version;
    }
    let meta = fs::metadata(&engine.path).ok();
    let key = (engine.path.clone(), meta.as_ref().map_or(0, |m| m.len()), meta.and_then(|m| m.modified().ok()));
    if let Some(known) = ASKED.lock().unwrap().get(&key) {
        return known.clone();
    }
    let asked = match engine.kind {
        EngineKind::Slicenv => crate::own_engine::version(&engine.path).ok(),
        // «OrcaSlicer 2.5.5», а для старих збірок — «OrcaSlicer (SLIC3R 01.10.01.50)».
        EngineKind::Orca => engine.probe().ok().and_then(|i| i.label.split(' ').next_back().map(str::to_owned)),
        EngineKind::Bambu => engine.probe().ok().map(|i| i.version),
    };
    let asked = asked.unwrap_or_default();
    let number: String = crate::version_number(&asked)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._+-".contains(*c))
        .collect();
    let version = if number.is_empty() || number == "OrcaSlicer" { "unknown".into() } else { number };
    ASKED.lock().unwrap().insert(key, version.clone());
    version
}

fn describe(engines: Vec<Engine>) -> Vec<Installed> {
    let mut all: Vec<_> = engines
        .into_iter()
        .map(|engine| {
            let managed = manifest_version(&engine).is_some();
            let program = (engine.kind == EngineKind::Slicenv).then(|| Program::of(&engine.path));
            (managed, program, version_of(&engine), engine)
        })
        .collect();
    let newest = |program| {
        let own = all.iter().enumerate().filter(|(_, (_, p, ..))| *p == Some(program));
        own.max_by_key(|(_, (_, _, version, _))| numbers(version)).map(|(_, (.., engine))| engine.path.clone())
    };
    let newest = [newest(Program::Rattle), newest(Program::Blood)];
    // Той самий номер у двох місцях: `id` без позначки — в рушія від менеджера.
    all.sort_by_key(|(managed, _, _, engine)| (engine.kind.name(), !managed));
    let mut out: Vec<Installed> = Vec::with_capacity(all.len());
    for (_, program, version, engine) in all {
        let (name, plain) = match (engine.kind, program) {
            (EngineKind::Bambu, _) => ("Bambu Studio", format!("bambu:{version}")),
            (EngineKind::Orca, _) => ("OrcaSlicer", format!("orca:{version}")),
            (EngineKind::Slicenv, program) => {
                let (name, id) = match program {
                    Some(Program::Blood) => ("Slicenv Blood", "slicenv:blood"),
                    _ => ("Slicenv Rattle", "slicenv:rattle"),
                };
                let latest = newest.iter().flatten().any(|path| *path == engine.path);
                (name, if latest { id.to_owned() } else { format!("{id}-{version}") })
            }
        };
        let taken = |id: &str| out.iter().any(|i| i.id == id);
        let id = match taken(&plain) {
            false => plain,
            true => (2..).map(|n| format!("{plain}#{n}")).find(|id| !taken(id)).unwrap_or(plain),
        };
        out.push(Installed { id, name, version, engine });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manage(engines: &Path, family: &str, version: &str, names: &[&str]) -> PathBuf {
        let dir = engines.join(family).join(version);
        fs::create_dir_all(&dir).unwrap();
        for name in names {
            let path = dir.join(name);
            fs::write(&path, "#!/bin/sh\n[ \"$1\" = capabilities ] && echo '{\"slice\":1}'\nexit 0\n").unwrap();
            #[cfg(unix)]
            fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        let exe = dir.join(names[0]);
        let manifest = serde_json::json!({"managed": true, "family": family, "version": version, "executable_path": exe});
        fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        exe
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn ids_are_stable_and_only_exact_ids_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let engines = root.join("engines");
        let orca = manage(&engines, "orca", "2.5.5", &["AppRun"]);
        manage(&engines, "bambu", "02.07.01.62-20260616195227", &["AppRun"]);
        for version in ["0.5.9", "0.5.19"] {
            manage(&engines, "slicenv", version, &["slicenv-engine", "slicenv-preview"]);
        }
        // Ще один OrcaSlicer з тим самим номером, не від менеджера.
        let other = root.join("orca");
        fs::write(&other, "#!/bin/sh\necho 'OrcaSlicer-2.5.5 --slice'\n").unwrap();
        fs::set_permissions(&other, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let other = Engine { kind: EngineKind::Orca, path: other };

        let list = list_in(&root.join("engines.json"), &engines, Some(&other));
        let ids: Vec<_> = list.iter().map(|i| i.id.as_str()).collect();
        for id in [
            "orca:2.5.5", "orca:2.5.5#2", "bambu:02.07.01.62-20260616195227", "slicenv:rattle", "slicenv:blood",
            "slicenv:rattle-0.5.9",
        ] {
            assert_eq!(ids.iter().filter(|i| **i == id).count(), 1, "{id}: {ids:?}");
        }
        assert_eq!(find(&list, "orca:2.5.5").unwrap().engine.path, orca);
        assert_eq!(find(&list, "slicenv:blood").unwrap().version, "0.5.19");

        let path = orca.display().to_string();
        for bad in ["orca:/bin/sh", "slicenv:../../x", "orca", "orca:2.5", "", "slicenv:", &format!("orca:{path}"), &path] {
            let err = find(&list, bad).unwrap_err().to_string();
            assert!(err.contains("no installed engine") && err.contains("slicenv:blood"), "{bad}: {err}");
        }
    }
}
