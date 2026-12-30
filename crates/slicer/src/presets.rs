//! Профілі Bambu Studio з `~/.config/BambuStudio`.
//!
//! Системні профілі зберігаються «дельтами»: `inherits` вказує на батька, `include` —
//! на шаблони (у т. ч. справжній стартовий G-code A1). Консольний Bambu Studio сам цей
//! ланцюжок не розгортає, тож ми зливаємо його в один повний JSON.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value};

mod user_io;
pub use user_io::{ImportCheck, ImportProblem, META_KEYS, differing_keys, is_meta_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Machine,
    Process,
    Filament,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Machine, Kind::Process, Kind::Filament];

    pub fn dir(self) -> &'static str {
        match self {
            Kind::Machine => "machine",
            Kind::Process => "process",
            Kind::Filament => "filament",
        }
    }

    fn settings_key(self) -> &'static str {
        match self {
            Kind::Machine => "printer_settings_id",
            Kind::Process => "print_settings_id",
            Kind::Filament => "filament_settings_id",
        }
    }
}

fn validate_user_name(name: &str) -> Result<()> {
    if name.trim().is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0', '\n', '\r'])
    {
        bail!("invalid preset name {name:?}");
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct PresetInfo {
    pub name: String,
    path: PathBuf,
    /// `false` — службовий батьківський профіль або шаблон, у списках не показується.
    pub instantiable: bool,
    pub compatible_printers: Vec<String>,
    /// `compatible_printers_condition` після успадкування ключа від батьків.
    pub compatible_printers_condition: String,
    /// Чи ключ `compatible_printers_condition` задано вже в цьому профілі або предку.
    condition_defined: bool,
    inherits: Option<String>,
    includes: Vec<String>,
    /// Вендор системного профілю (тека в каталозі), `None` — користувацький.
    vendor: Option<String>,
    /// Збережений цією програмою (тека [`PresetStore::own_root`]).
    pub own: bool,
}

impl PresetInfo {
    /// Системний профіль рушія (з теки вендора), а не користувацький чи збережений Slicenv.
    pub fn is_system(&self) -> bool {
        self.vendor.is_some()
    }
}

/// Профілі, вибрані в слайсері (Bambu Studio) або збережені в проєкті.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub machine: String,
    pub process: String,
    pub filament: String,
    pub bed_type: String,
}

/// Common upstream plate labels, retained for callers that need an initial UI value.
/// The selected value is passed through unchanged because plate names vary by printer.
pub const BED_TYPES: &[&str] = &[
    "Textured PEI Plate",
    "High Temp Plate",
    "Cool Plate",
    "Engineering Plate",
    "Supertack Plate",
];

/// Files describing the printer's bed in an installed engine (see [`PresetStore::bed_resources`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BedResources {
    pub vendor: String,
    pub model: Option<PathBuf>,
    pub texture: Option<PathBuf>,
    /// `resources/images` with `bbl_bed_*` plate-type SVGs.
    pub images: Option<PathBuf>,
}

/// Модель принтера з каталогу рушія (`<вендор>/machine/<модель>.json`, `machine_model`)
/// разом з профілями, які на неї посилаються через `printer_model`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrinterModel {
    /// Тека вендора в каталозі (`BBL`, `Creality`…).
    pub vendor: String,
    /// Назва моделі (`Bambu Lab A1`), як у `printer_model` профілю.
    pub model: String,
    /// Фото моделі з профілів рушія ([`PresetStore::printer_cover`]).
    pub cover: Option<PathBuf>,
    /// Код пристрою Bambu (`N2S`), якщо вказано в описі моделі.
    pub model_id: Option<String>,
    /// Профілі цієї моделі, які можна вибрати: спершу системні, за абеткою.
    pub machines: Vec<String>,
    /// Системні профілі, що розкладаються на «модель + сопло» ([`nozzle_variants`]),
    /// за діаметром. Решта `machines` (власні, з однаковим варіантом) — окремо.
    pub nozzles: Vec<Nozzle>,
    /// Типи столу, яких модель не підтримує (`not_support_bed_type`), уже як [`bed_type_key`].
    pub unsupported_beds: Vec<String>,
    /// Власні (користувацькі) профілі цієї моделі — «Створити принтер», «Зберегти як…».
    pub custom: Vec<String>,
}

/// Варіант моделі принтера: діаметр сопла (`printer_variant`: «0.4», «0.8HF») і профіль.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Nozzle {
    pub variant: String,
    pub machine: String,
}

/// Які профілі моделі стають її соплами: системні з `printer_variant`, у яких варіант
/// єдиний у моделі. Однаковий варіант у кількох (Raise3D Pro3 0.4 Left / Right / Dual,
/// Creality K1 Max з профілем «K1 0.8»), власні профілі людини й профілі без варіанта
/// не вгадуються — вони лишаються окремими пунктами списку. `entries` — (профіль,
/// системний, варіант). Порядок — за діаметром, далі за написом.
pub fn nozzle_variants(entries: &[(String, bool, Option<String>)]) -> Vec<Nozzle> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for (_, system, variant) in entries {
        if let (true, Some(v)) = (system, variant) {
            *count.entry(v.as_str()).or_default() += 1;
        }
    }
    let mut out: Vec<Nozzle> = entries
        .iter()
        .filter_map(|(name, system, variant)| {
            let v = variant.as_deref().filter(|v| *system && count.get(v) == Some(&1))?;
            Some(Nozzle { variant: v.to_owned(), machine: name.clone() })
        })
        .collect();
    out.sort_by(|a, b| {
        let d = |v: &str| {
            let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
            v[..end].parse::<f64>().unwrap_or(f64::MAX)
        };
        d(&a.variant).total_cmp(&d(&b.variant)).then_with(|| a.variant.cmp(&b.variant))
    });
    out
}

/// Тип столу без різниці в написах рушіїв: OrcaSlicer у `not_support_bed_type` пише
/// «Smooth Cool Plate» / «Smooth PEI Plate», а значення `curr_bed_type` — «Cool Plate» /
/// «High Temp Plate». Невідомий тип — як є.
pub fn bed_type_key(bed_type: &str) -> String {
    let t = bed_type.trim().to_ascii_lowercase();
    match t.as_str() {
        "cool plate" | "smooth cool plate" => "Cool Plate",
        "high temp plate" | "smooth high temp plate" | "smooth pei plate" | "pei plate" => "High Temp Plate",
        "engineering plate" => "Engineering Plate",
        "textured pei plate" => "Textured PEI Plate",
        "textured cool plate" => "Textured Cool Plate",
        "supertack plate" | "cool plate (supertack)" => "Supertack Plate",
        _ => return bed_type.trim().to_owned(),
    }
    .to_owned()
}

/// Файли мініатюри типу столу в `resources/images` рушія (так їх показують самі рушії), за
/// пріоритетом: текстурований PEI у частині збірок Bambu Studio зветься `bed_texture.png`.
pub fn bed_image_files(bed_type: &str) -> &'static [&'static str] {
    match bed_type_key(bed_type).as_str() {
        "Cool Plate" => &["bed_cool.png"],
        "Engineering Plate" => &["bed_engineering.png"],
        "High Temp Plate" => &["bed_high_templ.png"],
        "Textured PEI Plate" => &["bed_pei.png", "bed_texture.png"],
        "Textured Cool Plate" => &["bed_pei_cool.png"],
        "Supertack Plate" => &["bed_cool_supertack.png"],
        _ => &[],
    }
}

/// Усі моделі принтерів каталогу й до якої моделі належить кожен профіль принтера.
#[derive(Clone, Debug, Default)]
pub struct PrinterCatalog {
    /// Bambu Lab першим, далі вендори й моделі за абеткою.
    pub models: Vec<PrinterModel>,
    /// Профіль → індекс у `models`.
    by_machine: HashMap<String, usize>,
}

impl PrinterCatalog {
    /// Модель, до якої належить профіль; `None` — профіль без `printer_model`.
    pub fn model_of(&self, machine: &str) -> Option<&PrinterModel> {
        self.by_machine.get(machine).map(|&i| &self.models[i])
    }

    /// Каталог з готових моделей (для тестів інтерфейсу без файлів рушія).
    pub fn from_models(models: Vec<PrinterModel>) -> Self {
        let by_machine = models
            .iter()
            .enumerate()
            .flat_map(|(i, m)| m.machines.iter().map(move |name| (name.clone(), i)))
            .collect();
        Self { models, by_machine }
    }
}

/// Ключ «Моїх філаментів»: назва профілю без варіанта після `@`. Рушії роблять із одного
/// матеріалу окремий профіль під кожен принтер і сопло («Bambu PLA Basic @BBL A1»,
/// «… @BBL X1C 0.2 nozzle», «Generic PLA @System»), а людина вибирає матеріал один раз.
/// `filament_id` для цього не годиться: в OrcaSlicer 2.4 один `GFL99` мають і «FLSun S1 PLA
/// Silk», і «Peopoly Lancer ABS-GF». Назва ж — те, що людина бачить у списку.
pub fn filament_key(name: &str) -> &str {
    match name.split_once('@') {
        Some((base, _)) if !base.trim().is_empty() => base.trim(),
        _ => name.trim(),
    }
}

/// Філамент з каталогу рушія: усі системні профілі з однаковим [`filament_key`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilamentEntry {
    pub key: String,
    /// `filament_vendor` (Bambu Lab, Generic, Polymaker…), інакше тека вендора.
    pub vendor: String,
    /// `filament_type` (PLA, PETG…); порожньо — не вказано.
    pub material: String,
    /// Системні профілі цього філаменту, за абеткою.
    pub presets: Vec<String>,
}

/// Усі системні філаменти каталогу: Bambu Lab, Generic, далі виробники за абеткою.
#[derive(Clone, Debug, Default)]
pub struct FilamentCatalog {
    pub entries: Vec<FilamentEntry>,
}

impl FilamentCatalog {
    pub fn from_entries(entries: Vec<FilamentEntry>) -> Self {
        Self { entries }
    }
}

#[derive(Clone)]
pub struct PresetStore {
    root: PathBuf,
    own_root: PathBuf,
    presets: HashMap<(Kind, String), PresetInfo>,
    /// Системні профілі кожного вендора окремо. Службові батьки (`fdm_machine_common`,
    /// `fdm_process_common`, `fdm_filament_pla`…) мають однакові імена в усіх вендорів, а
    /// значення різні (Anker: абсолютний E, 3 стінки, cubic). Рушій шукає батька в межах
    /// вендора, тож і ми: інакше чужий батько тихо підміняє ключі.
    /// Після відкриття не змінюється, тож копії сховища ділять одну мапу.
    vendor_presets: Arc<HashMap<(String, Kind, String), PresetInfo>>,
    /// Системні профілі так, як їх зводив Slicenv до виправлення: одна мапа за іменем, де
    /// спільне ім’я займав останній вендор у порядку `read_dir`. Лише щоб упізнати в старих
    /// проєктах значення, які туди потрапили від чужого батька ([`Self::stale_values`]).
    legacy_presets: Arc<HashMap<(Kind, String), PresetInfo>>,
    engine_kind: Option<crate::EngineKind>,
    /// Теки `resources` рушія, з яким відкрито каталог (`…/resources` з `profiles` та
    /// `images`). Каталог може бути з бібліотеки Slicenv (лише JSON) чи з конфігу рушія —
    /// тоді модель столу, логотип і написи типу пластини беремо звідси.
    resources: Vec<PathBuf>,
}

/// Recoverable activation error: the UI can fetch JSON from the matching tag.
#[derive(Debug)]
pub struct ProfileCatalogMissing {
    pub family: crate::EngineKind,
    pub version: String,
    pub opc_only: bool,
}

impl std::fmt::Display for ProfileCatalogMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self.family {
            crate::EngineKind::Orca | crate::EngineKind::Slicenv => "OrcaSlicer",
            crate::EngineKind::Bambu => "Bambu Studio",
        };
        write!(f, "{name} {} постачається без профілів принтерів", self.version)?;
        if self.opc_only {
            // Технічна деталь — для журналу.
            write!(f, " (лише бінарний кеш .opc)")?;
        }
        Ok(())
    }
}
impl std::error::Error for ProfileCatalogMissing {}

/// Теки `resources` встановлених рушіїв поза каталогом профілів: керовані Slicenv,
/// системні пакети й Flatpak. Звідси беруться STL, логотип і написи столу, коли каталог
/// їх не має; файли однакові між версіями, тож годиться будь-який рушій.
fn installed_resource_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for family in ["bambu", "orca"] {
        if let Ok(entries) = fs::read_dir(paths::data_dir().join("engines").join(family)) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path().join("resources")).collect();
            dirs.sort();
            out.extend(dirs.into_iter().rev());
        }
    }
    if cfg!(target_os = "linux") {
        let flatpak = [
            paths::data_home().join("flatpak"),
            PathBuf::from("/var/lib/flatpak"),
        ];
        for (id, app) in [
            ("com.bambulab.BambuStudio", "BambuStudio"),
            ("com.orcaslicer.OrcaSlicer", "OrcaSlicer"),
            ("io.github.softfever.OrcaSlicer", "OrcaSlicer"),
        ] {
            for root in &flatpak {
                out.push(root.join("app").join(id).join("current/active/files/share").join(app));
            }
        }
        for dir in ["/usr/share/BambuStudio", "/usr/share/bambustudio", "/usr/share/OrcaSlicer", "/usr/share/orca-slicer"] {
            out.push(PathBuf::from(dir));
        }
    }
    out.retain(|p| p.is_dir());
    out
}

fn resolve_catalog(
    override_root: Option<PathBuf>,
    packages: &[PathBuf],
    library: &Path,
    family: &str,
    version: &str,
    fallbacks: &[PathBuf],
) -> Option<PathBuf> {
    override_root
        .or_else(|| packages.iter().find(|p| valid_json_tree(p, "BBL")).cloned())
        .or_else(|| library_catalog(library, family, version))
        .or_else(|| {
            fallbacks
                .iter()
                .find(|p| valid_json_tree(p, "BBL"))
                .cloned()
        })
}

/// A cover-image directory or private vendor cache is not a JSON catalog.
fn valid_json_tree(root: &Path, vendor: &str) -> bool {
    [root.to_owned(), root.join("system")].iter().any(|p| {
        p.join(format!("{vendor}.json")).is_file()
            && Kind::ALL
                .iter()
                .all(|kind| p.join(vendor).join(kind.dir()).is_dir())
    })
}

// Numeric components, then prerelease ordering (stable > prerelease).
fn version_key(version: &str) -> (Vec<u64>, bool, String) {
    let version = version.trim_start_matches(['v', 'V']);
    let (numbers, suffix) = version.split_once('-').unwrap_or((version, ""));
    (
        numbers.split('.').map(|n| n.parse().unwrap_or(0)).collect(),
        suffix.is_empty(),
        suffix.to_owned(),
    )
}

fn library_catalog(root: &Path, family: &str, version: &str) -> Option<PathBuf> {
    let mut catalogs: Vec<_> = fs::read_dir(root.join(family))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.')
                || !valid_json_tree(&path, "BBL")
            {
                return None;
            }
            let manifest: Value =
                serde_json::from_slice(&fs::read(path.join("catalog.json")).ok()?).ok()?;
            if manifest["family"].as_str()? != family
                || !manifest["vendors"].as_array()?.iter().any(|v| v == "BBL")
            {
                return None;
            }
            Some((manifest["version"].as_str()?.to_owned(), path))
        })
        .collect();
    catalogs.sort_by_key(|(version, _)| version_key(version));
    catalogs
        .iter()
        .find(|(v, _)| v == version)
        .or_else(|| {
            catalogs
                .iter()
                .rev()
                .find(|(v, _)| version_key(v) <= version_key(version))
        })
        .or_else(|| catalogs.last())
        .map(|(_, p)| p.clone())
}

impl PresetStore {
    pub fn engine_kind(&self) -> Option<crate::EngineKind> {
        self.engine_kind
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn user_root(&self) -> &Path {
        &self.own_root
    }

    /// Engine catalogs remain separate; never inherit a same-named template from
    /// another slicer. A packaged resource tree works without starting its GUI.
    /// Власний рушій Slicenv бере каталог OrcaSlicer ([`crate::Engine::catalog`]).
    pub fn open_for_engine(engine: &crate::Engine) -> Result<Self> {
        let engine = &engine.catalog()?;
        let kind = engine.kind;
        let variable = match kind {
            crate::EngineKind::Bambu => "SLICENV_PROFILE_ROOT",
            crate::EngineKind::Orca | crate::EngineKind::Slicenv => "ORCA_PROFILE_ROOT",
        };
        let own = match kind {
            crate::EngineKind::Bambu => Self::own_root(),
            crate::EngineKind::Orca | crate::EngineKind::Slicenv => Self::own_root().join("orca"),
        };
        if let Some(root) = paths::env(variable) {
            let mut store = Self::open_with_own_root(Path::new(&root), &own)?;
            store.engine_kind = Some(kind);
            return Ok(store);
        }
        let binary = fs::canonicalize(&engine.path).unwrap_or_else(|_| engine.path.clone());
        let mut candidates = Vec::new();
        if let Some(dir) = binary.parent() {
            candidates.push(dir.join("resources/profiles"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("resources/profiles"));
                // macOS: `<App>.app/Contents/MacOS/<exe>` → `Contents/Resources/profiles`
                // (на чутливій до регістру APFS `resources` не збігається).
                if cfg!(target_os = "macos") {
                    candidates.push(parent.join("Resources/profiles"));
                }
            }
        }
        let package_candidates = candidates.clone();
        let version = Self::engine_version(engine);
        let config = Self::default_root().parent().unwrap().to_owned();
        match kind {
            crate::EngineKind::Bambu => {
                candidates.extend(
                    [
                        "/usr/share/BambuStudio/profiles",
                        "/usr/share/bambustudio/profiles",
                    ]
                    .map(PathBuf::from),
                );
                if ["/usr/bin/bambustudio", "/usr/bin/bambu-studio"]
                    .iter()
                    .any(|p| fs::canonicalize(p).ok().as_ref() == Some(&binary))
                {
                    candidates
                        .extend(["BambuStudio", "BambuStudioBeta"].map(|app| config.join(app)));
                }
            }
            crate::EngineKind::Orca | crate::EngineKind::Slicenv => {
                // Custom versions must carry resources or use ORCA_PROFILE_ROOT;
                // a system catalog from a different installation is not a fallback.
                if fs::canonicalize("/usr/bin/orca-slicer").ok().as_ref() == Some(&binary) {
                    candidates.push(config.join("OrcaSlicer"));
                }
            }
        }
        let resolve = || {
            resolve_catalog(
                None,
                &package_candidates,
                &Self::library_root(),
                kind.name(),
                &version,
                &candidates[package_candidates.len()..],
            )
        };
        // Пакет лише з бінарним кешем (.opc, OrcaSlicer ≥ 2.5): профілі читаються з нього
        // в бібліотеку — без мережі. Невдача не фатальна: лишається завантаження з тегу.
        let root = resolve().or_else(|| {
            let package = package_candidates
                .iter()
                .find(|p| p.join("BBL.opc").is_file())?;
            match crate::opc::import_catalog(
                package,
                &Self::library_root(),
                kind.name(),
                &version,
                &["BBL"],
            ) {
                Ok(_) => resolve(),
                Err(e) => {
                    eprintln!("[presets] кеш профілів {} не прочитано: {e:#}", package.display());
                    None
                }
            }
        });
        let root = root.ok_or_else(|| ProfileCatalogMissing {
            family: kind,
            version,
            opc_only: package_candidates
                .iter()
                .any(|p| p.join("BBL.opc").is_file()),
        })?;
        let mut store = Self::open_with_own_root(&root, &own)?;
        store.engine_kind = Some(kind);
        store.resources = package_candidates
            .iter()
            .filter(|p| p.is_dir())
            .filter_map(|p| p.parent().map(Path::to_path_buf))
            .collect();
        Ok(store)
    }

    pub fn library_root() -> PathBuf {
        Self::own_root().parent().unwrap().join("profiles")
    }

    /// Номер версії без назви продукту («OrcaSlicer-2.5.0» → «2.5.0»): ним названо теку
    /// каталогу профілів і git-тег `v<версія>`.
    pub fn engine_version(engine: &crate::Engine) -> String {
        let version = crate::engine::manifest_version(engine)
            .or_else(|| engine.probe().ok().map(|info| info.version))
            .unwrap_or_default();
        crate::engine::version_number(&version).to_owned()
    }

    pub fn reload(&self) -> Result<Self> {
        let mut store = Self::open_with_own_root(&self.root, &self.own_root)?;
        store.engine_kind = self.engine_kind;
        store.resources = self.resources.clone();
        Ok(store)
    }

    /// Перечитує власні пресети типу `kind` після запису чи видалення їхніх файлів. На відміну від
    /// [`Self::reload`] не чіпає каталогу рушія, тож достатньо швидке для потоку інтерфейсу.
    pub fn rescan_own(&mut self, kind: Kind) {
        self.presets.retain(|(k, _), p| *k != kind || !p.own || p.path.is_file());
        scan(&self.own_root.join(kind.dir()), kind, None, &mut self.presets);
        for info in self.presets.values_mut() {
            info.own = info.path.starts_with(&self.own_root);
        }
        self.resolve_compatibility();
    }

    /// Ті самі профілі з тими самими описами (значення з файлів не порівнюються — їх читають щоразу).
    pub fn same_presets(&self, other: &Self) -> bool {
        self.presets == other.presets && self.vendor_presets == other.vendor_presets
    }

    /// `data_dir` Bambu Studio на цій ОС (див. [`paths::vendor_config_dir`]).
    pub fn default_root() -> PathBuf {
        paths::vendor_config_dir("BambuStudio")
    }

    pub fn open_default() -> Result<Self> {
        let config = paths::vendor_config_home();
        // Prefer Bambu Studio's catalog and selection, with installed beta/Orca fallback.
        // Profile fallback does not imply support for another slicer's engine options.
        let primary = ["BambuStudio", "BambuStudioBeta", "OrcaSlicer"]
            .iter()
            .map(|app| config.join(app))
            .find(|root| root.join("system/BBL").is_dir())
            .unwrap_or_else(Self::default_root);
        // Keep one coherent upstream tree: merging same-named base templates from
        // different slicers can silently change a child printer's start G-code.
        // An explicit root is useful when validating a new pinned upstream catalog.
        let primary = paths::env("SLICENV_PROFILE_ROOT")
            .map(PathBuf::from)
            .unwrap_or(primary);
        let own = Self::own_root();
        let mut store = Self::open_with_own_root(&primary, &own)?;
        store.resolve_compatibility();
        Ok(store)
    }

    /// Версія системних профілів (`system/BBL.json`) — нею позначаються збережені дельти.
    pub fn profile_version(&self) -> Option<String> {
        read_json(&if self.root.join("system/BBL.json").is_file() {
            self.root.join("system/BBL.json")
        } else {
            self.root.join("BBL.json")
        })
        .ok()?
        .get("version")?
        .as_str()
        .map(str::to_owned)
    }

    /// Власні пресети програми: конфіг Bambu Studio лишається тільки для читання.
    pub fn own_root() -> PathBuf {
        paths::data_dir().join("presets")
    }

    /// Користувацькі дельти не мають `compatible_printers` — успадковуємо від батьків.
    fn resolve_compatibility(&mut self) {
        let missing: Vec<(Kind, String)> = self
            .presets
            .iter()
            .filter(|(_, p)| p.compatible_printers.is_empty() && p.inherits.is_some())
            .map(|(k, _)| k.clone())
            .collect();
        for (kind, name) in missing {
            let mut current = self.presets[&(kind, name.clone())].clone();
            for _ in 0..32 {
                let Some(info) = current
                    .inherits
                    .as_deref()
                    .and_then(|parent| self.parent_of(kind, &current, parent))
                else {
                    break;
                };
                if !info.compatible_printers.is_empty() {
                    let list = info.compatible_printers.clone();
                    self.presets
                        .get_mut(&(kind, name.clone()))
                        .unwrap()
                        .compatible_printers = list;
                    break;
                }
                current = info.clone();
            }
        }
        // `compatible_printers_condition` успадковується за наявністю ключа:
        // явний порожній рядок у дитині перекриває умову батька.
        let missing: Vec<(Kind, String)> = self
            .presets
            .iter()
            .filter(|(_, p)| !p.condition_defined && p.inherits.is_some())
            .map(|(k, _)| k.clone())
            .collect();
        for (kind, name) in missing {
            let mut current = self.presets[&(kind, name.clone())].clone();
            for _ in 0..32 {
                let Some(info) = current
                    .inherits
                    .as_deref()
                    .and_then(|parent| self.parent_of(kind, &current, parent))
                else {
                    break;
                };
                if info.condition_defined {
                    let condition = info.compatible_printers_condition.clone();
                    let preset = self.presets.get_mut(&(kind, name.clone())).unwrap();
                    preset.compatible_printers_condition = condition;
                    preset.condition_defined = true;
                    break;
                }
                current = info.clone();
            }
        }
    }

    pub fn open(root: &Path) -> Result<Self> {
        Self::open_with_own_root(root, &Self::own_root())
    }

    /// Open an upstream catalog and an application-owned preset directory. Mutations
    /// are restricted to `own_root`; this is public to support isolated app profiles.
    pub fn open_with_own_root(root: &Path, own_root: &Path) -> Result<Self> {
        let system = if root.join("system/BBL").is_dir() {
            root.join("system/BBL")
        } else {
            root.join("BBL")
        };
        if !system.is_dir() {
            bail!("немає каталогу профілів BBL у {}", system.display());
        }
        let mut store = Self {
            root: root.to_owned(),
            own_root: own_root.to_owned(),
            presets: HashMap::new(),
            vendor_presets: Arc::default(),
            legacy_presets: Arc::default(),
            engine_kind: None,
            resources: Vec::new(),
        };
        store.scan_root(root);
        for kind in Kind::ALL {
            scan(&own_root.join(kind.dir()), kind, None, &mut store.presets);
        }
        for info in store.presets.values_mut() {
            info.own = info.path.starts_with(own_root);
        }
        store.resolve_compatibility();
        Ok(store)
    }

    /// Rename one application-owned preset while retaining the save-as JSON and
    /// `.info` sidecar format. Profiles with descendants cannot be renamed.
    pub fn rename_user(&mut self, kind: Kind, old: &str, new: &str) -> Result<()> {
        validate_user_name(new)?;
        let info = self.get(kind, old).context("preset not found")?;
        if !info.own {
            bail!("only application-owned presets can be renamed");
        }
        if old == new {
            bail!("new preset name must differ");
        }
        if self.presets.contains_key(&(kind, new.to_owned())) {
            bail!("preset name already exists");
        }
        if self.has_descendants(kind, old) {
            bail!("preset has descendants");
        }
        let source = info.path.clone();
        if !source.starts_with(&self.own_root) {
            bail!("preset is outside the application preset directory");
        }
        let directory = source.parent().context("preset has no parent directory")?;
        let source_info = source.with_extension("info");
        if source_info.exists() && !source_info.is_file() {
            bail!("preset sidecar is not a regular file");
        }
        let dest = directory.join(format!("{new}.json"));
        let dest_info = directory.join(format!("{new}.info"));
        if dest.exists() || dest_info.exists() {
            bail!("preset destination already exists");
        }
        let mut json = read_json(&source)?;
        json.insert("name".into(), Value::String(new.into()));
        for key in [kind.settings_key()] {
            if json.get(key).and_then(Value::as_str) == Some(old) {
                json.insert(key.into(), Value::String(new.into()));
            } else if let Some(values) = json.get_mut(key).and_then(Value::as_array_mut) {
                for value in values {
                    if value.as_str() == Some(old) {
                        *value = Value::String(new.into());
                    }
                }
            }
        }
        let staged = tempfile::Builder::new()
            .prefix(".preset-rename-")
            .tempdir_in(directory)?;
        let tmp = staged.path().join("new.json");
        let tmp_info = staged.path().join("new.info");
        fs::write(&tmp, serde_json::to_vec_pretty(&json)?)?;
        if source_info.exists() {
            fs::copy(&source_info, &tmp_info)?;
        }
        let backup = staged.path().join("old.json");
        let backup_info = staged.path().join("old.info");
        // hard_link creates without replacement; a racing destination is never overwritten.
        fs::hard_link(&tmp, &dest)?;
        if tmp_info.exists()
            && let Err(err) = fs::hard_link(&tmp_info, &dest_info)
        {
            let _ = fs::remove_file(&dest);
            return Err(err.into());
        }
        let result = (|| -> Result<()> {
            fs::rename(&source, &backup)?;
            if source_info.exists() {
                fs::rename(&source_info, &backup_info)?;
            }
            Ok(())
        })();
        if let Err(err) = result {
            if backup.exists() {
                let _ = fs::rename(&backup, &source);
            }
            if backup_info.exists() {
                let _ = fs::rename(&backup_info, &source_info);
            }
            let _ = fs::remove_file(&dest);
            if tmp_info.exists() {
                let _ = fs::remove_file(&dest_info);
            }
            return Err(err);
        }
        drop(staged);
        self.presets.remove(&(kind, old.to_owned()));
        scan(directory, kind, None, &mut self.presets);
        for preset in self.presets.values_mut() {
            preset.own = preset.path.starts_with(&self.own_root);
        }
        self.resolve_compatibility();
        Ok(())
    }

    /// Delete one application-owned preset and its optional `.info` sidecar.
    pub fn delete_user(&mut self, kind: Kind, name: &str) -> Result<()> {
        let info = self.get(kind, name).context("preset not found")?;
        if !info.own {
            bail!("only application-owned presets can be deleted");
        }
        if !info.path.starts_with(&self.own_root) {
            bail!("preset is outside the application preset directory");
        }
        if self.has_descendants(kind, name) {
            bail!("preset has descendants");
        }
        let path = info.path.clone();
        let sidecar = path.with_extension("info");
        if sidecar.exists() && !sidecar.is_file() {
            bail!("preset sidecar is not a regular file");
        }
        let directory = path.parent().context("preset has no parent directory")?;
        let staged = tempfile::Builder::new()
            .prefix(".preset-delete-")
            .tempdir_in(directory)?;
        let backup = staged.path().join("preset.json");
        let backup_sidecar = staged.path().join("preset.info");
        fs::rename(&path, &backup)?;
        if sidecar.exists()
            && let Err(err) = fs::rename(&sidecar, &backup_sidecar)
        {
            let _ = fs::rename(&backup, &path);
            return Err(err.into());
        }
        self.presets.remove(&(kind, name.to_owned()));
        Ok(())
    }

    fn has_descendants(&self, kind: Kind, name: &str) -> bool {
        self.presets.iter().any(|((k, _), p)| {
            *k == kind
                && (p.inherits.as_deref() == Some(name) || p.includes.iter().any(|n| n == name))
        })
    }

    fn scan_root(&mut self, root: &Path) {
        let system = if root.join("system/BBL").is_dir() {
            root.join("system/BBL")
        } else {
            root.join("BBL")
        };
        let base = system.parent().unwrap();
        let listed: Vec<String> = fs::read_dir(base)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|v| v.path().is_dir() && base.join(v.file_name()).with_extension("json").is_file())
            .filter_map(|v| v.file_name().into_string().ok())
            .collect();
        // BBL, потім бібліотека філаментів Orca, далі решта за абеткою: порядок визначає,
        // чий профіль займе спільне ім’я в загальному списку (раніше — порядок `read_dir`).
        let mut vendors: Vec<String> = listed.iter().filter(|v| *v != "BBL").cloned().collect();
        vendors.sort_by_key(|v| (v != LIBRARY_VENDOR, v.clone()));
        vendors.insert(0, "BBL".into());
        // Читання — паралельно (в Orca 12 тисяч файлів), вставка — у тому самому порядку, що й
        // по одному: у межах теки вендора виграє останній файл, між вендорами — перший вендор.
        let mut files = Vec::new();
        for vendor in &vendors {
            for kind in Kind::ALL {
                let mut paths = Vec::new();
                list_json(&base.join(vendor).join(kind.dir()), &mut paths);
                files.extend(paths.into_iter().map(|path| (vendor.as_str(), kind, path)));
            }
        }
        let mut infos = read_presets(&files).into_iter();
        let mut by_vendor = HashMap::with_capacity(files.len());
        for group in files.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let (vendor, kind, _) = group[0];
            let mut own = HashMap::new();
            for info in infos.by_ref().take(group.len()).flatten() {
                own.insert(info.name.clone(), info);
            }
            for (name, info) in own {
                self.presets
                    .entry((kind, name.clone()))
                    .or_insert_with(|| info.clone());
                by_vendor.insert((vendor.to_owned(), kind, name), info);
            }
        }
        // Старий порядок: BBL, далі вендори як віддав `read_dir`, кожен перезаписує попередніх.
        let mut legacy = HashMap::new();
        for vendor in std::iter::once("BBL").chain(listed.iter().map(String::as_str).filter(|v| *v != "BBL")) {
            for (key, info) in &by_vendor {
                if key.0 == vendor {
                    legacy.insert((key.1, key.2.clone()), info.clone());
                }
            }
        }
        self.vendor_presets = Arc::new(by_vendor);
        self.legacy_presets = Arc::new(legacy);
        // User presets override system presets with the same name.
        if let Ok(users) = fs::read_dir(root.join("user")) {
            for user in users.flatten() {
                for kind in Kind::ALL {
                    scan(&user.path().join(kind.dir()), kind, None, &mut self.presets);
                }
            }
        }
    }

    /// Батько `child`, як його знаходить рушій: системний профіль — у своєму вендорі, далі в
    /// бібліотеці філаментів Orca; користувацький — серед усіх профілів.
    fn parent_of(&self, kind: Kind, child: &PresetInfo, parent: &str) -> Option<&PresetInfo> {
        if let Some(vendor) = &child.vendor {
            for vendor in [vendor.as_str(), LIBRARY_VENDOR] {
                if let Some(info) =
                    self.vendor_presets.get(&(vendor.to_owned(), kind, parent.to_owned()))
                {
                    return Some(info);
                }
            }
        }
        self.get(kind, parent)
    }

    /// Vendor of the system ancestor, also for an application-owned machine.
    pub fn vendor_for_machine(&self, machine: &str) -> Option<String> {
        let mut info = self.get(Kind::Machine, machine)?;
        for _ in 0..32 {
            if let Some(vendor) = &info.vendor {
                return Some(vendor.clone());
            }
            if !info.own {
                let relative = info.path.strip_prefix(&self.root).ok()?;
                let mut parts = relative.components();
                let first = parts.next()?.as_os_str().to_str()?;
                let vendor = if first == "system" {
                    parts.next()?.as_os_str().to_str()?
                } else {
                    first
                };
                if vendor != "user" {
                    return Some(vendor.to_owned());
                }
            }
            info = self.parent_of(Kind::Machine, info, info.inherits.as_deref()?)?;
        }
        None
    }

    pub fn get(&self, kind: Kind, name: &str) -> Option<&PresetInfo> {
        self.presets.get(&(kind, name.to_owned()))
    }

    /// Найближчий системний профіль, який можна вибрати, у ланцюжку `inherits` (сам `name`,
    /// якщо він системний): база для власного профілю на основі вибраного.
    pub fn system_ancestor(&self, kind: Kind, name: &str) -> Option<String> {
        let mut info = self.get(kind, name)?;
        for _ in 0..32 {
            if info.is_system() && info.instantiable {
                return Some(info.name.clone());
            }
            info = self.parent_of(kind, info, info.inherits.as_deref()?)?;
        }
        None
    }

    /// Профілі, які можна вибрати для цього принтера, за абеткою.
    pub fn compatible(&self, kind: Kind, machine: &str) -> Vec<&PresetInfo> {
        // Власний принтер сумісний з усім, з чим сумісні його системні предки.
        let mut machines = vec![machine.to_owned()];
        let mut current = self.get(Kind::Machine, machine);
        while let Some(info) = current {
            let Some(parent) = info.inherits.as_deref() else { break };
            if machines.len() > 32 || machines.iter().any(|m| m == parent) {
                break;
            }
            machines.push(parent.to_owned());
            current = self.parent_of(Kind::Machine, info, parent);
        }
        let mut list: Vec<_> = self
            .presets
            .iter()
            .filter(|((k, _), p)| {
                *k == kind
                    && p.instantiable
                    && (kind == Kind::Machine
                        || p.compatible_printers.iter().any(|m| machines.contains(m)))
            })
            .map(|(_, p)| p)
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    /// Як [`Self::compatible`], але профілі з порожнім `compatible_printers` і непорожньою
    /// `compatible_printers_condition`, що дає `Some(true)` на принтері, теж сумісні.
    /// Порожній список без умови й далі несумісний; невідома умова — теж (`None`).
    pub fn compatible_with_conditions(&self, kind: Kind, machine: &str) -> Vec<&PresetInfo> {
        let mut machines = vec![machine.to_owned()];
        let mut current = self.get(Kind::Machine, machine);
        while let Some(info) = current {
            let Some(parent) = info.inherits.as_deref() else { break };
            if machines.len() > 32 || machines.iter().any(|m| m == parent) {
                break;
            }
            machines.push(parent.to_owned());
            current = self.parent_of(Kind::Machine, info, parent);
        }
        let printer = if kind == Kind::Machine {
            None
        } else {
            self.flatten(Kind::Machine, machine).ok().map(|mut cfg| {
                // У рушії `printer_notes` є завжди (типово порожній рядок), а в JSON-профілях
                // його часто нема — без нього умови з `printer_notes=~` давали б None.
                cfg.entry("printer_notes")
                    .or_insert_with(|| Value::String(String::new()));
                cfg
            })
        };
        let mut list: Vec<_> = self
            .presets
            .iter()
            .filter(|((k, _), p)| {
                if *k != kind || !p.instantiable {
                    return false;
                }
                if kind == Kind::Machine
                    || p.compatible_printers.iter().any(|m| machines.contains(m))
                {
                    return true;
                }
                if !p.compatible_printers.is_empty() {
                    return false;
                }
                let condition = p.compatible_printers_condition.trim();
                !condition.is_empty()
                    && printer.as_ref().is_some_and(|cfg| {
                        crate::condition::eval_condition(condition, cfg) == Some(true)
                    })
            })
            .map(|(_, p)| p)
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    /// Upstream defaults associated with a printer preset, if installed and selectable.
    pub fn defaults_for_machine(&self, machine: &str) -> Option<Selection> {
        let preset = self.get(Kind::Machine, machine)?;
        let config = self.flatten(Kind::Machine, machine).ok()?;
        let process = config.get("default_print_profile")?.as_str()?.to_owned();
        let filament = config.get("default_filament_profile")?;
        let filament = filament.as_str().map(str::to_owned).or_else(|| {
            filament
                .as_array()?
                .iter()
                .find_map(Value::as_str)
                .map(str::to_owned)
        })?;
        let selection = Selection {
            machine: preset.name.clone(),
            process,
            filament,
            bed_type: config
                .get("default_bed_type")
                .and_then(Value::as_str)
                .unwrap_or(BED_TYPES[0])
                .into(),
        };
        let selection = self.sanitize(selection);
        (!selection.process.is_empty() && !selection.filament.is_empty()).then_some(selection)
    }

    /// Bambu device code declared by the upstream machine model (including user children).
    pub fn machine_model_id(&self, machine: &str) -> Option<String> {
        let config = self.flatten(Kind::Machine, machine).ok()?;
        let model = config.get("printer_model")?.as_str()?;
        if model.contains(['/', '\\']) || model == "." || model == ".." {
            return None;
        }
        let base = if self.root.join("system/BBL").is_dir() {
            self.root.join("system")
        } else {
            self.root.clone()
        };
        let vendor = self.vendor_for_machine(machine)?;
        let json = read_json(
            &base
                .join(vendor)
                .join("machine")
                .join(format!("{model}.json")),
        )
        .ok()?;
        json.get("model_id")?.as_str().map(str::to_owned)
    }

    /// Зображення моделі принтера з профілів рушія (`<вендор>/<модель>_cover.png`), якщо є.
    /// Нічого не копіюється — лише шлях до файлу встановленого рушія.
    pub fn printer_cover(&self, vendor: &str, model: &str) -> Option<PathBuf> {
        self.printer_cover_in(vendor, model, &installed_resource_dirs())
    }

    fn printer_cover_in(&self, vendor: &str, model: &str, installed: &[PathBuf]) -> Option<PathBuf> {
        if [vendor, model].iter().any(|p| p.is_empty() || p.contains(['/', '\\']) || *p == "." || *p == "..") {
            return None;
        }
        let file = format!("{model}_cover.png");
        // Каталог профілів буває копією без картинок — тоді з `resources` встановлених рушіїв.
        std::iter::once(self.vendor_base().join(vendor).join(&file))
            .chain(installed.iter().map(|dir| dir.join("profiles").join(vendor).join(&file)))
            .find(|path| path.is_file())
    }

    /// Тека з теками вендорів: `<root>/system` у конфігу рушія або сам `<root>`.
    fn vendor_base(&self) -> PathBuf {
        if self.root.join("system/BBL").is_dir() { self.root.join("system") } else { self.root.clone() }
    }

    /// `printer_model` і `printer_variant` профілю принтера: власні ключі або найближчі в
    /// ланцюжку `inherits`. `memo` — уже прочитані файли (батьки спільні для сотень профілів).
    fn printer_model_of(
        &self,
        machine: &str,
        memo: &mut HashMap<PathBuf, (Option<String>, Option<String>)>,
    ) -> (Option<String>, Option<String>) {
        let (mut model, mut variant) = (None, None);
        let Some(mut info) = self.get(Kind::Machine, machine) else { return (None, None) };
        for _ in 0..32 {
            let own = memo
                .entry(info.path.clone())
                .or_insert_with(|| {
                    let json = read_json(&info.path).ok();
                    let field = |key: &str| {
                        json.as_ref()?
                            .get(key)?
                            .as_str()
                            .map(str::trim)
                            .filter(|m| !m.is_empty())
                            .map(str::to_owned)
                    };
                    (field("printer_model"), field("printer_variant"))
                })
                .clone();
            model = model.or(own.0);
            variant = variant.or(own.1);
            if model.is_some() && variant.is_some() {
                break;
            }
            let Some(parent) = info.inherits.as_deref().and_then(|p| self.parent_of(Kind::Machine, info, p)) else {
                break;
            };
            info = parent;
        }
        (model, variant)
    }

    /// Типи столу для профілю принтера: звичні для рушія (OrcaSlicer ще має «Textured Cool
    /// Plate») без тих, що модель не підтримує (`not_support_bed_type`).
    pub fn bed_types_for(&self, unsupported: &[String]) -> Vec<String> {
        let mut out: Vec<String> = BED_TYPES.iter().map(|s| s.to_string()).collect();
        if self.engine_kind == Some(crate::EngineKind::Orca) {
            out.push("Textured Cool Plate".into());
        }
        out.retain(|t| !unsupported.contains(t));
        out
    }

    /// Мініатюра типу столу з `resources/images` рушія ([`bed_image_file`]), якщо є.
    pub fn bed_image(&self, bed_type: &str) -> Option<PathBuf> {
        self.bed_image_in(bed_type, &installed_resource_dirs())
    }

    fn bed_image_in(&self, bed_type: &str, installed: &[PathBuf]) -> Option<PathBuf> {
        let base = self.vendor_base();
        let dirs: Vec<PathBuf> = [self.root.parent(), base.parent()]
            .into_iter()
            .flatten()
            .map(Path::to_path_buf)
            .chain(self.resources.iter().cloned())
            .chain(installed.iter().cloned())
            .collect();
        dirs.iter()
            .flat_map(|dir| bed_image_files(bed_type).iter().map(move |file| dir.join("images").join(file)))
            .find(|p| p.is_file())
    }

    /// Моделі принтерів каталогу, згруповані з їхніми профілями. Читає файли — викликати
    /// у фоні (на OrcaSlicer 2.4: ~1500 профілів, ~400 моделей).
    pub fn printer_catalog(&self) -> PrinterCatalog {
        self.printer_catalog_in(&installed_resource_dirs())
    }

    fn printer_catalog_in(&self, installed: &[PathBuf]) -> PrinterCatalog {
        let mut memo = HashMap::new();
        let mut groups: HashMap<(String, String), Vec<(bool, String, Option<String>)>> = HashMap::new();
        for info in self.compatible(Kind::Machine, "") {
            let (Some(model), variant) = self.printer_model_of(&info.name, &mut memo) else { continue };
            let Some(vendor) = self.vendor_for_machine(&info.name) else { continue };
            let system = info.vendor.is_some();
            groups.entry((vendor, model)).or_default().push((!system, info.name.clone(), variant));
        }
        let base = self.vendor_base();
        let mut models: Vec<PrinterModel> = groups
            .into_iter()
            .map(|((vendor, model), mut machines)| {
                machines.sort();
                let safe = !model.contains(['/', '\\']) && model != "." && model != "..";
                let json = safe
                    .then(|| read_json(&base.join(&vendor).join("machine").join(format!("{model}.json"))).ok())
                    .flatten();
                let model_id = json
                    .as_ref()
                    .and_then(|json| json.get("model_id")?.as_str().map(str::to_owned))
                    .filter(|id| !id.is_empty());
                let unsupported_beds = json
                    .as_ref()
                    .and_then(|json| json.get("not_support_bed_type")?.as_str().map(str::to_owned))
                    .map(|list| list.split(';').filter(|t| !t.trim().is_empty()).map(bed_type_key).collect())
                    .unwrap_or_default();
                let entries: Vec<(String, bool, Option<String>)> =
                    machines.iter().map(|(user, name, variant)| (name.clone(), !user, variant.clone())).collect();
                let custom = machines.iter().filter(|(user, ..)| *user).map(|(_, name, _)| name.clone()).collect();
                PrinterModel {
                    custom,
                    cover: self.printer_cover_in(&vendor, &model, installed),
                    model_id,
                    nozzles: nozzle_variants(&entries),
                    unsupported_beds,
                    machines: machines.into_iter().map(|(_, name, _)| name).collect(),
                    vendor,
                    model,
                }
            })
            .collect();
        models.sort_by_cached_key(|m| (m.vendor != "BBL", m.vendor.to_lowercase(), m.model.to_lowercase()));
        PrinterCatalog::from_models(models)
    }

    /// `filament_vendor` і `filament_type` профілю: власні або найближчі в ланцюжку `inherits`.
    fn filament_traits<'a>(
        &'a self,
        mut info: &'a PresetInfo,
        memo: &mut HashMap<PathBuf, (Option<String>, Option<String>)>,
    ) -> (Option<String>, Option<String>) {
        let first = |value: &Value| match value {
            Value::String(s) => Some(s.trim().to_owned()),
            Value::Array(items) => items.first()?.as_str().map(|s| s.trim().to_owned()),
            _ => None,
        }
        .filter(|s| !s.is_empty());
        let (mut vendor, mut material) = (None, None);
        for _ in 0..32 {
            let own = memo
                .entry(info.path.clone())
                .or_insert_with(|| {
                    let json = read_json(&info.path).ok();
                    let field = |key: &str| json.as_ref().and_then(|j| first(j.get(key)?));
                    (field("filament_vendor"), field("filament_type"))
                })
                .clone();
            vendor = vendor.or(own.0);
            material = material.or(own.1);
            if vendor.is_some() && material.is_some() {
                break;
            }
            let Some(parent) = info.inherits.as_deref().and_then(|p| self.parent_of(Kind::Filament, info, p)) else {
                break;
            };
            info = parent;
        }
        (vendor, material)
    }

    /// Системні філаменти, згруповані за [`filament_key`]. Читає файли — викликати у фоні
    /// (OrcaSlicer 2.4: ~6000 профілів, ~1200 філаментів).
    pub fn filament_catalog(&self) -> FilamentCatalog {
        let mut infos: Vec<&PresetInfo> = self
            .presets
            .iter()
            .filter(|((kind, _), p)| *kind == Kind::Filament && p.instantiable && p.is_system())
            .map(|(_, p)| p)
            .collect();
        infos.sort_by(|a, b| a.name.cmp(&b.name));
        let mut memo = HashMap::new();
        let mut groups: HashMap<String, FilamentEntry> = HashMap::new();
        for info in infos {
            let key = filament_key(&info.name);
            let entry = groups.entry(key.to_owned()).or_insert_with(|| {
                let (vendor, material) = self.filament_traits(info, &mut memo);
                FilamentEntry {
                    key: key.to_owned(),
                    vendor: vendor.or_else(|| info.vendor.clone()).unwrap_or_default(),
                    material: material.unwrap_or_default(),
                    presets: Vec::new(),
                }
            });
            entry.presets.push(info.name.clone());
        }
        let mut entries: Vec<FilamentEntry> = groups.into_values().collect();
        entries.sort_by_cached_key(|e| {
            let rank = match e.vendor.as_str() {
                "Bambu Lab" => 0,
                "Generic" => 1,
                _ => 2,
            };
            (rank, e.vendor.to_lowercase(), e.key.to_lowercase())
        });
        FilamentCatalog::from_entries(entries)
    }

    /// Ключі ([`filament_key`]) філаментів, сумісних хоча б з одним із профілів принтера.
    pub fn compatible_filament_keys<'a>(&self, machines: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
        let mut keys = HashSet::new();
        for machine in machines {
            for info in self.compatible(Kind::Filament, machine) {
                if !keys.contains(filament_key(&info.name)) {
                    keys.insert(filament_key(&info.name).to_owned());
                }
            }
        }
        keys
    }

    /// Bed visuals declared by the upstream machine model (`bed_model`, `bed_texture`)
    /// and the engine's `images` directory with plate-type SVGs. Paths are only
    /// returned when the files exist; nothing is copied.
    pub fn bed_resources(&self, machine: &str) -> Option<BedResources> {
        self.bed_resources_in(machine, &installed_resource_dirs())
    }

    /// [`Self::bed_resources`] з явним списком запасних тек `resources` (для тестів).
    fn bed_resources_in(&self, machine: &str, installed: &[PathBuf]) -> Option<BedResources> {
        let config = self.flatten(Kind::Machine, machine).ok()?;
        let model = config.get("printer_model")?.as_str()?;
        if model.contains(['/', '\\']) || model == "." || model == ".." {
            return None;
        }
        let base = if self.root.join("system/BBL").is_dir() {
            self.root.join("system")
        } else {
            self.root.clone()
        };
        let vendor = self.vendor_for_machine(machine)?;
        let dir = base.join(&vendor);
        let json = read_json(&dir.join("machine").join(format!("{model}.json"))).ok()?;
        // Де шукати: каталог профілів, потім `resources` свого рушія, потім інші встановлені
        // рушії. Каталог з бібліотеки Slicenv чи з `~/.config/<рушій>/system` не має ні
        // `images`, ні (у бібліотеці) STL і SVG столу.
        let resources: Vec<PathBuf> = [self.root.parent(), base.parent()]
            .into_iter()
            .flatten()
            .map(Path::to_path_buf)
            .chain(self.resources.iter().cloned())
            .chain(installed.iter().cloned())
            .collect();
        let vendor_dirs: Vec<PathBuf> = std::iter::once(dir.clone())
            .chain(resources.iter().map(|r| r.join("profiles").join(&vendor)))
            .collect();
        let file = |key: &str| {
            let name = json
                .get(key)
                .and_then(Value::as_str)
                .filter(|f| !f.is_empty() && !f.contains(['/', '\\']) && *f != "..")?;
            vendor_dirs
                .iter()
                .map(|d| d.join(name))
                .find(|p| p.is_file())
        };
        let images = resources
            .iter()
            .map(|p| p.join("images"))
            .find(|p| p.join("bbl_bed_pte_left.svg").is_file());
        Some(BedResources {
            vendor,
            model: file("bed_model"),
            texture: file("bed_texture"),
            images,
        })
    }

    /// Axis-aligned bounds of the upstream printer's printable area, in millimeters.
    /// Bambu machines have rectangular beds; polygon/exclusion validation remains
    /// the slicing engine's responsibility.
    pub fn bed_bounds(&self, machine: &str) -> Option<([f64; 2], [f64; 2])> {
        let config = self.flatten(Kind::Machine, machine).ok()?;
        let points = config.get("printable_area")?.as_array()?;
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for point in points {
            let (x, y) = point.as_str()?.split_once('x')?;
            let point = [x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?];
            if !point.iter().all(|v| v.is_finite()) {
                return None;
            }
            for axis in 0..2 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
        (hi[0] > lo[0] && hi[1] > lo[1]).then_some((lo, hi))
    }

    /// Висота робочої зони принтера, мм.
    pub fn printable_height(&self, machine: &str) -> Option<f64> {
        let config = self.flatten(Kind::Machine, machine).ok()?;
        let value = config.get("printable_height")?;
        let height = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())?;
        (height.is_finite() && height > 0.0).then_some(height)
    }

    /// Повний профіль: батьки → шаблони з `include` → власні ключі.
    pub fn flatten(&self, kind: Kind, name: &str) -> Result<Map<String, Value>> {
        let info = self
            .get(kind, name)
            .with_context(|| format!("немає профілю {} «{name}»", kind.dir()))?;
        self.flatten_info(kind, info, 0, &|child, parent| self.parent_of(kind, child, parent))
    }

    /// Як [`Self::flatten`] до виправлення: батьки й шаблони — за одним лише іменем, з мапи,
    /// де спільне службове ім’я займав останній просканований вендор.
    fn legacy_flatten(&self, kind: Kind, name: &str) -> Result<Map<String, Value>> {
        let lookup = |name: &str| {
            self.get(kind, name)
                .filter(|p| p.vendor.is_none())
                .or_else(|| self.legacy_presets.get(&(kind, name.to_owned())))
        };
        let info = lookup(name).with_context(|| format!("немає профілю {} «{name}»", kind.dir()))?;
        self.flatten_info(kind, info, 0, &|_, parent| lookup(parent))
    }

    /// Ключі, які Slicenv до виправлення розгортав інакше (від батька чужого вендора), з тим
    /// старим значенням. Таке значення в проєкті, збереженому тоді, — не правка користувача,
    /// а наслідок помилки. Сюди входять і ключі, яких у правильному ланцюжку немає зовсім
    /// (рушій бере свій дефолт): `use_relative_e_distances` = 0 від Anker у пресеті BBL.
    pub fn stale_values(&self, kind: Kind, name: &str) -> Map<String, Value> {
        let (Ok(legacy), Ok(current)) = (self.legacy_flatten(kind, name), self.flatten(kind, name)) else {
            return Map::new();
        };
        legacy
            .into_iter()
            .filter(|(key, value)| current.get(key) != Some(value))
            .collect()
    }

    /// [`Self::stale_values`], які справді є в конфігу проєкту `config` з тим самим значенням і
    /// не позначені Bambu Studio як змінені користувачем (`different_settings_to_system`):
    /// навмисні 3 стінки в проєкті Bambu Studio лишаються правкою.
    pub fn stale_project_values(&self, kind: Kind, name: &str, config: &Map<String, Value>) -> Map<String, Value> {
        let edited: std::collections::HashSet<&str> = config
            .get("different_settings_to_system")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .flat_map(|s| s.split(';'))
            .collect();
        self.stale_values(kind, name)
            .into_iter()
            .filter(|(key, old)| !edited.contains(key.as_str()) && config.get(key) == Some(old))
            .collect()
    }

    fn flatten_info<'a>(
        &'a self,
        kind: Kind,
        info: &'a PresetInfo,
        depth: u32,
        lookup: &dyn Fn(&'a PresetInfo, &str) -> Option<&'a PresetInfo>,
    ) -> Result<Map<String, Value>> {
        if depth > 32 {
            bail!("зациклений inherits у профілі «{}»", info.name);
        }
        let own = read_json(&info.path)?;
        let related = |name: &str| {
            lookup(info, name)
                .with_context(|| format!("немає профілю {} «{name}» (батько «{}»)", kind.dir(), info.name))
        };

        let mut out = match own
            .get("inherits")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            Some(parent) => self.flatten_info(kind, related(parent)?, depth + 1, lookup)?,
            None => Map::new(),
        };
        for include in own
            .get("include")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(include) = include.as_str() else {
                continue;
            };
            let template = self.flatten_info(kind, related(include)?, depth + 1, lookup)?;
            out.extend(
                template
                    .into_iter()
                    .filter(|(k, _)| k != "name" && k != "instantiation"),
            );
        }
        out.extend(own);
        out.remove("inherits");
        out.remove("include");
        Ok(out)
    }

    /// Що зараз вибрано в Bambu Studio чи OrcaSlicer (`<застосунок>.conf` → `presets`).
    pub fn studio_selection(&self) -> Option<Selection> {
        self.studio_choice().map(|(selection, _)| selection)
    }

    /// Те саме, що [`Self::studio_selection`], і звідки це взято.
    pub fn studio_choice(&self) -> Option<(Selection, crate::EngineKind)> {
        self.studio_choice_in(&paths::vendor_config_home())
    }

    /// Каталог профілів часто лежить у теці рушія, а вибір — завжди в теці налаштувань
    /// застосунку. Спершу файл поруч із каталогом, далі — застосунок того самого рушія, потім
    /// інший: назви системних принтерів у них спільні. Беремо лише принтер, який тут є.
    fn studio_choice_in(&self, config: &Path) -> Option<(Selection, crate::EngineKind)> {
        use crate::EngineKind::{Bambu, Orca};
        let own = |dir: &str| config.join(dir);
        let mut places = vec![
            (self.root.clone(), "BambuStudio.conf", Bambu),
            (self.root.clone(), "OrcaSlicer.conf", Orca),
        ];
        let bambu = [
            (own("BambuStudio"), "BambuStudio.conf", Bambu),
            (own("BambuStudioBeta"), "BambuStudio.conf", Bambu),
        ];
        let orca = (own("OrcaSlicer"), "OrcaSlicer.conf", Orca);
        if self.engine_kind == Some(Orca) {
            places.push(orca);
            places.extend(bambu);
        } else {
            places.extend(bambu);
            places.push(orca);
        }
        places
            .into_iter()
            .find_map(|(dir, file, kind)| Some((self.studio_selection_from(&dir, file)?, kind)))
    }

    fn studio_selection_from(&self, dir: &Path, file: &str) -> Option<Selection> {
        let text = fs::read_to_string(dir.join(file)).ok()?;
        // На Windows після JSON іде рядок «# MD5 checksum …»: читаємо лише перше значення.
        let conf: Value = serde_json::Deserializer::from_str(&text).into_iter().next()?.ok()?;
        let presets = conf.get("presets")?;
        let str_of = |key: &str| presets.get(key)?.as_str().map(str::to_owned);
        let known = |kind: Kind, name: &str| self.get(kind, name).is_some_and(|p| p.instantiable);
        let saved = str_of("machine").filter(|m| !m.is_empty())?;
        // Власний профіль Studio, якого в цьому каталозі немає, — принтер, на основі якого він.
        let machine = if known(Kind::Machine, &saved) {
            saved
        } else {
            user_parent(dir, &saved).filter(|m| known(Kind::Machine, m))?
        };
        let defaults = self.defaults_for_machine(&machine);
        let pick = |kind: Kind, saved: Option<String>, default: Option<String>| {
            saved.filter(|n| known(kind, n)).or(default).unwrap_or_default()
        };
        let filament = presets.get("filaments").and_then(|f| f.get(0)?.as_str().map(str::to_owned));
        Some(Selection {
            process: pick(Kind::Process, str_of("process"), defaults.as_ref().map(|d| d.process.clone())),
            filament: pick(Kind::Filament, filament, defaults.map(|d| d.filament)),
            machine,
            bed_type: conf
                .get("app")
                .and_then(|a| a.get("curr_bed_type"))
                .and_then(Value::as_str)
                .map(|v| match v {
                    "1" => "Cool Plate",
                    "2" => "Engineering Plate",
                    "3" => "High Temp Plate",
                    "4" => "Textured PEI Plate",
                    "5" => "Supertack Plate",
                    other => other,
                })
                .unwrap_or(BED_TYPES[0])
                .to_owned(),
        })
    }

    /// Робить вибір сумісним: невідоме або несумісне замінює на перший підхожий профіль.
    pub fn sanitize(&self, mut selection: Selection) -> Selection {
        let pick = |kind: Kind, current: &str, machine: &str| -> String {
            let list = self.compatible(kind, machine);
            if list.iter().any(|p| p.name == current) {
                current.to_owned()
            } else {
                list.first().map(|p| p.name.clone()).unwrap_or_default()
            }
        };
        if self
            .get(Kind::Machine, &selection.machine)
            .is_none_or(|p| !p.instantiable)
        {
            selection.machine = self
                .compatible(Kind::Machine, "")
                .first()
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }
        selection.process = pick(Kind::Process, &selection.process, &selection.machine);
        selection.filament = pick(Kind::Filament, &selection.filament, &selection.machine);
        if selection.bed_type.is_empty() {
            selection.bed_type = BED_TYPES[0].into();
        }
        selection
    }
}

/// Батько власного профілю принтера `name` у теці налаштувань студії (`user/<акаунт>/machine`).
fn user_parent(dir: &Path, name: &str) -> Option<String> {
    if name.contains(['/', '\\']) {
        return None;
    }
    let file = format!("{name}.json");
    fs::read_dir(dir.join("user"))
        .ok()?
        .flatten()
        .find_map(|user| read_json(&user.path().join("machine").join(&file)).ok())?
        .get("inherits")?
        .as_str()
        .map(str::to_owned)
}

/// Профілі, з якими проєкт був збережений (`Metadata/project_settings.config` у 3MF).
pub fn project_selection(path: &Path) -> Option<Selection> {
    use std::io::Read as _;
    let file = fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
    let mut entry = archive.by_name("Metadata/project_settings.config").ok()?;
    let mut text = String::new();
    entry.read_to_string(&mut text).ok()?;
    let config: Map<String, Value> = serde_json::from_str(&text).ok()?;
    let str_of = |key: &str| -> Option<String> {
        match config.get(key)? {
            Value::String(s) => Some(s.clone()),
            Value::Array(items) => items.first()?.as_str().map(str::to_owned),
            _ => None,
        }
    };
    Some(Selection {
        machine: str_of("printer_settings_id")?,
        process: str_of("print_settings_id")?,
        filament: str_of("filament_settings_id")?,
        bed_type: str_of("curr_bed_type").unwrap_or_else(|| BED_TYPES[0].into()),
    })
}

/// Бібліотека філаментів Orca: спільна база для системних профілів усіх вендорів.
const LIBRARY_VENDOR: &str = "OrcaFilamentLibrary";

fn scan(
    dir: &Path,
    kind: Kind,
    vendor: Option<&str>,
    out: &mut HashMap<(Kind, String), PresetInfo>,
) {
    let mut files = Vec::new();
    list_json(dir, &mut files);
    for info in files.into_iter().filter_map(|path| read_preset(vendor, path)) {
        out.insert((kind, info.name.clone()), info);
    }
}

/// Файли `.json` теки й підтек у порядку `read_dir`, без прихованих тек.
fn list_json(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        // Тип із `read_dir` — без окремого `stat` на кожен із тисяч файлів; посилання — через `stat`.
        let is_dir = match entry.file_type() {
            Ok(t) if !t.is_symlink() => t.is_dir(),
            _ => path.is_dir(),
        };
        if is_dir {
            if !entry.file_name().to_string_lossy().starts_with('.') {
                list_json(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "json") {
            out.push(path);
        }
    }
}

/// [`read_preset`] для кожного файлу в кількох потоках; результати — у порядку `files`.
fn read_presets(files: &[(&str, Kind, PathBuf)]) -> Vec<Option<PresetInfo>> {
    const STEP: usize = 32;
    let next = AtomicUsize::new(0);
    let work = || {
        let mut own = Vec::new();
        loop {
            let step = next.fetch_add(1, Ordering::Relaxed);
            let Some(part) = files.chunks(STEP).nth(step) else { break own };
            let infos: Vec<_> = part.iter().map(|(vendor, _, path)| read_preset(Some(vendor), path.clone())).collect();
            own.push((step, infos));
        }
    };
    let threads = paths::workers().min(files.len().div_ceil(STEP));
    let mut parts = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let mut parts = Vec::new();
        for worker in workers {
            parts.extend(worker.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        parts
    });
    parts.sort_unstable_by_key(|p| p.0);
    parts.into_iter().flat_map(|p| p.1).collect()
}

/// Опис профілю з файлу; `None` — зламаний JSON або не профіль.
fn read_preset(vendor: Option<&str>, path: PathBuf) -> Option<PresetInfo> {
    let json = read_json(&path).ok()?;
    let name = json.get("name").and_then(Value::as_str)?;
    if json.get("type").and_then(Value::as_str) == Some("machine_model") {
        return None;
    }
    let instantiable = json.get("instantiation").and_then(Value::as_str) != Some("false")
        && json.get("instantiation").and_then(Value::as_bool) != Some(false);
    let strings = |key: &str| -> Vec<String> {
        let list = json.get(key).and_then(Value::as_array).into_iter().flatten();
        list.filter_map(|v| v.as_str().map(str::to_owned)).collect()
    };
    let condition = json.get("compatible_printers_condition");
    Some(PresetInfo {
        name: name.to_owned(),
        path,
        instantiable,
        compatible_printers: strings("compatible_printers"),
        compatible_printers_condition: condition.and_then(Value::as_str).unwrap_or("").to_owned(),
        condition_defined: condition.is_some(),
        inherits: json.get("inherits").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
        includes: strings("include"),
        vendor: vendor.map(str::to_owned),
        own: false,
    })
}

fn read_json(path: &Path) -> Result<Map<String, Value>> {
    let text =
        fs::read_to_string(path).with_context(|| format!("не читається {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("зламаний JSON {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "slicer-presets-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            for dir in [
                "system/BBL/machine",
                "system/BBL/process",
                "system/BBL/filament",
            ] {
                fs::create_dir_all(path.join(dir)).unwrap();
            }
            Self(path)
        }

        fn put(&self, kind: Kind, name: &str, value: Value) {
            fs::write(
                self.0
                    .join("system/BBL")
                    .join(kind.dir())
                    .join(format!("{name}.json")),
                serde_json::to_vec(&value).unwrap(),
            )
            .unwrap();
        }

        fn open(&self) -> PresetStore {
            PresetStore::open_with_own_root(&self.0, &self.0.join("own")).unwrap()
        }

        fn open_with_own(&self, own: &Path) -> PresetStore {
            PresetStore::open_with_own_root(&self.0, own).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Регресія: службові батьки з однаковими іменами в різних вендорів (`fdm_machine_common`
    /// Anker — абсолютний E, 3 стінки) не підміняють батьків BBL. Через це Bambu 2.7 різав
    /// сферу 11 г як 1,6 кг: G-code з `M82`, а рахунок ваги — як для відносного E.
    #[test]
    fn inherits_resolve_within_the_vendor_and_orca_library() {
        let f = Fixture::new();
        let write = |vendor: &str, kind: Kind, value: Value| {
            let dir = f.0.join("system").join(vendor).join(kind.dir());
            fs::create_dir_all(&dir).unwrap();
            let name = value["name"].as_str().unwrap().to_owned();
            fs::write(dir.join(format!("{name}.json")), serde_json::to_vec(&value).unwrap()).unwrap();
        };
        // Вендори з власними теками видно лише з `<vendor>.json` поруч (як у рушія).
        for vendor in ["BBL", "Anker", "Zeta", LIBRARY_VENDOR] {
            fs::write(f.0.join("system").join(format!("{vendor}.json")), "{}").unwrap();
        }
        // Як у справжньому каталозі: у BBL `use_relative_e_distances` немає (дефолт рушія — 1).
        for (vendor, walls) in [("Anker", "3"), ("BBL", "2"), ("Zeta", "4")] {
            let mut common = serde_json::json!({
                "name": "fdm_machine_common", "instantiation": "false", "vendor_mark": vendor,
            });
            if vendor != "BBL" {
                common["use_relative_e_distances"] = "0".into();
            }
            write(vendor, Kind::Machine, common);
            write(vendor, Kind::Process, serde_json::json!({
                "name": "fdm_process_common", "instantiation": "false", "wall_loops": walls,
            }));
            write(vendor, Kind::Machine, serde_json::json!({
                "name": "template gcode", "instantiation": "false", "machine_start_gcode": vendor,
            }));
        }
        write("BBL", Kind::Machine, serde_json::json!({
            "name": "Printer 0.4", "instantiation": "true", "inherits": "fdm_machine_common",
            "include": ["template gcode"],
        }));
        write("Anker", Kind::Machine, serde_json::json!({
            "name": "Anker 0.4", "instantiation": "true", "inherits": "fdm_machine_common",
        }));
        write("BBL", Kind::Process, serde_json::json!({
            "name": "0.20mm", "instantiation": "true", "inherits": "fdm_process_common",
            "compatible_printers": ["Printer 0.4"],
        }));
        // Філамент BBL успадковує базу, якої немає в BBL: рушій Orca бере її з бібліотеки,
        // а не з першого-ліпшого вендора з таким самим ім’ям.
        write(LIBRARY_VENDOR, Kind::Filament, serde_json::json!({
            "name": "fdm_filament_pla", "instantiation": "false", "nozzle_temperature": ["220"],
        }));
        write("Anker", Kind::Filament, serde_json::json!({
            "name": "fdm_filament_pla", "instantiation": "false", "nozzle_temperature": ["210"],
        }));
        write("BBL", Kind::Filament, serde_json::json!({
            "name": "PLA", "instantiation": "true", "inherits": "fdm_filament_pla",
        }));
        // Користувацький процес: батько — системний профіль, далі ланцюжок BBL.
        let own = f.0.join("own");
        fs::create_dir_all(own.join("process")).unwrap();
        fs::write(
            own.join("process/My 0.20mm.json"),
            serde_json::to_vec(&serde_json::json!({
                "name": "My 0.20mm", "inherits": "0.20mm", "from": "User", "top_surface_pattern": "concentric",
            }))
            .unwrap(),
        )
        .unwrap();

        let store = f.open_with_own(&own);
        let machine = store.flatten(Kind::Machine, "Printer 0.4").unwrap();
        assert!(machine.get("use_relative_e_distances").is_none());
        assert_eq!(machine["vendor_mark"], "BBL");
        assert_eq!(machine["machine_start_gcode"], "BBL");
        let anker = store.flatten(Kind::Machine, "Anker 0.4").unwrap();
        assert_eq!(anker["use_relative_e_distances"], "0");
        assert_eq!(store.flatten(Kind::Process, "0.20mm").unwrap()["wall_loops"], "2");
        assert_eq!(store.flatten(Kind::Filament, "PLA").unwrap()["nozzle_temperature"], serde_json::json!(["220"]));
        let user = store.flatten(Kind::Process, "My 0.20mm").unwrap();
        assert_eq!(user["wall_loops"], "2");
        assert_eq!(user["top_surface_pattern"], "concentric");
        assert!(user.get("inherits").is_none() && user.get("include").is_none());
        // Сумісність користувацького профілю — від його системного предка.
        assert_eq!(store.get(Kind::Process, "My 0.20mm").unwrap().compatible_printers, ["Printer 0.4"]);
        assert_eq!(store.vendor_for_machine("Anker 0.4").as_deref(), Some("Anker"));
        // У загальному списку спільне ім’я належить BBL, незалежно від порядку `read_dir`.
        assert_eq!(store.flatten(Kind::Machine, "fdm_machine_common").unwrap()["vendor_mark"], "BBL");

        // Старий Slicenv брав батька останнього вендора (Anker чи Zeta — як віддасть
        // `read_dir`): ці значення в збереженому тоді проєкті — не правки користувача.
        let stale = store.stale_values(Kind::Machine, "Printer 0.4");
        assert_eq!(stale["use_relative_e_distances"], "0");
        assert!(matches!(stale["vendor_mark"].as_str(), Some("Anker" | "Zeta")));
        let stale_process = store.stale_values(Kind::Process, "My 0.20mm");
        assert!(matches!(stale_process["wall_loops"].as_str(), Some("3" | "4")));
        assert!(!stale_process.contains_key("top_surface_pattern"));
        assert!(store.stale_values(Kind::Machine, "Anker 0.4").get("use_relative_e_distances").is_none());

        // Нарізка: із конфігу проєкту зникає лише застаріле значення, якого не перекриють наші
        // JSON; правка, позначена Bambu Studio в `different_settings_to_system`, лишається.
        let selection = Selection {
            machine: "Printer 0.4".into(),
            process: "My 0.20mm".into(),
            filament: "PLA".into(),
            bed_type: BED_TYPES[0].into(),
        };
        let mut effective = store.flatten(Kind::Machine, "Printer 0.4").unwrap();
        effective.extend(store.flatten(Kind::Process, "My 0.20mm").unwrap());
        let mut project: Map<String, Value> = serde_json::from_value(serde_json::json!({
            "use_relative_e_distances": "0", "wall_loops": stale_process["wall_loops"],
            "filament_colour": ["#FF0000"], "version": "2.0.0.0",
        }))
        .unwrap();
        assert!(crate::cli::drop_stale_keys(&store, &selection, &effective, &mut project));
        assert!(!project.contains_key("use_relative_e_distances"));
        assert!(project.contains_key("wall_loops"), "перекриває process.json, чіпати не треба");
        assert!(project.contains_key("filament_colour") && project.contains_key("version"));
        let mut edited = project.clone();
        edited.insert("use_relative_e_distances".into(), "0".into());
        edited.insert("different_settings_to_system".into(), serde_json::json!(["", "", "use_relative_e_distances;wipe"]));
        assert!(!crate::cli::drop_stale_keys(&store, &selection, &effective, &mut edited));
        assert_eq!(edited["use_relative_e_distances"], "0");
    }

    fn profile(name: &str, instantiation: &str) -> Value {
        serde_json::json!({"name": name, "instantiation": instantiation})
    }

    #[test]
    fn packaged_catalog_and_separate_user_roots_survive_reload() {
        let f = Fixture::new();
        f.put(
            Kind::Process,
            "Base process",
            serde_json::json!({"name":"Base process", "layer_height":"0.2"}),
        );
        let users = tempfile::tempdir().unwrap();
        let a = users.path().join("bambu");
        let b = users.path().join("orca");
        for (root, height) in [(&a, "0.12"), (&b, "0.28")] {
            fs::create_dir_all(root.join("process")).unwrap();
            fs::write(root.join("process/User process.json"), serde_json::to_vec(&serde_json::json!({"name":"User process", "inherits":"Base process", "layer_height":height})).unwrap()).unwrap();
        }
        // A packaged resources/profiles tree contains BBL directly, no system/ prefix.
        let resource_root = f.0.join("system");
        let first = PresetStore::open_with_own_root(&resource_root, &a).unwrap();
        let second = PresetStore::open_with_own_root(&resource_root, &b).unwrap();
        assert_eq!(
            first.flatten(Kind::Process, "User process").unwrap()["layer_height"],
            "0.12"
        );
        assert_eq!(
            second
                .reload()
                .unwrap()
                .flatten(Kind::Process, "User process")
                .unwrap()["layer_height"],
            "0.28"
        );
        assert_eq!(second.user_root(), b);
    }

    #[test]
    fn studio_numeric_plate_selection_is_a_plate_name() {
        let f = Fixture::new();
        f.put(Kind::Machine, "M", serde_json::json!({"name":"M"}));
        fs::write(f.0.join("BambuStudio.conf"), serde_json::to_vec(&serde_json::json!({"app":{"curr_bed_type":"4"},"presets":{"machine":"M","process":"P","filaments":["F"]}})).unwrap()).unwrap();
        assert_eq!(
            f.open().studio_selection().unwrap().bed_type,
            "Textured PEI Plate"
        );
    }

    /// Каталог профілів — у теці рушія, а вибір — у теці налаштувань студії.
    #[test]
    fn studio_choice_is_read_from_the_vendor_config_dir() {
        use crate::EngineKind::{Bambu, Orca};
        let f = Fixture::new();
        f.put(Kind::Machine, "A1", serde_json::json!({"name":"A1"}));
        f.put(Kind::Machine, "P1S", serde_json::json!({"name":"P1S"}));
        let config = tempfile::tempdir().unwrap();
        let conf = |app: &str, machine: &str, tail: &str| {
            fs::create_dir_all(config.path().join(app)).unwrap();
            let json = serde_json::json!({"presets":{"machine":machine,"process":"немає","filaments":[]}});
            fs::write(config.path().join(app).join(format!("{app}.conf")), format!("{json}{tail}")).unwrap();
        };
        let choice = |kind| {
            let mut store = f.open();
            store.engine_kind = Some(kind);
            store.studio_choice_in(config.path()).map(|(s, from)| (s.machine, from))
        };
        assert_eq!(choice(Bambu), None);
        // Рядок контрольної суми пишуть збірки для Windows.
        conf("BambuStudio", "P1S", "\n# MD5 checksum 0123456789ABCDEF0123456789ABCDEF\n");
        assert_eq!(choice(Bambu), Some(("P1S".into(), Bambu)));
        assert_eq!(choice(Orca), Some(("P1S".into(), Bambu)), "OrcaSlicer ще не налаштовано");
        conf("OrcaSlicer", "A1", "");
        assert_eq!(choice(Bambu), Some(("P1S".into(), Bambu)));
        assert_eq!(choice(Orca), Some(("A1".into(), Orca)));
        // Власний профіль студії — принтер, на основі якого його створено; чужий — нічого.
        conf("OrcaSlicer", "Мій P1S", "");
        let user = config.path().join("OrcaSlicer/user/default/machine");
        fs::create_dir_all(&user).unwrap();
        fs::write(user.join("Мій P1S.json"), r#"{"inherits":"P1S"}"#).unwrap();
        assert_eq!(choice(Orca), Some(("P1S".into(), Orca)));
        conf("OrcaSlicer", "Невідомий", "");
        assert_eq!(choice(Orca), Some(("P1S".into(), Bambu)));
    }

    #[test]
    fn device_model_identity_comes_from_upstream_metadata() {
        let f = Fixture::new();
        f.put(
            Kind::Machine,
            "Printer model",
            serde_json::json!({"type":"machine_model", "name":"Printer model", "model_id":"N1"}),
        );
        f.put(
            Kind::Machine,
            "Printer nozzle",
            serde_json::json!({"name":"Printer nozzle", "printer_model":"Printer model"}),
        );
        let store = f.open();
        assert_eq!(
            store.vendor_for_machine("Printer nozzle").as_deref(),
            Some("BBL")
        );
        assert_eq!(
            store.machine_model_id("Printer nozzle").as_deref(),
            Some("N1")
        );
        assert!(store.get(Kind::Machine, "Printer model").is_none());
    }

    #[test]
    fn filament_key_is_shared_by_printer_variants() {
        for name in [
            "Bambu PLA Basic @BBL A1",
            "Bambu PLA Basic @BBL X1C 0.2 nozzle",
            "Bambu PLA Basic @base",
            "Bambu PLA Basic",
        ] {
            assert_eq!(filament_key(name), "Bambu PLA Basic");
        }
        // Tiertime пише без пробілу перед `@`.
        assert_eq!(filament_key("Tiertime PLA@300HS"), "Tiertime PLA");
        assert_eq!(filament_key("@odd"), "@odd");
    }

    #[test]
    fn filament_catalog_groups_variants_and_inherits_type() {
        let f = Fixture::new();
        f.put(Kind::Machine, "A1 0.4", serde_json::json!({"name":"A1 0.4"}));
        f.put(Kind::Machine, "X1C 0.4", serde_json::json!({"name":"X1C 0.4"}));
        f.put(Kind::Filament, "Bambu PLA Basic @base", serde_json::json!({
            "name":"Bambu PLA Basic @base", "instantiation":"false",
            "filament_vendor":["Bambu Lab"], "filament_type":["PLA"]}));
        f.put(Kind::Filament, "Bambu PLA Basic @BBL A1", serde_json::json!({
            "name":"Bambu PLA Basic @BBL A1", "inherits":"Bambu PLA Basic @base", "compatible_printers":["A1 0.4"]}));
        f.put(Kind::Filament, "Bambu PLA Basic @BBL X1C", serde_json::json!({
            "name":"Bambu PLA Basic @BBL X1C", "inherits":"Bambu PLA Basic @base", "compatible_printers":["X1C 0.4"]}));
        f.put(Kind::Filament, "Generic PETG @BBL X1C", serde_json::json!({
            "name":"Generic PETG @BBL X1C", "filament_vendor":"Generic", "filament_type":"PETG", "compatible_printers":["X1C 0.4"]}));
        let store = f.open();
        let catalog = store.filament_catalog();
        let keys: Vec<_> = catalog.entries.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["Bambu PLA Basic", "Generic PETG"]);
        let pla = &catalog.entries[0];
        assert_eq!((pla.vendor.as_str(), pla.material.as_str()), ("Bambu Lab", "PLA"));
        assert_eq!(pla.presets, ["Bambu PLA Basic @BBL A1", "Bambu PLA Basic @BBL X1C"]);
        assert_eq!(catalog.entries[1].material, "PETG");
        let a1 = store.compatible_filament_keys(["A1 0.4"]);
        assert_eq!(a1, HashSet::from(["Bambu PLA Basic".to_owned()]));
        assert_eq!(store.compatible_filament_keys(["A1 0.4", "X1C 0.4"]).len(), 2);
    }

    #[test]
    fn printer_catalog_groups_profiles_by_model() {
        let f = Fixture::new();
        f.put(Kind::Machine, "Printer model", serde_json::json!({"type":"machine_model", "name":"Printer model", "model_id":"N1"}));
        f.put(Kind::Machine, "common", serde_json::json!({"name":"common", "instantiation":"false", "printer_model":"Printer model"}));
        f.put(Kind::Machine, "Printer 0.4 nozzle", serde_json::json!({"name":"Printer 0.4 nozzle", "inherits":"common"}));
        f.put(Kind::Machine, "Printer 0.2 nozzle", serde_json::json!({"name":"Printer 0.2 nozzle", "printer_model":"Printer model"}));
        f.put(Kind::Machine, "Loose", serde_json::json!({"name":"Loose"}));
        fs::write(f.0.join("system/BBL/Printer model_cover.png"), b"png").unwrap();
        let catalog = f.open().printer_catalog_in(&[]);
        assert_eq!(catalog.models.len(), 1);
        let model = &catalog.models[0];
        assert_eq!((model.vendor.as_str(), model.model.as_str()), ("BBL", "Printer model"));
        assert_eq!(model.model_id.as_deref(), Some("N1"));
        assert_eq!(model.machines, ["Printer 0.2 nozzle", "Printer 0.4 nozzle"]);
        assert!(model.cover.as_ref().is_some_and(|p| p.ends_with("Printer model_cover.png")));
        assert_eq!(catalog.model_of("Printer 0.4 nozzle").map(|m| m.model.as_str()), Some("Printer model"));
        assert!(catalog.model_of("Loose").is_none());
        assert!(catalog.model_of("common").is_none());
        assert!(model.custom.is_empty());

        // «Створити принтер»: власний профіль (`inherits`, `from: User`) — у тій самій моделі,
        // окремо від сопел, а база для нього — системний предок.
        let own = f.0.join("own/machine");
        fs::create_dir_all(&own).unwrap();
        fs::write(
            own.join("My printer.json"),
            serde_json::json!({"name":"My printer", "from":"User", "inherits":"Printer 0.4 nozzle", "printable_height":"200"}).to_string(),
        )
        .unwrap();
        let store = f.open();
        let catalog = store.printer_catalog_in(&[]);
        let model = &catalog.models[0];
        assert_eq!(model.custom, ["My printer"]);
        assert!(model.machines.contains(&"My printer".to_owned()));
        assert_eq!(store.system_ancestor(Kind::Machine, "My printer").as_deref(), Some("Printer 0.4 nozzle"));
        assert_eq!(store.system_ancestor(Kind::Machine, "Printer 0.2 nozzle").as_deref(), Some("Printer 0.2 nozzle"));
        assert_eq!(store.system_ancestor(Kind::Machine, "nope"), None);
    }

    #[test]
    fn nozzle_variants_take_unique_system_variants_by_diameter() {
        let e = |name: &str, system: bool, variant: Option<&str>| (name.to_owned(), system, variant.map(str::to_owned));
        let nozzles = nozzle_variants(&[
            e("A1 0.8 nozzle", true, Some("0.8")),
            e("A1 0.2 nozzle", true, Some("0.2")),
            e("A1 0.4 nozzle", true, Some("0.4")),
            e("A1 0.4 HF nozzle", true, Some("0.4HF")),
            e("A1 0.25 nozzle", true, Some("0.25")),
            // Власний профіль успадковує варіант батька — не сопло, окремий пункт.
            e("My A1", false, Some("0.4")),
            e("Odd", true, None),
        ]);
        let got: Vec<(&str, &str)> = nozzles.iter().map(|n| (n.variant.as_str(), n.machine.as_str())).collect();
        assert_eq!(
            got,
            [
                ("0.2", "A1 0.2 nozzle"),
                ("0.25", "A1 0.25 nozzle"),
                ("0.4", "A1 0.4 nozzle"),
                ("0.4HF", "A1 0.4 HF nozzle"),
                ("0.8", "A1 0.8 nozzle")
            ]
        );
        // Однаковий варіант у кількох системних (Raise3D Left / Right / Dual) — жоден не сопло.
        let same = nozzle_variants(&[
            e("Pro3 0.4 nozzle (Left)", true, Some("0.4")),
            e("Pro3 0.4 nozzle (Right)", true, Some("0.4")),
            e("Pro3 0.6 nozzle", true, Some("0.6")),
        ]);
        assert_eq!(same, [Nozzle { variant: "0.6".into(), machine: "Pro3 0.6 nozzle".into() }]);
    }

    #[test]
    fn bed_type_names_of_both_engines_meet() {
        assert_eq!(bed_type_key("Smooth Cool Plate"), "Cool Plate");
        assert_eq!(bed_type_key(" Smooth PEI Plate"), "High Temp Plate");
        assert_eq!(bed_type_key("Textured Cool Plate"), "Textured Cool Plate");
        assert_eq!(bed_type_key("Printer Specific Plate"), "Printer Specific Plate");
        assert_eq!(bed_image_files("High Temp Plate"), ["bed_high_templ.png"]);
        assert_eq!(bed_image_files("Textured PEI Plate"), ["bed_pei.png", "bed_texture.png"]);
        assert!(bed_image_files("Printer Specific Plate").is_empty());
    }

    #[test]
    fn catalog_knows_nozzles_and_unsupported_beds() {
        let f = Fixture::new();
        f.put(Kind::Machine, "M", serde_json::json!({"type":"machine_model", "name":"M",
            "not_support_bed_type":"Smooth Cool Plate;Textured Cool Plate"}));
        f.put(Kind::Machine, "common", serde_json::json!({"name":"common", "instantiation":"false",
            "printer_model":"M", "printer_variant":"0.4"}));
        f.put(Kind::Machine, "M 0.4 nozzle", serde_json::json!({"name":"M 0.4 nozzle", "inherits":"common"}));
        f.put(Kind::Machine, "M 0.6 nozzle", serde_json::json!({"name":"M 0.6 nozzle", "inherits":"common", "printer_variant":"0.6"}));
        let mut store = f.open();
        let catalog = store.printer_catalog_in(&[]);
        let m = &catalog.models[0];
        let got: Vec<_> = m.nozzles.iter().map(|n| (n.variant.as_str(), n.machine.as_str())).collect();
        assert_eq!(got, [("0.4", "M 0.4 nozzle"), ("0.6", "M 0.6 nozzle")]);
        assert_eq!(m.unsupported_beds, ["Cool Plate", "Textured Cool Plate"]);
        assert!(!store.bed_types_for(&m.unsupported_beds).iter().any(|t| t == "Cool Plate"));
        store.engine_kind = Some(crate::EngineKind::Orca);
        assert!(store.bed_types_for(&[]).iter().any(|t| t == "Textured Cool Plate"));
        store.engine_kind = Some(crate::EngineKind::Bambu);
        assert!(!store.bed_types_for(&[]).iter().any(|t| t == "Textured Cool Plate"));
        // Мініатюра — з `resources/images` рушія, без неї — нічого.
        assert!(store.bed_image_in("Cool Plate", &[]).is_none());
        let engine = f.0.join("engine/resources");
        fs::create_dir_all(engine.join("images")).unwrap();
        fs::write(engine.join("images/bed_cool.png"), b"png").unwrap();
        store.resources = vec![engine];
        assert!(store.bed_image_in("Smooth Cool Plate", &[]).is_some_and(|p| p.ends_with("bed_cool.png")));
        fs::write(store.resources[0].join("images/bed_texture.png"), b"png").unwrap();
        assert!(store.bed_image_in("Textured PEI Plate", &[]).is_some_and(|p| p.ends_with("bed_texture.png")));
    }

    /// Каталог лише з JSON (бібліотека Slicenv для Orca 2.5, `~/.config/BambuStudio/system`):
    /// модель столу, логотип і написи типу пластини беруться з `resources` рушія.
    #[test]
    fn bed_resources_fall_back_to_engine_resources() {
        let f = Fixture::new();
        f.put(
            Kind::Machine,
            "Printer model",
            serde_json::json!({"type":"machine_model", "name":"Printer model",
                "bed_model":"bbl-3dp-X1.stl", "bed_texture":"bbl-3dp-logo.svg"}),
        );
        f.put(
            Kind::Machine,
            "Printer nozzle",
            serde_json::json!({"name":"Printer nozzle", "printer_model":"Printer model"}),
        );
        let mut store = f.open();
        let bare = store.bed_resources_in("Printer nozzle", &[]).unwrap();
        assert_eq!(bare.vendor, "BBL");
        assert!(bare.model.is_none() && bare.texture.is_none() && bare.images.is_none());

        let engine = f.0.join("engine/resources");
        fs::create_dir_all(engine.join("profiles/BBL")).unwrap();
        fs::create_dir_all(engine.join("images")).unwrap();
        for file in ["profiles/BBL/bbl-3dp-X1.stl", "profiles/BBL/bbl-3dp-logo.svg", "images/bbl_bed_pte_left.svg"] {
            fs::write(engine.join(file), b"x").unwrap();
        }
        // Свій рушій (`open_for_engine`) і будь-який інший встановлений дають те саме.
        let other = store.bed_resources_in("Printer nozzle", std::slice::from_ref(&engine)).unwrap();
        store.resources = vec![engine.clone()];
        let own = store.bed_resources_in("Printer nozzle", &[]).unwrap();
        assert_eq!(own, other);
        assert_eq!(own.model, Some(engine.join("profiles/BBL/bbl-3dp-X1.stl")));
        assert_eq!(own.texture, Some(engine.join("profiles/BBL/bbl-3dp-logo.svg")));
        assert_eq!(own.images, Some(engine.join("images")));
        // Файл у самому каталозі має перевагу.
        fs::write(f.0.join("system/BBL/bbl-3dp-X1.stl"), b"y").unwrap();
        let local = store.bed_resources_in("Printer nozzle", &[]).unwrap();
        assert_eq!(local.model, Some(f.0.join("system/BBL/bbl-3dp-X1.stl")));
        assert_eq!(store.reload().unwrap().resources, vec![engine]);
    }

    #[test]
    fn bed_bounds_follow_machine_inheritance_and_reject_bad_geometry() {
        let f = Fixture::new();
        f.put(Kind::Machine, "small", serde_json::json!({
            "name":"small", "instantiation":"false", "printable_area":["-10x5", "170x5", "170x185 ", "-10x185"]
        }));
        f.put(
            Kind::Machine,
            "Small 0.4",
            serde_json::json!({"name":"Small 0.4", "inherits":"small"}),
        );
        f.put(
            Kind::Machine,
            "bad",
            serde_json::json!({"name":"bad", "printable_area":["NaNx0", "180x180"]}),
        );
        let store = f.open();
        assert_eq!(
            store.bed_bounds("Small 0.4"),
            Some(([-10.0, 5.0], [170.0, 185.0]))
        );
        assert!(store.bed_bounds("bad").is_none());
    }

    #[test]
    fn discovers_printer_and_nozzle_variants_and_filters_by_compatibility() {
        let f = Fixture::new();
        for machine in [
            "Bambu Lab P1S 0.4 nozzle",
            "Bambu Lab P1S 0.6 nozzle",
            "Bambu Lab X1 Carbon 0.4 nozzle",
        ] {
            f.put(Kind::Machine, machine, profile(machine, "true"));
        }
        let mut p1_process = profile("P1 quality", "true");
        p1_process["compatible_printers"] =
            serde_json::json!(["Bambu Lab P1S 0.4 nozzle", "Bambu Lab P1S 0.6 nozzle"]);
        f.put(Kind::Process, "p1", p1_process);
        let mut x1_filament = profile("X1 filament", "true");
        x1_filament["compatible_printers"] = serde_json::json!(["Bambu Lab X1 Carbon 0.4 nozzle"]);
        f.put(Kind::Filament, "x1", x1_filament);

        f.put(
            Kind::Machine,
            "Printer metadata",
            serde_json::json!({"type":"machine_model", "name":"Printer metadata"}),
        );
        let store = f.open();
        let machines = store.compatible(Kind::Machine, "");
        assert_eq!(machines.len(), 3);
        assert!(
            store
                .compatible(Kind::Process, "Bambu Lab P1S 0.6 nozzle")
                .iter()
                .any(|p| p.name == "P1 quality")
        );
        assert!(
            store
                .compatible(Kind::Process, "Bambu Lab X1 Carbon 0.4 nozzle")
                .is_empty()
        );
        assert!(
            store
                .compatible(Kind::Filament, "Bambu Lab X1 Carbon 0.4 nozzle")
                .iter()
                .any(|p| p.name == "X1 filament")
        );
    }

    #[test]
    fn inherits_compatibility_and_uses_upstream_printer_defaults() {
        let f = Fixture::new();
        f.put(
            Kind::Machine,
            "Printer 0.4 nozzle",
            serde_json::json!({
                "name":"Printer 0.4 nozzle", "instantiation":"true",
                "default_print_profile":"Fine process", "default_filament_profile":["PLA"],
            }),
        );
        f.put(Kind::Process, "base process", serde_json::json!({
            "name":"base process", "instantiation":"false", "compatible_printers":["Printer 0.4 nozzle"]
        }));
        f.put(
            Kind::Process,
            "Fine process",
            serde_json::json!({
                "name":"Fine process", "instantiation":"true", "inherits":"base process"
            }),
        );
        f.put(
            Kind::Filament,
            "PLA",
            serde_json::json!({
                "name":"PLA", "instantiation":"true", "compatible_printers":["Printer 0.4 nozzle"]
            }),
        );

        let store = f.open();
        assert!(
            store
                .compatible(Kind::Process, "Printer 0.4 nozzle")
                .iter()
                .any(|p| p.name == "Fine process")
        );
        let defaults = store.defaults_for_machine("Printer 0.4 nozzle").unwrap();
        assert_eq!(defaults.machine, "Printer 0.4 nozzle");
        assert_eq!(defaults.process, "Fine process");
        assert_eq!(defaults.filament, "PLA");
    }

    #[test]
    fn sanitizing_unknown_printer_chooses_an_installed_printer_without_a1_assumptions() {
        let f = Fixture::new();
        f.put(
            Kind::Machine,
            "Installed Delta 0.6 nozzle",
            profile("Installed Delta 0.6 nozzle", "true"),
        );
        let store = f.open();
        let selection = store.sanitize(Selection {
            machine: "removed printer".into(),
            process: "missing process".into(),
            filament: "missing filament".into(),
            bed_type: "Printer Specific Plate".into(),
        });
        assert_eq!(selection.machine, "Installed Delta 0.6 nozzle");
        assert_eq!(selection.bed_type, "Printer Specific Plate");
    }

    #[test]
    fn app_owned_rename_and_delete_update_json_and_sidecar_without_touching_upstream() {
        let f = Fixture::new();
        f.put(Kind::Process, "parent", profile("parent", "false"));
        let own = f.0.join("app-presets");
        let dir = own.join("process");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("Old.json"),
            serde_json::json!({"name":"Old", "inherits":"parent", "print_settings_id":"Old"})
                .to_string(),
        )
        .unwrap();
        fs::write(dir.join("Old.info"), "user_id = test\n").unwrap();
        fs::write(
            dir.join("Sibling.json"),
            serde_json::to_vec(
                &serde_json::json!({"name":"Sibling", "instantiation":"true", "inherits":"parent"}),
            )
            .unwrap(),
        )
        .unwrap();
        let mut store = f.open_with_own(&own);
        store.rename_user(Kind::Process, "Old", "New").unwrap();
        assert!(store.get(Kind::Process, "Sibling").unwrap().own);
        let renamed: Value =
            serde_json::from_slice(&fs::read(dir.join("New.json")).unwrap()).unwrap();
        assert_eq!(renamed["name"], "New");
        assert_eq!(renamed["print_settings_id"], "New");
        assert_eq!(
            fs::read_to_string(dir.join("New.info")).unwrap(),
            "user_id = test\n"
        );
        assert!(dir.join("Old.json").exists() == false);
        assert!(store.get(Kind::Process, "New").unwrap().own);
        store.delete_user(Kind::Process, "New").unwrap();
        assert!(!dir.join("New.json").exists());
        assert!(!dir.join("New.info").exists());
        assert!(f.0.join("system/BBL/process/parent.json").exists());
    }

    #[test]
    fn mutations_reject_invalid_missing_system_and_parent_profiles_without_changes() {
        let f = Fixture::new();
        f.put(Kind::Process, "System", profile("System", "true"));
        let own = f.0.join("app-presets");
        fs::create_dir_all(own.join("process")).unwrap();
        let child = own.join("process/Child.json");
        fs::write(&child, r#"{"name":"Child","inherits":"Parent"}"#).unwrap();
        let parent = own.join("process/Parent.json");
        fs::write(&parent, r#"{"name":"Parent"}"#).unwrap();
        let mut store = f.open_with_own(&own);
        assert!(
            store
                .rename_user(Kind::Process, "Parent", "bad/name")
                .is_err()
        );
        assert!(
            store
                .rename_user(Kind::Process, "Parent", "Renamed")
                .is_err()
        );
        assert!(store.delete_user(Kind::Process, "Parent").is_err());
        assert!(store.delete_user(Kind::Process, "absent").is_err());
        assert!(
            store
                .rename_user(Kind::Process, "System", "Renamed")
                .is_err()
        );
        assert!(store.delete_user(Kind::Process, "System").is_err());
        assert!(parent.exists() && child.exists());
        assert!(f.0.join("system/BBL/process/System.json").exists());
    }

    #[test]
    fn invalid_sidecar_preflight_leaves_preset_and_destination_untouched() {
        let f = Fixture::new();
        let own = f.0.join("app-presets");
        let dir = own.join("process");
        fs::create_dir_all(dir.join("Bad.info")).unwrap();
        fs::write(dir.join("Bad.json"), r#"{"name":"Bad"}"#).unwrap();
        let mut store = f.open_with_own(&own);
        assert!(store.rename_user(Kind::Process, "Bad", "Good").is_err());
        assert!(store.delete_user(Kind::Process, "Bad").is_err());
        assert!(dir.join("Bad.json").is_file());
        assert!(dir.join("Bad.info").is_dir());
        assert!(!dir.join("Good.json").exists());
    }
    #[test]
    fn compatible_with_conditions_adds_matching_empty_lists_and_inherits_condition() {
        let f = Fixture::new();
        f.put(Kind::Machine, "P 0.4 nozzle", serde_json::json!({
            "name":"P 0.4 nozzle", "instantiation":"true",
            "nozzle_diameter":["0.4"], "printer_notes":"MK4S", "single_extruder_multi_material":"1"
        }));
        f.put(Kind::Process, "plain", serde_json::json!({
            "name":"plain", "instantiation":"true", "compatible_printers":["P 0.4 nozzle"]
        }));
        f.put(Kind::Process, "cond true", serde_json::json!({
            "name":"cond true", "instantiation":"true", "compatible_printers":[],
            "compatible_printers_condition":"nozzle_diameter[0]==0.4 and single_extruder_multi_material"
        }));
        f.put(Kind::Process, "cond false", serde_json::json!({
            "name":"cond false", "instantiation":"true", "compatible_printers":[],
            "compatible_printers_condition":"nozzle_diameter[0]==0.6"
        }));
        f.put(Kind::Process, "cond unknown", serde_json::json!({
            "name":"cond unknown", "instantiation":"true", "compatible_printers":[],
            "compatible_printers_condition":"missing_field==1"
        }));
        f.put(Kind::Process, "cond empty", serde_json::json!({
            "name":"cond empty", "instantiation":"true", "compatible_printers":[]
        }));
        f.put(Kind::Process, "base cond", serde_json::json!({
            "name":"base cond", "instantiation":"false", "compatible_printers":[],
            "compatible_printers_condition":"nozzle_diameter[0]==0.4"
        }));
        f.put(Kind::Process, "inherited cond", serde_json::json!({
            "name":"inherited cond", "instantiation":"true", "inherits":"base cond"
        }));
        f.put(Kind::Process, "overridden cond", serde_json::json!({
            "name":"overridden cond", "instantiation":"true", "inherits":"base cond",
            "compatible_printers_condition":""
        }));
        let store = f.open();
        let names = |list: Vec<&PresetInfo>| -> Vec<String> {
            list.into_iter().map(|p| p.name.clone()).collect()
        };
        assert_eq!(
            names(store.compatible(Kind::Process, "P 0.4 nozzle")),
            ["plain"]
        );
        assert_eq!(
            names(store.compatible_with_conditions(Kind::Process, "P 0.4 nozzle")),
            ["cond true", "inherited cond", "plain"]
        );
    }


    /// Перечитані власні пресети дають те саме, що й повне перечитування каталогу.
    #[test]
    fn rescan_of_own_presets_equals_full_reload() {
        let f = Fixture::new();
        f.put(Kind::Process, "Base", serde_json::json!({"name": "Base", "version": "1", "compatible_printers": ["A1"], "wall_loops": "2"}));
        f.put(Kind::Process, "Other", serde_json::json!({"name": "Other", "version": "1", "compatible_printers": ["P1"]}));
        let mut store = f.open();
        let same = |store: &PresetStore| store.same_presets(&store.reload().unwrap());
        assert!(same(&store));
        store.duplicate(Kind::Process, "Base", "Mine").unwrap();
        assert!(store.is_own(Kind::Process, "Mine") && same(&store));
        assert_eq!(store.get(Kind::Process, "Mine").unwrap().compatible_printers, ["A1"]);
        // Файл, записаний повз сховище (редактор пресета пише сам).
        let write = |name: &str, value: Value| fs::write(f.0.join("own/process").join(format!("{name}.json")), value.to_string()).unwrap();
        write("Saved", serde_json::json!({"name": "Saved", "inherits": "Mine"}));
        assert!(!same(&store));
        store.rescan_own(Kind::Process);
        assert_eq!(store.get(Kind::Process, "Saved").unwrap().compatible_printers, ["A1"]);
        assert!(same(&store));
        // Правка, що змінює сумісність, видно одразу, а не лише після перезапуску.
        let edits = serde_json::json!({"compatible_printers": ["P1"]});
        store.update_user(Kind::Process, "Mine", edits.as_object().unwrap()).unwrap();
        assert_eq!(store.get(Kind::Process, "Mine").unwrap().compatible_printers, ["P1"]);
        // Видалений поза програмою файл зникає.
        fs::remove_file(f.0.join("own/process/Saved.json")).unwrap();
        store.rescan_own(Kind::Process);
        assert!(store.get(Kind::Process, "Saved").is_none() && same(&store));
    }

    /// Паралельне читання: той самий порядок описів, зламані файли — `None` на своєму місці.
    #[test]
    fn presets_read_in_parallel_keep_file_order() {
        let f = Fixture::new();
        let dir = f.0.join("system/BBL/process");
        let files: Vec<_> = (0..500)
            .map(|i| {
                let path = dir.join(format!("{i}.json"));
                let text = match i % 7 {
                    0 => "{ зламаний".to_owned(),
                    1 => serde_json::json!({"type": "machine_model", "name": "модель"}).to_string(),
                    // Те саме ім’я в багатьох файлах: виграє останній за порядком.
                    _ => serde_json::json!({"name": format!("P{}", i % 50), "inherits": i.to_string()}).to_string(),
                };
                fs::write(&path, text).unwrap();
                ("BBL", Kind::Process, path)
            })
            .collect();
        let one_by_one: Vec<_> = files.iter().map(|(vendor, _, path)| read_preset(Some(vendor), path.clone())).collect();
        assert_eq!(read_presets(&files), one_by_one);
        assert!(one_by_one[0].is_none() && one_by_one[1].is_none() && one_by_one[2].is_some());
        assert!(read_presets(&[]).is_empty());
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;
    fn tree(root: &Path) {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join("BBL.json"), "{}").unwrap();
        for kind in Kind::ALL {
            fs::create_dir_all(root.join("BBL").join(kind.dir())).unwrap();
        }
    }
    fn catalog(root: &Path, family: &str, version: &str) -> PathBuf {
        let path = root.join(family).join(version);
        tree(&path);
        fs::write(
            path.join("catalog.json"),
            serde_json::json!({"family":family,"version":version,"vendors":["BBL"]}).to_string(),
        )
        .unwrap();
        path
    }
    #[test]
    fn catalog_resolution_order_and_family_isolation() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let package = temp.path().join("package");
        tree(&package);
        let fallback = temp.path().join("fallback");
        tree(&fallback);
        let older = catalog(&library, "orca", "2.4.2");
        let exact = catalog(&library, "orca", "2.5.0-beta");
        let newest = catalog(&library, "orca", "2.10.0");
        let resolve = |override_root, packages: &[PathBuf], family, version| {
            resolve_catalog(
                override_root,
                packages,
                &library,
                family,
                version,
                std::slice::from_ref(&fallback),
            )
        };
        assert_eq!(
            resolve(
                Some(temp.path().join("override")),
                std::slice::from_ref(&package),
                "orca",
                "2.5.0-beta"
            ),
            Some(temp.path().join("override"))
        );
        assert_eq!(
            resolve(None, std::slice::from_ref(&package), "orca", "2.5.0-beta"),
            Some(package)
        );
        assert_eq!(resolve(None, &[], "orca", "2.5.0-beta"), Some(exact));
        assert_eq!(resolve(None, &[], "orca", "2.4.9"), Some(older));
        assert_eq!(resolve(None, &[], "orca", "1.0.0"), Some(newest));
        assert_eq!(resolve(None, &[], "bambu", "2.5.0-beta"), Some(fallback));
    }
    #[test]
    fn opc_and_cover_directory_are_not_json_profiles() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("BBL")).unwrap();
        fs::write(temp.path().join("BBL.opc"), b"ZCRO").unwrap();
        assert!(!valid_json_tree(temp.path(), "BBL"));
        assert!(
            resolve_catalog(
                None,
                &[temp.path().to_owned()],
                &temp.path().join("missing"),
                "orca",
                "2.5.0-beta",
                &[]
            )
            .is_none()
        );
        tree(temp.path());
        assert!(valid_json_tree(temp.path(), "BBL"));
    }
}
