//! Власні пресети: збереження поверх, дублювання, експорт і імпорт одного JSON, ланцюжок
//! `inherits`, походження значень і порівняння двох пресетів.
//!
//! Формат файлу — той самий, що пишуть OrcaSlicer і Bambu Studio для user-пресетів
//! (`Preset::save`): дельта від батька, `inherits`, `from: "User"`, `version`, `name` і
//! `<kind>_settings_id`. Такий JSON обидва імпортують через «Імпорт конфігурацій»
//! (`PresetBundle::import_json_presets`): тип визначають за `*_settings_id`, батька шукають
//! за `inherits` і без нього файл пропускають.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::Path,
};

use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value, json};

use super::{Kind, PresetStore, read_json, scan, validate_user_name};

/// Службові ключі файлу пресета: ідентичність і походження, а не налаштування друку.
/// Порівняння, фільтр «Лише змінені» й експорт їх не рахують.
pub const META_KEYS: &[&str] = &[
    "name",
    "inherits",
    "include",
    "from",
    "version",
    "instantiation",
    "setting_id",
    "base_id",
    "user_id",
    "updated_time",
    "is_custom_defined",
    "type",
    "description",
    "printer_settings_id",
    "print_settings_id",
    "filament_settings_id",
];

pub fn is_meta_key(key: &str) -> bool {
    META_KEYS.contains(&key)
}

/// Ключі налаштувань, значення яких у `a` і `b` різні (зокрема ключ є лише з одного боку).
/// Одна функція для порівняння пресетів і фільтра «Лише змінені» — вони не розходяться.
pub fn differing_keys(a: &Map<String, Value>, b: &Map<String, Value>) -> BTreeSet<String> {
    a.keys()
        .chain(b.keys())
        .filter(|k| !is_meta_key(k))
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect()
}

impl Kind {
    /// Тип пресета за ключем `*_settings_id`, як його визначають OrcaSlicer і Bambu Studio.
    pub fn of_json(json: &Map<String, Value>) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| json.contains_key(k.settings_key()))
    }
}

/// Що є у файлі, який людина вибрала для імпорту.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportCheck {
    pub kind: Option<Kind>,
    pub name: String,
    /// `inherits` з файлу; `None` — повний профіль без батька.
    pub parent: Option<String>,
    /// Батьківський профіль знайдено серед профілів активного рушія.
    pub parent_found: bool,
}

/// Чому імпорт неможливий; UI показує це людині й нічого не пише.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportProblem {
    /// Немає `*_settings_id`: це не пресет OrcaSlicer / Bambu Studio.
    UnknownKind,
    /// Пресет принтера — поза межами цієї функції.
    MachineNotSupported,
    /// Повний профіль без `inherits`.
    NoParent,
    /// `inherits` вказує на профіль, якого в активному рушії немає.
    ParentMissing(String),
    /// Назва вже зайнята (системним чи власним пресетом).
    NameTaken(String),
    /// Назва порожня чи з недопустимими символами.
    BadName,
}

impl std::fmt::Display for ImportProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKind => write!(f, "Файл не є пресетом OrcaSlicer чи Bambu Studio: немає *_settings_id"),
            Self::MachineNotSupported => write!(f, "Пресети принтера поки не імпортуються — лише процес і філамент"),
            Self::NoParent => write!(f, "У файлі повний профіль без батьківського (inherits) — такий імпорт поки не підтримується"),
            Self::ParentMissing(parent) => write!(f, "Батьківського профілю «{parent}» немає серед профілів активного рушія"),
            Self::NameTaken(name) => write!(f, "Пресет «{name}» уже є — введи іншу назву"),
            Self::BadName => write!(f, "Недопустима назва пресета"),
        }
    }
}

impl std::error::Error for ImportProblem {}

fn settings_id_value(kind: Kind, name: &str) -> Value {
    if kind == Kind::Filament { json!([name]) } else { json!(name) }
}

/// Запис файлу через тимчасовий у тій самій теці й `rename`: обірваний запис не псує пресет.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let directory = path.parent().context("preset has no parent directory")?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".preset-save-")
        .suffix(".tmp")
        .tempfile_in(directory)?;
    tmp.write_all(bytes)?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Новий файл без перезапису наявного (і без переходу за симлінком).
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

impl PresetStore {
    /// Власний пресет програми (не системний і не з конфігу рушія).
    pub fn is_own(&self, kind: Kind, name: &str) -> bool {
        self.get(kind, name).is_some_and(|p| p.own && p.path.starts_with(&self.own_root))
    }

    /// Ланцюжок `inherits` від самого пресета до кореня: `[name, батько, дід, …]`.
    pub fn inherits_chain(&self, kind: Kind, name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = self.get(kind, name);
        while let Some(info) = current {
            if chain.len() > 32 || chain.contains(&info.name) {
                break;
            }
            chain.push(info.name.clone());
            current = info.inherits.as_deref().and_then(|p| self.parent_of(kind, info, p));
        }
        chain
    }

    /// Батько з `inherits` (або `None` для кореня).
    pub fn parent_name(&self, kind: Kind, name: &str) -> Option<String> {
        self.get(kind, name)?.inherits.clone()
    }

    /// Для кожного ключа — профіль ланцюжка, який задав його чинне значення
    /// (сам пресет, батько або шаблон з `include`).
    pub fn value_origins(&self, kind: Kind, name: &str) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if let Some(info) = self.get(kind, name) {
            self.origins_into(kind, info, 0, &mut out);
        }
        out
    }

    fn origins_into(&self, kind: Kind, info: &super::PresetInfo, depth: u32, out: &mut BTreeMap<String, String>) {
        if depth > 32 {
            return;
        }
        let Ok(own) = read_json(&info.path) else { return };
        if let Some(parent) = info.inherits.as_deref().and_then(|p| self.parent_of(kind, info, p)) {
            self.origins_into(kind, parent, depth + 1, out);
        }
        for include in &info.includes {
            if let Some(template) = self.parent_of(kind, info, include) {
                let mut inner = BTreeMap::new();
                self.origins_into(kind, template, depth + 1, &mut inner);
                out.extend(inner.into_iter().filter(|(k, _)| k != "name" && k != "instantiation"));
            }
        }
        for key in own.keys() {
            out.insert(key.clone(), info.name.clone());
        }
    }

    /// Ключі, які пресет змінює відносно свого батька (`inherits`). Для кореня — порожньо.
    pub fn overridden_keys(&self, kind: Kind, name: &str) -> Result<BTreeSet<String>> {
        let Some(parent) = self.parent_name(kind, name) else {
            return Ok(BTreeSet::new());
        };
        Ok(differing_keys(&self.flatten(kind, name)?, &self.flatten(kind, &parent)?))
    }

    fn own_path(&self, kind: Kind, name: &str) -> Result<std::path::PathBuf> {
        let info = self.get(kind, name).with_context(|| format!("Немає пресета «{name}» серед профілів"))?;
        if !info.own || !info.path.starts_with(&self.own_root) {
            bail!("Пресет «{name}» системний — його можна лише зберегти під новою назвою");
        }
        Ok(info.path.clone())
    }

    /// Записує `values` у наявний власний пресет `name` поверх його ключів; службові ключі
    /// й `inherits` лишаються. Системні пресети й пресети рушія не змінюються.
    pub fn update_user(&mut self, kind: Kind, name: &str, values: &Map<String, Value>) -> Result<()> {
        let path = self.own_path(kind, name)?;
        let mut json = read_json(&path)?;
        for (key, value) in values {
            if is_meta_key(key) {
                continue;
            }
            json.insert(key.clone(), value.clone());
        }
        write_atomically(&path, &serde_json::to_vec_pretty(&json)?)?;
        Ok(())
    }

    /// Копія пресета `source` під назвою `new`: ті самі значення й той самий батько.
    /// Власний пресет копіюється файлом, системний — порожньою дельтою від нього самого.
    pub fn duplicate(&mut self, kind: Kind, source: &str, new: &str) -> Result<()> {
        validate_user_name(new)?;
        if self.get(kind, new).is_some() {
            bail!("Пресет «{name}» уже є — введи іншу назву", name = new);
        }
        let info = self.get(kind, source).with_context(|| format!("Немає пресета «{name}» серед профілів", name = source))?;
        let json = if info.own {
            let mut json = read_json(&info.path)?;
            json.insert("name".into(), json!(new));
            json.insert(kind.settings_key().into(), settings_id_value(kind, new));
            json
        } else {
            let flat = self.flatten(kind, source)?;
            let mut json = Map::new();
            let version = flat
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| self.profile_version())
                .context("preset version is required")?;
            json.insert("version".into(), json!(version));
            json.insert("name".into(), json!(new));
            json.insert("from".into(), json!("User"));
            json.insert("inherits".into(), json!(source));
            json.insert(kind.settings_key().into(), settings_id_value(kind, new));
            if let Some(id) = flat.get("filament_id") {
                json.insert("filament_id".into(), id.clone());
            }
            json
        };
        self.write_own(kind, new, &json)
    }

    /// Новий власний пресет із готового JSON; наявні файли не перезаписуються.
    fn write_own(&mut self, kind: Kind, name: &str, json: &Map<String, Value>) -> Result<()> {
        let directory = self.own_root.join(kind.dir());
        fs::create_dir_all(&directory)?;
        let path = directory.join(format!("{name}.json"));
        let info_path = directory.join(format!("{name}.info"));
        if path.exists() || info_path.exists() {
            bail!("Пресет «{name}» уже є — введи іншу назву");
        }
        let mut bytes = serde_json::to_vec_pretty(json)?;
        bytes.push(b'\n');
        write_new(&path, &bytes)?;
        let sidecar = "sync_info = \nuser_id = \nsetting_id = \nbase_id = \nupdated_time = 0\n";
        if let Err(err) = write_new(&info_path, sidecar.as_bytes()) {
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        scan(&directory, kind, None, &mut self.presets);
        for preset in self.presets.values_mut() {
            preset.own = preset.path.starts_with(&self.own_root);
        }
        self.resolve_compatibility();
        Ok(())
    }

    /// JSON власного пресета для OrcaSlicer / Bambu Studio. Батьком стає найближчий не
    /// власний предок (системний профіль): ланцюжок власних пресетів інший слайсер не знає,
    /// тож їхні значення зводяться в одну дельту.
    pub fn export_user(&self, kind: Kind, name: &str) -> Result<Map<String, Value>> {
        let path = self.own_path(kind, name)?;
        let own = read_json(&path)?;
        let chain = self.inherits_chain(kind, name);
        let base = chain
            .iter()
            .skip(1)
            .find(|n| !self.is_own(kind, n))
            .with_context(|| format!("У пресета «{name}» немає системного батька"))?;
        let flat = self.flatten(kind, name)?;
        let parent = self.flatten(kind, base)?;
        let mut out = Map::new();
        let version = own
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| parent.get("version").and_then(Value::as_str).map(str::to_owned))
            .or_else(|| self.profile_version())
            .context("preset version is required")?;
        // `type` GUI ігнорує як метадані, а Orca CLI без нього не приймає файл у `--load-settings`.
        out.insert("type".into(), json!(kind.dir()));
        out.insert("version".into(), json!(version));
        out.insert("name".into(), json!(name));
        out.insert("from".into(), json!("User"));
        out.insert("inherits".into(), json!(base));
        out.insert(kind.settings_key().into(), settings_id_value(kind, name));
        for key in differing_keys(&flat, &parent) {
            if let Some(value) = flat.get(&key) {
                out.insert(key, value.clone());
            }
        }
        // Як у `EditablePreset::save_user`: ідентифікатор матеріалу й варіант екструдера —
        // навіть без змін, рушій за ними зіставляє пресет.
        let extra: &[&str] = match kind {
            Kind::Filament => &["filament_id", "filament_extruder_variant"],
            Kind::Process => &["print_extruder_id", "print_extruder_variant"],
            Kind::Machine => &["printer_extruder_id", "printer_extruder_variant"],
        };
        for &key in extra {
            if let Some(value) = own.get(key).or_else(|| flat.get(key)) {
                out.entry(key).or_insert_with(|| value.clone());
            }
        }
        Ok(out)
    }

    /// Що в файлі імпорту і чи знайдеться його батько.
    pub fn inspect_import(&self, json: &Map<String, Value>) -> ImportCheck {
        let kind = Kind::of_json(json);
        let parent = json
            .get("inherits")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let parent_found = match (kind, &parent) {
            (Some(kind), Some(parent)) => self.get(kind, parent).is_some(),
            _ => false,
        };
        ImportCheck {
            kind,
            name: json.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
            parent,
            parent_found,
        }
    }

    /// Перша причина, чому `json` не можна імпортувати під назвою `name`.
    pub fn import_problem(&self, json: &Map<String, Value>, name: &str) -> Option<ImportProblem> {
        let check = self.inspect_import(json);
        let kind = match check.kind {
            None => return Some(ImportProblem::UnknownKind),
            Some(Kind::Machine) => return Some(ImportProblem::MachineNotSupported),
            Some(kind) => kind,
        };
        let Some(parent) = check.parent else {
            return Some(ImportProblem::NoParent);
        };
        if !check.parent_found {
            return Some(ImportProblem::ParentMissing(parent));
        }
        if validate_user_name(name).is_err() || name.trim() != name {
            return Some(ImportProblem::BadName);
        }
        if self.get(kind, name).is_some() || self.own_root.join(kind.dir()).join(format!("{name}.json")).exists() {
            return Some(ImportProblem::NameTaken(name.to_owned()));
        }
        None
    }

    /// Імпортує пресет із JSON під назвою `name` у власні пресети. Нічого не перезаписує:
    /// зайнята назва чи відсутній батько — помилка [`ImportProblem`].
    pub fn import_user(&mut self, json: &Map<String, Value>, name: &str) -> Result<Kind> {
        if let Some(problem) = self.import_problem(json, name) {
            return Err(problem.into());
        }
        let kind = Kind::of_json(json).context("unknown preset kind")?;
        let mut out = json.clone();
        out.insert("name".into(), json!(name));
        out.insert("from".into(), json!("User"));
        out.insert(kind.settings_key().into(), settings_id_value(kind, name));
        if !out.get("version").is_some_and(Value::is_string) {
            let version = self.profile_version().context("preset version is required")?;
            out.insert("version".into(), json!(version));
        }
        for key in ["setting_id", "base_id", "user_id", "updated_time", "instantiation"] {
            out.remove(key);
        }
        self.write_own(kind, name, &out)?;
        Ok(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Store {
        dir: tempfile::TempDir,
    }

    impl Store {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for kind in Kind::ALL {
                fs::create_dir_all(dir.path().join("system/BBL").join(kind.dir())).unwrap();
            }
            fs::write(dir.path().join("system/BBL.json"), r#"{"name":"BBL","version":"02.01.00.01"}"#).unwrap();
            let put = |kind: Kind, value: Value| {
                let name = value["name"].as_str().unwrap().to_owned();
                fs::write(
                    dir.path().join("system/BBL").join(kind.dir()).join(format!("{name}.json")),
                    value.to_string(),
                )
                .unwrap();
            };
            put(Kind::Process, json!({"name": "fdm_process_common", "instantiation": "false",
                "layer_height": "0.2", "wall_loops": "2", "sparse_infill_density": "15%"}));
            put(Kind::Process, json!({"name": "0.20mm Standard @BBL A1", "inherits": "fdm_process_common",
                "instantiation": "true", "version": "02.01.00.01", "setting_id": "GP004",
                "print_settings_id": "0.20mm Standard @BBL A1", "compatible_printers": ["Bambu Lab A1 0.4 nozzle"],
                "top_shell_layers": "5"}));
            put(Kind::Filament, json!({"name": "fdm_filament_pla", "instantiation": "false",
                "nozzle_temperature": ["220"], "filament_type": ["PLA"]}));
            put(Kind::Filament, json!({"name": "Bambu PLA Basic @BBL A1", "inherits": "fdm_filament_pla",
                "instantiation": "true", "version": "02.01.00.01", "filament_id": "GFA00",
                "filament_settings_id": ["Bambu PLA Basic @BBL A1"],
                "compatible_printers": ["Bambu Lab A1 0.4 nozzle"]}));
            Self { dir }
        }

        fn open(&self) -> PresetStore {
            PresetStore::open_with_own_root(self.dir.path(), &self.dir.path().join("own")).unwrap()
        }

        fn own(&self, kind: Kind, value: Value) {
            let name = value["name"].as_str().unwrap().to_owned();
            let dir = self.dir.path().join("own").join(kind.dir());
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{name}.json")), value.to_string()).unwrap();
        }
    }

    fn mine(store: &Store) {
        store.own(Kind::Process, json!({"name": "Міцний", "inherits": "0.20mm Standard @BBL A1",
            "from": "User", "version": "02.01.00.01", "print_settings_id": "Міцний",
            "wall_loops": "4", "sparse_infill_density": "25%"}));
    }

    #[test]
    fn update_user_overwrites_own_preset_and_keeps_parent() {
        let store = Store::new();
        mine(&store);
        let mut presets = store.open();
        let mut values = Map::new();
        values.insert("wall_loops".into(), json!("5"));
        values.insert("layer_height".into(), json!("0.16"));
        values.insert("inherits".into(), json!("підміна"));
        presets.update_user(Kind::Process, "Міцний", &values).unwrap();
        let presets = presets.reload().unwrap();
        let flat = presets.flatten(Kind::Process, "Міцний").unwrap();
        assert_eq!(flat["wall_loops"], json!("5"));
        assert_eq!(flat["layer_height"], json!("0.16"));
        assert_eq!(flat["sparse_infill_density"], json!("25%"));
        assert_eq!(presets.parent_name(Kind::Process, "Міцний").as_deref(), Some("0.20mm Standard @BBL A1"));
    }

    #[test]
    fn system_preset_is_never_overwritten() {
        let store = Store::new();
        let mut presets = store.open();
        let path = store.dir.path().join("system/BBL/process/0.20mm Standard @BBL A1.json");
        let before = fs::read(&path).unwrap();
        let mut values = Map::new();
        values.insert("wall_loops".into(), json!("9"));
        assert!(presets.update_user(Kind::Process, "0.20mm Standard @BBL A1", &values).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn duplicate_keeps_values_and_parent() {
        let store = Store::new();
        mine(&store);
        let mut presets = store.open();
        presets.duplicate(Kind::Process, "Міцний", "Міцний 2").unwrap();
        assert_eq!(
            presets.flatten(Kind::Process, "Міцний 2").unwrap().get("wall_loops"),
            Some(&json!("4"))
        );
        assert_eq!(presets.parent_name(Kind::Process, "Міцний 2").as_deref(), Some("0.20mm Standard @BBL A1"));
        assert!(presets.is_own(Kind::Process, "Міцний 2"));
        // Назва зайнята — помилка, оригінал не змінено.
        assert!(presets.duplicate(Kind::Process, "Міцний", "Міцний 2").is_err());
        // Системний — дельта без змін від нього самого.
        presets.duplicate(Kind::Process, "0.20mm Standard @BBL A1", "Копія").unwrap();
        let a = presets.flatten(Kind::Process, "Копія").unwrap();
        let b = presets.flatten(Kind::Process, "0.20mm Standard @BBL A1").unwrap();
        assert!(differing_keys(&a, &b).is_empty());
        assert_eq!(presets.parent_name(Kind::Process, "Копія").as_deref(), Some("0.20mm Standard @BBL A1"));
        // Видно для того самого принтера.
        assert!(
            presets.compatible(Kind::Process, "Bambu Lab A1 0.4 nozzle").iter().any(|p| p.name == "Копія")
        );
    }

    #[test]
    fn export_then_import_round_trips_values() {
        let store = Store::new();
        mine(&store);
        // Власний поверх власного: експорт зводить ланцюжок до системного батька.
        store.own(Kind::Process, json!({"name": "Міцний тонкий", "inherits": "Міцний", "from": "User",
            "version": "02.01.00.01", "print_settings_id": "Міцний тонкий", "layer_height": "0.12"}));
        let mut presets = store.open();
        let exported = presets.export_user(Kind::Process, "Міцний тонкий").unwrap();
        assert_eq!(exported["inherits"], json!("0.20mm Standard @BBL A1"));
        assert_eq!(exported["from"], json!("User"));
        assert_eq!(exported["type"], json!("process"));
        assert_eq!(exported["version"], json!("02.01.00.01"));
        assert_eq!(exported["print_settings_id"], json!("Міцний тонкий"));
        assert_eq!(Kind::of_json(&exported), Some(Kind::Process));
        assert!(presets.export_user(Kind::Process, "0.20mm Standard @BBL A1").is_err());

        // Той самий файл назад: назва зайнята — нічого не пишемо.
        assert_eq!(
            presets.import_problem(&exported, "Міцний тонкий"),
            Some(ImportProblem::NameTaken("Міцний тонкий".into()))
        );
        assert!(presets.import_user(&exported, "Міцний тонкий").is_err());
        let kind = presets.import_user(&exported, "Імпортований").unwrap();
        assert_eq!(kind, Kind::Process);
        let original = presets.flatten(Kind::Process, "Міцний тонкий").unwrap();
        let imported = presets.flatten(Kind::Process, "Імпортований").unwrap();
        assert!(differing_keys(&original, &imported).is_empty(), "{:?}", differing_keys(&original, &imported));
        assert!(presets.is_own(Kind::Process, "Імпортований"));

        // Філамент: `filament_id` і вектор `filament_settings_id`.
        store.own(Kind::Filament, json!({"name": "PLA гарячий", "inherits": "Bambu PLA Basic @BBL A1",
            "from": "User", "version": "02.01.00.01", "filament_settings_id": ["PLA гарячий"],
            "filament_id": "GFA00", "nozzle_temperature": ["230"]}));
        let mut presets = presets.reload().unwrap();
        let exported = presets.export_user(Kind::Filament, "PLA гарячий").unwrap();
        assert_eq!(exported["filament_settings_id"], json!(["PLA гарячий"]));
        assert_eq!(exported["filament_id"], json!("GFA00"));
        assert_eq!(exported["nozzle_temperature"], json!(["230"]));
        presets.import_user(&exported, "PLA гарячий 2").unwrap();
        let imported = presets.flatten(Kind::Filament, "PLA гарячий 2").unwrap();
        assert_eq!(imported["nozzle_temperature"], json!(["230"]));
        assert_eq!(imported["filament_settings_id"], json!(["PLA гарячий 2"]));
    }

    #[test]
    fn import_reports_missing_parent_and_unknown_files() {
        let store = Store::new();
        let mut presets = store.open();
        let orphan = json!({"name": "Чужий", "inherits": "0.20mm Standard @Voron", "from": "User",
            "version": "2.3.0.0", "print_settings_id": "Чужий", "wall_loops": "3"});
        let orphan = orphan.as_object().unwrap();
        let check = presets.inspect_import(orphan);
        assert_eq!(check.kind, Some(Kind::Process));
        assert!(!check.parent_found);
        assert_eq!(
            presets.import_problem(orphan, "Чужий"),
            Some(ImportProblem::ParentMissing("0.20mm Standard @Voron".into()))
        );
        assert!(presets.import_user(orphan, "Чужий").is_err());
        assert!(!store.dir.path().join("own/process/Чужий.json").exists());

        let full = json!({"name": "Повний", "print_settings_id": "Повний", "version": "2.3.0.0"});
        assert_eq!(presets.import_problem(full.as_object().unwrap(), "Повний"), Some(ImportProblem::NoParent));
        let junk = json!({"name": "x"});
        assert_eq!(presets.import_problem(junk.as_object().unwrap(), "x"), Some(ImportProblem::UnknownKind));
        let system = json!({"name": "0.20mm Standard @BBL A1", "inherits": "fdm_process_common",
            "print_settings_id": "0.20mm Standard @BBL A1", "version": "1"});
        assert_eq!(
            presets.import_problem(system.as_object().unwrap(), "0.20mm Standard @BBL A1"),
            Some(ImportProblem::NameTaken("0.20mm Standard @BBL A1".into()))
        );
        assert_eq!(presets.import_problem(system.as_object().unwrap(), "a/b"), Some(ImportProblem::BadName));
    }

    #[test]
    fn compare_with_parent_lists_exactly_overridden_keys() {
        let store = Store::new();
        mine(&store);
        let presets = store.open();
        let keys = presets.overridden_keys(Kind::Process, "Міцний").unwrap();
        assert_eq!(keys, BTreeSet::from(["sparse_infill_density".to_owned(), "wall_loops".to_owned()]));
        let chain = presets.inherits_chain(Kind::Process, "Міцний");
        assert_eq!(chain, ["Міцний", "0.20mm Standard @BBL A1", "fdm_process_common"]);
        let origins = presets.value_origins(Kind::Process, "Міцний");
        assert_eq!(origins["wall_loops"], "Міцний");
        assert_eq!(origins["top_shell_layers"], "0.20mm Standard @BBL A1");
        assert_eq!(origins["layer_height"], "fdm_process_common");
    }
}
