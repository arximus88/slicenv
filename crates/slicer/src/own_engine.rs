//! Нарізка власним рушієм Slicenv (`slicenv-engine slice`, окремий репозиторій) — експериментальна.
//!
//! Рушій бере бінарний STL пластини й файл із повним набором параметрів під назвами OrcaSlicer, а
//! віддає G-code. Власних профілів і типових значень він не має, тож і те, і те — з установленого
//! OrcaSlicer ([`orca`]). Решту робить Slicenv: складає параметри так само, як їх склав би
//! OrcaSlicer ([`settings`]), до нарізки каже, чого рушій не вміє ([`review`]), перевіряє готовий
//! G-code ([`audit`]) і пакує його в `.gcode.3mf`.
//!
//! Правило: рушій нічого не пропускає мовчки. Що докорінно змінило б деталь чи нашкодило б
//! принтеру, зупиняє нарізку; решта — попередження.
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, ensure};
use project::{LayerEventKind, Project, VolumeKind};
use serde_json::{Map, Value, json};

use crate::{
    Engine, EngineInfo, EngineKind, FailureKind, Kind, Overrides, PresetStore, Selection, SliceCancellation, SliceFailure,
    SliceOutput, SliceRequest, SliceWarning,
};

/// Версія команди `slice` (параметри й звіт), яку розуміє цей Slicenv.
const SLICE: u64 = 1;

/// Для нарізки власним рушієм потрібен OrcaSlicer: з нього беруться профілі.
#[derive(Clone, Copy, Debug)]
pub struct NeedsOrca;

pub const NEEDS_ORCA: &str = "Рушій Slicenv використовує профілі принтерів і філаментів з OrcaSlicer. Установіть OrcaSlicer, щоб нарізати цим рушієм.";

impl std::fmt::Display for NeedsOrca {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NEEDS_ORCA)
    }
}
impl std::error::Error for NeedsOrca {}

/// OrcaSlicer, з якого беруться профілі: явно заданий `ORCA_SLICER`, інакше найновіший стабільний з
/// відомих Slicenv; без стабільного — найновіший.
pub fn orca(config: &Path, engines_dir: &Path) -> Result<Engine> {
    if std::env::var_os("ORCA_SLICER").is_some() {
        return Engine::discover(EngineKind::Orca);
    }
    let listed = fs::read(config).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or_default();
    let listed = listed["installed"].as_array().into_iter().flatten().filter_map(|entry| {
        let engine = Engine::decode(entry)?;
        let version = crate::engine::manifest_version(&engine).or_else(|| entry["version"].as_str().map(str::to_owned));
        Some((engine, version.unwrap_or_default()))
    });
    let with_version = |engine: Engine| {
        let version = crate::engine::manifest_version(&engine).unwrap_or_default();
        (engine, version)
    };
    let managed = Engine::managed(engines_dir).into_iter().map(with_version);
    listed
        .chain(managed)
        .chain(Engine::discover(EngineKind::Orca).ok().map(with_version))
        .filter(|(engine, _)| engine.kind == EngineKind::Orca && engine.path.is_file())
        .max_by_key(|(engine, version)| (version_rank(version), engine.path.clone()))
        .map(|(engine, _)| engine)
        .ok_or_else(|| NeedsOrca.into())
}

/// Стабільна версія — вища за будь-яку бету; далі — за числами.
fn version_rank(version: &str) -> (bool, Vec<u64>) {
    let version = version.rsplit(' ').next().unwrap_or_default();
    let number = crate::version_number(version).trim_start_matches(['v', 'V']);
    let digits: Vec<u64> = number.split(['.', '-', '+']).map_while(|p| p.parse().ok()).collect();
    let stable = !digits.is_empty() && number.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    (stable, digits)
}

/// Пакет рушія містить дві програми з тими самими командами: основну й швидшу. Друга лежить поруч
/// із першою й заодно малює швидкий перегляд.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Rattle,
    Blood,
}

impl Program {
    pub fn of(path: &Path) -> Self {
        if path.file_stem().is_some_and(|name| name == "slicenv-preview") { Self::Blood } else { Self::Rattle }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Rattle => "Rattle",
            Self::Blood => "Blood",
        }
    }

    /// Ця програма з того самого пакета, що й `path`; файла може не бути (старі випуски без Blood).
    pub fn beside(self, path: &Path) -> PathBuf {
        if Self::of(path) == self {
            return path.to_owned();
        }
        let stem = match self {
            Self::Rattle => "slicenv-engine",
            Self::Blood => "slicenv-preview",
        };
        path.with_file_name(format!("{stem}{}", std::env::consts::EXE_SUFFIX))
    }
}

/// Параметри, які знає лише Blood: в OrcaSlicer, а отже і в профілях, їх немає.
pub const BLOOD_ONLY: [&str; 2] = ["roof_span", "travel_around"];

/// «0.5.13 · Blood»: сам номер в обох програм однаковий.
pub fn versioned(path: &Path, version: &str) -> String {
    let number = version.split(" · ").next().unwrap_or_default().trim();
    format!("{number} · {}", Program::of(path).name()).trim_start().to_owned()
}

/// Що вміє встановлена версія рушія; каже він сам, а не номер версії.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Abilities {
    slice: bool,
    /// `slice --progress`: рядки `progress N` у stderr.
    progress: bool,
    /// Мітки деталей: принтер може пропустити зіпсовану.
    labels: bool,
}

pub fn can_slice(path: &Path) -> bool {
    abilities(path).slice
}

fn abilities(path: &Path) -> Abilities {
    type Known = HashMap<(PathBuf, u64, Option<SystemTime>), Abilities>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
    let Ok(meta) = fs::metadata(path) else { return Abilities::default() };
    let key = (path.to_owned(), meta.len(), meta.modified().ok());
    if let Some(known) = KNOWN.lock().unwrap().get(&key) {
        return *known;
    }
    let able = ask(path, "capabilities", &SliceCancellation::default())
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|commands| {
            let has = |name: &str, version| commands[name].as_u64() == Some(version);
            Abilities { slice: has("slice", SLICE), progress: has("progress", 1), labels: has("labels", 1) }
        })
        .unwrap_or_default();
    KNOWN.lock().unwrap().insert(key, able);
    able
}

fn ask(path: &Path, command: &str, cancellation: &SliceCancellation) -> Result<String> {
    let output = crate::engine::bounded_output_cancellable(paths::host::command(path).arg(command), cancellation)?;
    ensure!(output.status.success(), "slicenv-engine {command}: {}", output.status);
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Номер версії, як його каже сам рушій.
pub(crate) fn version(path: &Path) -> Result<String> {
    asked_version(path, &SliceCancellation::default())
}

fn asked_version(path: &Path, cancellation: &SliceCancellation) -> Result<String> {
    // «slicenv-engine 0.5.0 protocol 1»
    let text = ask(path, "--version", cancellation)?;
    Ok(text.split_whitespace().nth(1).context("рушій Slicenv не назвав версії")?.to_owned())
}

pub(crate) fn probe(engine: &Engine, cancellation: &SliceCancellation) -> Result<EngineInfo> {
    ensure!(can_slice(&engine.path), "Ця версія рушія Slicenv не вміє нарізати. Оновіть рушій у списку версій.");
    let version = asked_version(&engine.path, cancellation)?;
    let mut info = engine.info(version.clone(), BTreeSet::new());
    info.label = format!("Slicenv {}", versioned(&engine.path, &version));
    Ok(info)
}

/// Чого рушій не вміє для цієї пластини.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limit {
    /// Нарізати не можна; інакше — лише попередження.
    pub stops: bool,
    /// Повне речення українською; переклад — за тим самим текстом.
    pub text: String,
    /// Параметри, яких це стосується.
    pub keys: Vec<String>,
}

impl Limit {
    fn stop(text: impl Into<String>) -> Self {
        Self { stops: true, text: text.into(), keys: Vec::new() }
    }
    fn warn(text: impl Into<String>) -> Self {
        Self { stops: false, text: text.into(), keys: Vec::new() }
    }
    fn about(mut self, keys: impl IntoIterator<Item = String>) -> Self {
        self.keys = keys.into_iter().collect();
        self
    }
}

/// Принтери з особливою кінематикою: рушій про ці параметри не знає взагалі.
const SPECIAL_PRINTERS: &[&str] = &["belt_printer", "is_imex", "build_plate_tilt_x", "build_plate_tilt_y", "bed_exclude_volumes"];

/// Яким філаментом друкувати стінки, заповнення чи підтримки: понад 1 — інший слот.
const FILAMENT_CHOICE: &[&str] = &[
    "wall_filament", "sparse_infill_filament", "solid_infill_filament", "support_filament", "support_interface_filament",
    "outer_wall_filament_id", "inner_wall_filament_id", "sparse_infill_filament_id", "internal_solid_filament_id",
    "top_surface_filament_id", "bottom_surface_filament_id",
];

/// Службові поля самих профілів: у готовому G-code OrcaSlicer їх немає.
const PROFILE_ONLY: &[&str] = &[
    "compatible_printers", "compatible_printers_condition", "compatible_prints", "compatible_prints_condition", "description",
    "filament_id", "from", "inherits", "instantiation", "name", "setting_id", "type", "version",
];

const UNSUPPORTED: &str = "Рушій Slicenv не підтримує цього принтера.";
const SHIFTED: &str = "Ця версія рушія Slicenv друкує на цьому принтері зі зсувом. Оновіть рушій або виберіть OrcaSlicer.";
const IGNORED: &str = "Рушій Slicenv не враховує частини налаштувань.";

/// Стіл за назвою типу: ключ температури.
fn bed_key(bed_type: &str) -> Option<&'static str> {
    Some(match bed_type {
        "Cool Plate" | "PLA Plate" => "cool_plate_temp",
        "Engineering Plate" => "eng_plate_temp",
        "High Temp Plate" | "Smooth PEI Plate" => "hot_plate_temp",
        "Textured PEI Plate" => "textured_plate_temp",
        "Textured Cool Plate" => "textured_cool_plate_temp",
        "Cool Plate (SuperTack)" | "Supertack Plate" => "supertack_plate_temp",
        _ => return None,
    })
}

/// Значення одним рядком, для списку — перше.
fn first(value: &Value) -> String {
    match value {
        Value::Array(items) => items.first().map(first).unwrap_or_default(),
        Value::String(text) => text.clone(),
        Value::Bool(on) => u8::from(*on).to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn number(settings: &Map<String, Value>, key: &str) -> Option<f64> {
    first(settings.get(key)?).trim().trim_end_matches('%').parse().ok().filter(|v: &f64| v.is_finite())
}

fn on(settings: &Map<String, Value>, key: &str) -> bool {
    settings.get(key).is_some_and(|v| matches!(first(v).as_str(), "1" | "true"))
}

/// Чи це те саме значення: `0.2` і `0.20`, `1` і `true`.
fn same(a: &str, b: &str) -> bool {
    let plain = |t: &str| match t.trim() {
        "true" => "1".to_owned(),
        "false" => "0".to_owned(),
        t => t.to_owned(),
    };
    let (a, b) = (plain(a), plain(b));
    a == b || matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(a), Ok(b)) if a == b)
}

/// Повний набір параметрів пластини.
struct Settings {
    all: Map<String, Value>,
}

fn defaults(orca: &Engine) -> Result<Map<String, Value>> {
    static KNOWN: LazyLock<Mutex<HashMap<String, Map<String, Value>>>> = LazyLock::new(Default::default);
    let identity = orca.probe()?.identity;
    if let Some(known) = KNOWN.lock().unwrap().get(&identity) {
        return Ok(known.clone());
    }
    let defaults = orca.export_defaults()?;
    KNOWN.lock().unwrap().insert(identity, defaults.clone());
    Ok(defaults)
}

/// Параметри в тому ж порядку, що й в OrcaSlicer: типові значення, конфіг проєкту, профілі з
/// правками, а зверху — значення пластини й ті, що однакові в усіх її об’єктів.
fn settings(
    orca: &Engine,
    program: Program,
    store: &PresetStore,
    selection: &Selection,
    overrides: &Overrides,
    project: &Project,
    plate: u32,
) -> Result<Settings> {
    let mut all = defaults(orca)?;
    let mut profiles = Map::new();
    for (kind, name, own) in [
        (Kind::Machine, &selection.machine, &overrides.machine),
        (Kind::Process, &selection.process, &overrides.process),
        (Kind::Filament, &selection.filament, &overrides.filament),
    ] {
        let mut profile = store.flatten(kind, name)?;
        profile.extend(own.clone());
        profiles.extend(profile);
    }
    let mut config = project.config.clone().into_iter().collect::<Map<_, _>>();
    crate::normalize_orca_config(&mut config);
    crate::cli::drop_stale_keys(store, selection, &profiles, &mut config);
    config.retain(|key, _| all.contains_key(key) && !profiles.contains_key(key));
    all.extend(config);
    all.extend(profiles);
    crate::normalize_orca_config(&mut all);
    if program != Program::Blood {
        all.retain(|key, _| !BLOOD_ONLY.contains(&key.as_str()));
    }
    all.insert("curr_bed_type".into(), json!(selection.bed_type));
    if let Some(plate) = project.plates.iter().find(|p| p.index == plate) {
        if let Some(bed) = &plate.bed_type {
            all.insert("curr_bed_type".into(), json!(bed));
        }
        if let Some(order) = plate.metadata.as_ref().and_then(|node| node.metadata().get("print_sequence").cloned()) {
            all.insert("print_sequence".into(), json!(order));
        }
    }
    let objects = printed(project, plate);
    if let Some((one, rest)) = objects.split_first() {
        for (key, value) in object_settings(&one.config, &all) {
            if rest.iter().all(|o| o.config.get(&key) == Some(&value)) {
                all.insert(key, json!(value));
            }
        }
    }
    for (key, name) in [
        ("printer_settings_id", json!(selection.machine)),
        ("print_settings_id", json!(selection.process)),
        ("filament_settings_id", json!([selection.filament])),
    ] {
        all.insert(key.into(), name);
    }
    // За номером філаменту принтер упізнає котушку в AMS; у профілі ключ зветься інакше, ніж у проєкті.
    if let Some(id) = all.get("filament_id").map(first).filter(|id| !id.is_empty()) {
        all.insert("filament_ids".into(), json!([id]));
    }
    safe_limits(orca, &mut all);
    // Обидва значення вимикають нечітку поверхню, а рушій знає лише «none».
    if all.get("fuzzy_skin").is_some_and(|v| first(v) == "disabled_fuzzy") {
        all.insert("fuzzy_skin".into(), json!("none"));
    }
    // Заборонена зона «0x0» означає, що її немає, а рушій вважав би забороненою саму точку (0, 0).
    if all.get("bed_exclude_area").and_then(polygon).is_some_and(|points| area(&points) == 0.0) {
        all.insert("bed_exclude_area".into(), json!([]));
    }
    // Адреси й ключі доступу принтера рушію не потрібні, а параметри потрапляють у готовий файл.
    all.retain(|key, value| {
        let access = key.starts_with("printhost") || key.starts_with("print_host");
        let unset = key.starts_with("filament_") && first(value) == "nil";
        !access && !unset && !PROFILE_ONLY.contains(&key.as_str())
    });
    // Вежа очищення буває лише для кількох філаментів, а в профілі процесу вона ввімкнена.
    if all.contains_key("enable_prime_tower") {
        all.insert("enable_prime_tower".into(), json!("0"));
    }
    Ok(Settings { all })
}

/// Обмеження швидкостей і прискорень, які OrcaSlicer сам накладає під час нарізки з командного рядка
/// (`resources/profiles/BBL/cli_config.json`): A1, наприклад, 6000 мм/с² замість 12000 з профілю.
fn safe_limits(orca: &Engine, all: &mut Map<String, Value>) {
    let binary = fs::canonicalize(&orca.path).unwrap_or_else(|_| orca.path.clone());
    let dirs = binary.ancestors().skip(1).take(2);
    let known = dirs
        .flat_map(|dir| [dir.join("resources"), dir.join("Resources")])
        .find_map(|dir| serde_json::from_slice::<Value>(&fs::read(dir.join("profiles/BBL/cli_config.json")).ok()?).ok());
    let model = all.get("printer_model").map(first).unwrap_or_default();
    let limits = known.as_ref().map(|k| &k["printer"][model.as_str()]["machine_limits"]);
    // Без файла (інша збірка OrcaSlicer) — ті самі числа для принтерів, у яких вони є.
    let built_in = match model.as_str() {
        "Bambu Lab A1" | "Bambu Lab A1 mini" => json!({"cli_safe_acceleration_x": "6000", "cli_safe_acceleration_y": "6000", "cli_safe_acceleration_travel": "6000"}),
        "Bambu Lab A2L" => json!({"cli_safe_acceleration_x": "6000", "cli_safe_acceleration_y": "6000", "cli_safe_acceleration_travel": "8000"}),
        _ => json!({}),
    };
    let limits = limits.and_then(Value::as_object).or(built_in.as_object());
    for (key, limit) in limits.into_iter().flatten() {
        let Some(what) = key.strip_prefix("cli_safe_") else { continue };
        let limit = first(limit);
        let Some(limit) = limit.split(',').next().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0) else { continue };
        let cap = |value: &Value| if first(value).parse::<f64>().is_ok_and(|v| v > limit) { json!(limit.to_string()) } else { value.clone() };
        if let Some(value) = all.get_mut(&format!("machine_max_{what}")) {
            *value = match &*value {
                Value::Array(items) => Value::Array(items.iter().map(cap).collect()),
                one => cap(one),
            };
        }
    }
}

fn printed(project: &Project, plate: u32) -> Vec<&project::Object> {
    let printed = |o: &&project::Object| o.instances.iter().any(|i| i.plate == Some(plate) && i.printable);
    project.objects.iter().filter(printed).collect()
}

/// Параметри друку в налаштуваннях об’єкта чи частини, які відрізняються від загальних.
fn object_settings(config: &project::Config, all: &Map<String, Value>) -> Vec<(String, String)> {
    let known = config.iter().filter(|(key, _)| !matches!(key.as_str(), "extruder" | "name" | "from" | "notes"));
    known
        .filter(|(key, value)| all.get(*key).is_some_and(|common| !same(value, &first(common))))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Файл параметрів у тому ж вигляді, що й `CONFIG_BLOCK` у G-code OrcaSlicer: `; назва = значення`.
fn config_block(settings: &Map<String, Value>) -> String {
    let mut out = String::new();
    for (key, value) in settings {
        out += &format!("; {key} = {}\n", config_value(value));
    }
    out
}

fn config_value(value: &Value) -> String {
    fn escape(text: &str) -> String {
        text.replace('\\', "\\\\").replace('\r', "").replace('\n', "\\n").replace('"', "\\\"")
    }
    let plain = |t: &str| t.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.%+-#".contains(&b));
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(first).collect();
            let list = |t: &String| t.split('x').all(|n| n.trim_end_matches('%').parse::<f64>().is_ok()) || t == "nil";
            match &items[..] {
                items if items.iter().all(list) => items.join(","),
                items if items.iter().all(|t| plain(t)) => items.join(";"),
                items => items.iter().map(|t| format!("\"{}\"", escape(t))).collect::<Vec<_>>().join(";"),
            }
        }
        other => escape(&first(other)),
    }
}

/// Сітка пластини для рушія: вершини, які через похибку лежать трохи під столом, — на столі.
fn mesh(project: &Project, plate: u32) -> Result<Vec<[f32; 3]>> {
    let mut one = project.clone();
    for instance in one.objects.iter_mut().flat_map(|o| &mut o.instances) {
        if !instance.printable {
            instance.plate = None;
        }
    }
    let mut points = one.plate_mesh(Some(plate))?.positions;
    for p in points.iter_mut().filter(|p| (-SUNK..0.0).contains(&p[2])) {
        p[2] = 0.0;
    }
    Ok(points)
}

/// Наскільки модель може зайти під стіл через похибку, мм.
const SUNK: f32 = 0.02;

/// Номер деталі для кожного трикутника [`mesh`]: копії по черзі. Порожньо — міток не треба: єдину
/// деталь не пропускають, а понад 64 принтер не розрізняє.
fn labels(project: &Project, plate: u32) -> Vec<u16> {
    let copies: Vec<usize> = project
        .objects
        .iter()
        .flat_map(|o| {
            let parts = o.volumes.iter().filter(|v| v.kind == VolumeKind::Part);
            let triangles = parts.map(|v| v.mesh.triangles.len()).sum::<usize>();
            o.instances.iter().filter(|i| i.plate == Some(plate) && i.printable).map(move |_| triangles)
        })
        .filter(|n| *n > 0)
        .collect();
    if !crate::object_ids::PARTS.contains(&copies.len()) {
        return Vec::new();
    }
    copies.into_iter().zip(1u16..).flat_map(|(n, id)| std::iter::repeat_n(id, n)).collect()
}

/// Бінарний STL: по три вершини на трикутник. `labels` — номери деталей у запасних байтах
/// трикутників; порожньо — без них.
pub fn write_stl(positions: &[[f32; 3]], labels: &[u16], path: &Path) -> Result<()> {
    let mut out = std::io::BufWriter::new(fs::File::create(path)?);
    out.write_all(&[0; 80])?;
    out.write_all(&u32::try_from(positions.len() / 3)?.to_le_bytes())?;
    for (i, triangle) in positions.as_chunks::<3>().0.iter().enumerate() {
        let mut record = [0u8; 50];
        for (slot, v) in record[12..48].as_chunks_mut::<4>().0.iter_mut().zip(triangle.iter().flatten()) {
            *slot = v.to_le_bytes();
        }
        record[48..].copy_from_slice(&labels.get(i).copied().unwrap_or(0).to_le_bytes());
        out.write_all(&record)?;
    }
    out.flush()?;
    Ok(())
}

/// Точки `XxY` через кому або списком.
fn polygon(value: &Value) -> Option<Vec<[f64; 2]>> {
    let text = match value {
        Value::Array(items) => items.iter().map(first).collect::<Vec<_>>().join(","),
        other => first(other),
    };
    let point = |p: &str| {
        let (x, y) = p.trim().split_once('x')?;
        Some([x.parse().ok()?, y.parse().ok()?])
    };
    text.split(',').map(point).collect()
}

fn area(points: &[[f64; 2]]) -> f64 {
    let next = points.iter().cycle().skip(1);
    points.iter().zip(next).map(|(a, b)| (a[0] * b[1] - b[0] * a[1]) / 2.0).sum::<f64>().abs()
}

/// Зсув сопла, який рушій віднімає від координат: `0x2` у P1 і X1.
fn nozzle_offset(settings: &Map<String, Value>) -> [f64; 2] {
    settings.get("extruder_offset").and_then(polygon).and_then(|p| p.first().copied()).unwrap_or_default()
}

/// До 0.5.1 включно рушій цього зсуву не знає.
fn ignores_offset(version: &str) -> bool {
    version_rank(version).1 <= vec![0, 5, 1]
}

/// Стіл з `printable_area`; `None` — не прямокутник уздовж осей (круглий стіл дельти).
fn bed(settings: &Map<String, Value>) -> Option<([f64; 2], [f64; 2])> {
    let points = polygon(settings.get("printable_area")?).filter(|p| p.len() >= 3)?;
    let side = |axis: usize, pick: fn(f64, f64) -> f64| points.iter().map(|p| p[axis]).reduce(pick);
    let (lo, hi) = ([side(0, f64::min)?, side(1, f64::min)?], [side(0, f64::max)?, side(1, f64::max)?]);
    let corner = |p: &[f64; 2]| (0..2).all(|a| p[a] == lo[a] || p[a] == hi[a]);
    let whole = (hi[0] - lo[0]) * (hi[1] - lo[1]);
    (points.iter().all(corner) && (area(&points) - whole).abs() < 1e-6 * whole.max(1.0)).then_some((lo, hi))
}

/// Чого рушій не вміє для пластини `plate`, — до нарізки. Рушій для цього нарізає маленьку
/// пробну деталь: і невідомі параметри, і непідтримуваний принтер він називає сам.
pub fn review(
    engine: &Engine,
    store: &PresetStore,
    selection: &Selection,
    overrides: &Overrides,
    project: &Project,
    plate: u32,
    cancellation: &SliceCancellation,
) -> Result<Vec<Limit>> {
    let settings = settings(&engine.catalog()?, Program::of(&engine.path), store, selection, overrides, project, plate)?;
    limits(engine, &settings, project, plate, cancellation)
}

fn limits(
    engine: &Engine,
    settings: &Settings,
    project: &Project,
    plate: u32,
    cancellation: &SliceCancellation,
) -> Result<Vec<Limit>> {
    let mut out = plate_limits(project, plate, &settings.all);
    let all = &settings.all;
    if SPECIAL_PRINTERS.iter().any(|key| all.get(*key).is_some_and(|v| !matches!(first(v).as_str(), "" | "0" | "false"))) {
        out.push(Limit::stop(UNSUPPORTED));
    }
    if nozzle_offset(all) != [0.0; 2] && ignores_offset(&engine.probe_cancellable(cancellation)?.version) {
        out.push(Limit::stop(SHIFTED));
    }
    let Some((lo, hi)) = bed(all) else {
        out.push(Limit::stop("Рушій Slicenv працює лише з прямокутним столом."));
        return Ok(out);
    };
    let bambu = all.get("printer_model").is_some_and(|m| first(m).starts_with("Bambu Lab"));
    let no_heat = bed_key(&first(&all["curr_bed_type"])).is_some_and(|key| number(all, &format!("{key}_initial_layer")) == Some(0.0));
    if no_heat && (bambu || on(all, "support_multi_bed_types")) {
        out.push(Limit::stop("Філамент не розрахований на вибраний тип столу: температура столу в його профілі — 0 °C.").about(["curr_bed_type".into()]));
    }
    let dir = tempfile::tempdir()?;
    let (stl, gcode, config) = (dir.path().join("probe.stl"), dir.path().join("probe.gcode"), dir.path().join("settings.txt"));
    write_stl(&small_box([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]), &[], &stl)?;
    fs::write(&config, config_block(all))?;
    let mut keys = match run(engine, &stl, &gcode, &config, false, cancellation)? {
        Ok(report) => {
            match audit(&fs::read_to_string(&gcode)?, all) {
                Ok(()) => {}
                Err(e) => {
                    eprintln!("[slice] slicenv-engine, пробна деталь: {e:#}");
                    out.push(Limit::stop(UNSAFE));
                }
            }
            report.ignored
        }
        Err(said) => {
            eprintln!("[slice] slicenv-engine відмовився: {}", said.text);
            let (limit, code) = refusal(&said);
            // Маленька деталь посередині столу не вміщується лише через сам принтер.
            out.push(if code == Some(OUTSIDE) { Limit::stop(UNSUPPORTED) } else { limit });
            Vec::new()
        }
    };
    if all.get("seam_position").is_some_and(|v| first(v) == "aligned_back") {
        keys.push("seam_position".into());
    }
    if on(all, "activate_chamber_temp_control") {
        keys.push("activate_chamber_temp_control".into());
    }
    if !keys.is_empty() {
        out.push(Limit::warn(IGNORED).about(unique(keys)));
    }
    Ok(out)
}

fn unique(keys: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    keys.into_iter().filter(|key| seen.insert(key.clone())).collect()
}

/// Обмеження, які видно з самого проєкту.
fn plate_limits(project: &Project, plate: u32, all: &Map<String, Value>) -> Vec<Limit> {
    let mut out = Vec::new();
    let objects = printed(project, plate);
    let mut filaments: BTreeSet<u32> = project.plate_filaments(plate).into_iter().collect();
    let slots = all.get("filament_settings_id").and_then(Value::as_array).map_or(1, Vec::len);
    let slots = slots.max(project.config.get("filament_settings_id").and_then(Value::as_array).map_or(1, Vec::len));
    if slots > 1 {
        let chosen = FILAMENT_CHOICE.iter().filter(|key| !key.starts_with("support") || on(all, "enable_support"));
        filaments.extend(chosen.filter_map(|key| number(all, key)).filter(|n| *n > 1.0).map(|n| n as u32));
    }
    let events = project.layer_events(plate);
    let change = |kind| matches!(kind, LayerEventKind::ToolChange | LayerEventKind::ColorChange);
    if filaments.len() > 1 || events.iter().any(|(_, e)| change(e.kind)) {
        out.push(Limit::stop("Рушій Slicenv друкує одним філаментом, а для цієї пластини вибрано кілька."));
    } else if filaments.iter().any(|n| *n > 1) {
        out.push(Limit::stop("Рушій Slicenv друкує лише першим філаментом проєкту. Призначте деталям перший філамент."));
    }
    if events.iter().any(|(_, e)| !change(e.kind)) {
        out.push(Limit::stop("Рушій Slicenv не виконує пауз і власного G-code на шарах. Приберіть їх з пластини."));
    }
    let volumes = || objects.iter().flat_map(|o| &o.volumes);
    let has = |kind| volumes().any(|v| v.kind == kind);
    if has(VolumeKind::NegativeVolume) {
        out.push(Limit::stop("Рушій Slicenv не вирізає негативних частин: отвори, які вони утворюють, були б заповнені."));
    }
    let lowest = |o: &project::Object, i: &project::Instance| {
        let parts = o.volumes.iter().filter(|v| v.kind == VolumeKind::Part).map(|v| (i.transform * v.transform, v));
        parts.flat_map(|(t, v)| v.mesh.positions.iter().map(move |p| t.transform_point3((*p).into()).z)).fold(f64::INFINITY, f64::min)
    };
    let bottoms: Vec<f64> = objects
        .iter()
        .flat_map(|o| o.instances.iter().filter(|i| i.plate == Some(plate) && i.printable).map(|i| lowest(o, i)))
        .filter(|z| z.is_finite())
        .collect();
    if bottoms.iter().any(|z| *z < -f64::from(SUNK)) {
        out.push(Limit::stop("Частина моделі лежить нижче столу, а рушій Slicenv її не відрізає. Покладіть модель на стіл або відріжте нижню частину."));
    }
    let layer = number(all, "initial_layer_print_height").unwrap_or(0.2);
    if bottoms.iter().any(|z| *z > layer) {
        // Єдину підняту деталь рушій опустив би на стіл, а серед інших друкував би в повітрі.
        out.push(Limit::stop("Модель не торкається столу. Покладіть її на стіл, щоб нарізати рушієм Slicenv."));
    }
    if has(VolumeKind::Modifier) {
        out.push(Limit::warn("Рушій Slicenv не враховує модифікаторів: у їхніх межах діятимуть загальні налаштування."));
    }
    if has(VolumeKind::SupportBlocker) || has(VolumeKind::SupportEnforcer) {
        out.push(Limit::warn("Рушій Slicenv не враховує областей, у яких підтримки додано або заборонено вручну."));
    }
    let own: BTreeSet<String> = objects
        .iter()
        .flat_map(|o| std::iter::once(&o.config).chain(o.volumes.iter().filter(|v| v.kind == VolumeKind::Part).map(|v| &v.config)))
        .flat_map(|config| object_settings(config, all))
        .map(|(key, _)| key)
        .collect();
    if !own.is_empty() {
        out.push(Limit::warn("Рушій Slicenv не враховує окремих налаштувань об’єктів і частин: діятимуть загальні.").about(own));
    }
    if objects.iter().any(|o| project.layer_ranges_for_object(o.id).is_some_and(|r| !r.is_empty())) {
        out.push(Limit::warn("Рушій Slicenv не враховує окремих налаштувань для діапазонів висот."));
    }
    // Колір уже враховано вище: він дає щонайменше два філаменти.
    let painted = |key: &String| !key.ends_with("paint_color") && !key.ends_with("mmu_segmentation");
    if volumes().any(|v| v.mesh.triangle_attributes.values().any(|a| a.keys().any(painted))) {
        out.push(Limit::warn("Рушій Slicenv не враховує намальованих на моделі підтримок, шва й нечіткої поверхні."));
    }
    let side_file = |name: &str| project.archive.get(name).is_some_and(|b| b.iter().any(|c| !c.is_ascii_whitespace()));
    if side_file("Metadata/layer_heights_profile.txt") {
        out.push(Limit::warn("Рушій Slicenv не враховує змінної висоти шару: усі шари матимуть однакову висоту."));
    }
    if side_file("Metadata/brim_ear_points.txt") {
        out.push(Limit::warn("Рушій Slicenv не друкує кайми, розставленої на моделі вручну."));
    }
    out
}

/// Плоска коробка 10×10×2 мм: на ній рушій перевіряє налаштування перед справжньою нарізкою.
fn small_box([x, y]: [f64; 2]) -> Vec<[f32; 3]> {
    let corner = |i: usize| {
        let half = |bit: usize| if i & bit == 0 { -5.0 } else { 5.0 };
        [(x + half(1)) as f32, (y + half(2)) as f32, if i & 4 == 0 { 0.0 } else { 2.0 }]
    };
    const FACES: [usize; 36] = [
        0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4, 6, 1, 3, 5, 3, 7, 5,
    ];
    FACES.into_iter().map(corner).collect()
}

/// Звіт рушія зі stdout.
#[derive(Debug, Default)]
struct Report {
    layers: u32,
    seconds: f64,
    ignored: Vec<String>,
}

/// Запуск рушія; `Err` усередині — його пояснення, чому він відмовився.
fn run(
    engine: &Engine,
    stl: &Path,
    gcode: &Path,
    config: &Path,
    progress: bool,
    cancellation: &SliceCancellation,
) -> Result<std::result::Result<Report, Refused>> {
    let (out, err) = (gcode.with_extension("report"), gcode.with_extension("errors"));
    let progress = progress && abilities(&engine.path).progress;
    if progress {
        cancellation.watch_logs(vec![err.clone()]);
    }
    let status = cancellation
        .run(
            paths::host::command(&engine.path)
                .arg("slice")
                .arg(stl)
                .arg(gcode)
                .arg("--settings")
                .arg(config)
                .args(progress.then_some("--progress"))
                .stdin(Stdio::null())
                .stdout(fs::File::create(&out)?)
                .stderr(fs::File::create(&err)?),
            None,
        )
        .with_context(|| format!("не запустився {}", engine.path.display()))?;
    let text = |path: &Path| fs::read(path).map(|b| String::from_utf8_lossy(&b).trim().to_owned()).unwrap_or_default();
    if !status.success() {
        let said = text(&err);
        let said: Vec<&str> = said.lines().filter(|l| !l.starts_with("progress ")).collect();
        return Ok(Err(Refused { text: said.join("\n").trim().to_owned(), signal: paths::host::exit_signal(&status), code: status.code() }));
    }
    let report: Value = serde_json::from_str(&text(&out)).context("звіт рушія Slicenv не читається")?;
    // Немає `ignored` — невідомо, що пропущено: мовчати про це не можна.
    let ignored = report["ignored"].as_array().context("рушій Slicenv не назвав неврахованих параметрів")?;
    Ok(Ok(Report {
        layers: report["layers"].as_u64().unwrap_or(0) as u32,
        seconds: report["seconds"].as_f64().unwrap_or(0.0),
        ignored: ignored.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
    }))
}

struct Refused {
    /// Англійський текст рушія.
    text: String,
    signal: Option<i32>,
    code: Option<i32>,
}

/// Код `CLI_*` тієї самої відмови в OrcaSlicer: за ним Slicenv пояснює, котра модель і що з нею робити.
const OUTSIDE: i32 = -52;

/// Відмова рушія людською мовою й, якщо є, код такої самої відмови інших рушіїв.
fn refusal(refused: &Refused) -> (Limit, Option<i32>) {
    let text = refused.text.as_str();
    let has = |part: &str| text.contains(part);
    let stop = |text: &str| (Limit::stop(text), None);
    if refused.signal.is_some() || refused.code != Some(1) {
        return stop("Рушій Slicenv аварійно завершився.");
    }
    if has("does not fit on the plate") || has("where the printer cannot print") {
        return (Limit::stop("Модель, підтримка, спідниця або кайма виходить за межі області друку."), Some(OUTSIDE));
    }
    if has("the mesh has holes") {
        return stop("У поверхні моделі є отвори, а рушій Slicenv їх не закриває. Полагодьте модель або виберіть OrcaSlicer.");
    }
    if has("lower than a layer") {
        return stop("Модель нижча за один шар.");
    }
    if has("only printers with one nozzle") {
        return stop("Рушій Slicenv працює лише з принтерами, які мають одне сопло.");
    }
    if text.starts_with("the start G-code") || text.starts_with("the end G-code") || has("G-code, line") {
        return stop("Рушій Slicenv не розуміє власного G-code в профілі цього принтера або філаменту.");
    }
    let key = text.strip_prefix("the settings have no ").or_else(|| text.split_once(" = ").map(|(key, _)| key)).or_else(|| text.strip_suffix(" is not a list of points"));
    let key = key.map(str::trim).filter(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
    match key {
        Some("spiral_mode") => stop("Рушій Slicenv не підтримує режиму вази."),
        Some("raft_layers") => stop("Рушій Slicenv не друкує підкладки."),
        Some("gcode_flavor") => stop("Рушій Slicenv не підтримує цього принтера: його мова G-code невідома."),
        Some(key) => (Limit::stop("Рушій Slicenv не приймає значення параметра.").about([key.to_owned()]), None),
        None => stop("Рушій Slicenv не зміг нарізати цю модель."),
    }
}

const CANNOT: &str = "Рушій Slicenv не може нарізати цю пластину";
const UNSAFE: &str = "G-code рушія Slicenv не пройшов перевірки безпеки, тому друкувати його не можна.";

/// Незалежна перевірка готового G-code: рушій новий, і помилка в ньому не має дійти до принтера.
/// Шари — у межах області друку, температури — з профілю, наприкінці все вимкнено.
fn audit(gcode: &str, settings: &Map<String, Value>) -> Result<()> {
    let (lo, hi) = bed(settings).context("the bed is not a rectangle")?;
    let offset = nozzle_offset(settings);
    let tall = number(settings, "printable_height").context("no printable_height")?;
    let need = |key: &str| number(settings, key).with_context(|| format!("no {key}"));
    let (nozzle, nozzle_first) = (need("nozzle_temperature")?, need("nozzle_temperature_initial_layer")?);
    let key = bed_key(&settings.get("curr_bed_type").map(first).unwrap_or_default()).context("unknown bed type")?;
    let (heat, heat_first) = (need(key)?, need(&format!("{key}_initial_layer"))?);
    let hottest = ["nozzle_temperature_range_high", "filament_flush_temp"]
        .iter()
        .filter_map(|key| number(settings, key))
        .fold(nozzle.max(nozzle_first), f64::max);
    // Числом у власному G-code профілю буває й більше: X1C чистить сопло за 250 °C навіть з PLA.
    let own_codes: Vec<String> = settings.iter().filter(|(key, _)| key.ends_with("_gcode")).map(|(_, value)| first(value)).collect();
    let own = |command: &str, t: f64| {
        let same = |line: &str| line.trim_start().strip_prefix(command).is_some_and(|rest| rest.split([' ', ';']).any(|w| w == format!("S{t}")));
        own_codes.iter().any(|code| code.lines().any(same))
    };
    let (mut at, mut e, mut relative_e) = ([0.0f64; 3], 0.0f64, false);
    let (mut now_nozzle, mut now_bed) = (None, None);
    let (mut layer, mut custom, mut printed) = (0u32, true, 0u64);
    for (n, line) in gcode.lines().enumerate() {
        if let Some(comment) = line.strip_prefix("; ") {
            if comment == "CHANGE_LAYER" {
                layer += 1;
            } else if let Some(feature) = comment.strip_prefix("FEATURE:") {
                custom = feature.trim() == "Custom";
            }
            continue;
        }
        let code = line.split(';').next().unwrap_or_default();
        let mut words = code.split_ascii_whitespace();
        let Some(command) = words.next() else { continue };
        let value = |letter: u8| {
            let mut words = code.split_ascii_whitespace().skip(1);
            words.find_map(|w| (w.as_bytes()[0] == letter).then(|| w[1..].parse::<f64>().ok())?)
        };
        match command {
            "M82" => relative_e = false,
            "M83" => relative_e = true,
            "G92" => e = value(b'E').unwrap_or(e),
            "M104" | "M109" => {
                let Some(t) = value(b'S') else { continue };
                ensure!(t <= hottest || own(command, t), "line {}: nozzle {t} °C, the filament limit is {hottest} °C", n + 1);
                now_nozzle = Some(t);
            }
            "M140" | "M190" => {
                let Some(t) = value(b'S') else { continue };
                ensure!(t <= heat.max(heat_first) || own(command, t), "line {}: bed {t} °C, the profile says {} °C", n + 1, heat.max(heat_first));
                now_bed = Some(t);
            }
            "G0" | "G1" | "G2" | "G3" => {
                let mut moved = false;
                for (axis, letter) in b"XYZ".iter().enumerate() {
                    if let Some(v) = value(*letter) {
                        at[axis] = v;
                        moved |= axis < 2;
                    }
                }
                let Some(to) = value(b'E') else { continue };
                let pushed = if relative_e { to } else { to - e };
                if !relative_e {
                    e = to;
                }
                // Рухи стартового, кінцевого G-code й зміни шару — з профілю принтера, не з рушія.
                if custom || layer == 0 || !moved || pushed <= 0.0 {
                    continue;
                }
                let inside = (0..2).all(|a| (lo[a] - EDGE..=hi[a] + EDGE).contains(&(at[a] + offset[a]))) && at[2] > 0.0 && at[2] <= tall + EDGE;
                ensure!(inside, "line {}: X{} Y{} Z{} is outside the printable area", n + 1, at[0], at[1], at[2]);
                if layer == 1 {
                    ensure!(now_nozzle == Some(nozzle_first), "line {}: first layer at nozzle {now_nozzle:?}, not {nozzle_first} °C", n + 1);
                    ensure!(now_bed == Some(heat_first), "line {}: first layer at bed {now_bed:?}, not {heat_first} °C", n + 1);
                } else if layer > 2 {
                    ensure!(now_nozzle == Some(nozzle), "line {}: nozzle {now_nozzle:?}, not {nozzle} °C", n + 1);
                    ensure!(now_bed == Some(heat), "line {}: bed {now_bed:?}, not {heat} °C", n + 1);
                }
                printed += 1;
            }
            _ => {}
        }
    }
    ensure!(printed > 0, "no plastic is extruded");
    ensure!(now_nozzle == Some(0.0) && now_bed == Some(0.0), "heating is left on at the end: nozzle {now_nozzle:?}, bed {now_bed:?}");
    Ok(())
}

/// Похибка запису координат, мм.
const EDGE: f64 = 0.01;

/// Попередження, які інші рушії дають самі: м’яке сопло й гарячий стіл.
fn filament_warnings(orca: &Engine, all: &Map<String, Value>) -> Vec<SliceWarning> {
    let mut out = Vec::new();
    let own = number(all, "nozzle_hrc").filter(|h| *h > 0.0);
    let hardness = own.or(match all.get("nozzle_type").map(first).as_deref() {
        Some("hardened_steel") => Some(55.0),
        Some("stainless_steel") => Some(20.0),
        Some("tungsten_carbide") => Some(85.0),
        Some("brass") => Some(2.0),
        _ => None,
    });
    if hardness.zip(number(all, "required_nozzle_HRC")).is_some_and(|(has, needs)| has < needs) {
        out.push(SliceWarning::Engine("the_actual_nozzle_hrc_smaller_than_the_required_nozzle_hrc".into()));
    }
    let bed = bed_key(&all.get("curr_bed_type").map(first).unwrap_or_default()).and_then(|key| number(all, key));
    if bed.zip(number(all, "temperature_vitrification")).is_some_and(|(bed, soft)| soft > 0.0 && bed >= soft) {
        out.push(SliceWarning::Engine("bed_temperature_too_high_than_filament".into()));
    }
    crate::enclosure::drop_irrelevant(&mut out, orca, all);
    out
}

fn failure(title: &'static str, hint: String, code: Option<i32>, kind: FailureKind, details: Vec<String>, log: PathBuf) -> anyhow::Error {
    SliceFailure {
        engine: "Slicenv".into(),
        reason: String::new(),
        code,
        signal: None,
        kind,
        title,
        hint: hint.into(),
        details,
        log,
        crashed: false,
        safe_mode_exhausted: false,
    }
    .into()
}

pub(crate) fn slice(
    engine: &Engine,
    store: &PresetStore,
    request: &SliceRequest,
    cancellation: &SliceCancellation,
    started: Instant,
) -> Result<SliceOutput> {
    // OrcaSlicer могли видалити вже після вибору рушія.
    let orca = engine.catalog().map_err(|e| match e.is::<NeedsOrca>() {
        true => failure(CANNOT, NEEDS_ORCA.into(), None, FailureKind::System, Vec::new(), PathBuf::new()),
        false => e,
    })?;
    let info = engine.probe_cancellable(cancellation)?;
    cancellation.set_stage("Processing");
    let mut project = Project::load(&request.input)?;
    let settings = settings(&orca, Program::of(&engine.path), store, &request.selection, &request.overrides, &project, request.plate)?;
    if crate::cli::is_stl(&request.input)
        && let Some((lo, hi)) = bed(&settings.all)
    {
        center(&mut project, lo, hi);
    }
    let project = project;
    let stem = request.input.file_stem().map_or_else(|| "model".into(), |s| s.to_string_lossy().into_owned());
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let work = crate::cache_dir()
        .join(engine.kind.name())
        .join(crate::cli::safe_component(&info.identity))
        .join(format!("{stem}-plate{}-{}-{nonce}", request.plate, std::process::id()));
    fs::create_dir_all(&work)?;
    let job = Job { work: &work, engine, orca: &orca, store, info: &info, request, project: &project, settings: &settings, cancellation, started };
    let result = job.run();
    if cancellation.check().is_err() {
        let _ = fs::remove_dir_all(&work);
    }
    result
}

/// Окремий STL інші рушії ставлять посередині столу.
fn center(project: &mut Project, lo: [f64; 2], hi: [f64; 2]) {
    for object in &mut project.objects {
        for instance in &mut object.instances {
            let points = object.volumes.iter().flat_map(|v| {
                let transform = instance.transform * v.transform;
                v.mesh.positions.iter().map(move |p| transform.transform_point3((*p).into()))
            });
            let (mut from, mut to) = (project::DVec3::INFINITY, project::DVec3::NEG_INFINITY);
            for p in points {
                (from, to) = (from.min(p), to.max(p));
            }
            if from.is_finite() && to.is_finite() {
                let middle = project::DVec3::new((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, 0.0);
                let shift = middle - project::DVec3::new((from.x + to.x) / 2.0, (from.y + to.y) / 2.0, from.z);
                instance.transform = project::DAffine3::from_translation(shift) * instance.transform;
            }
        }
    }
}

struct Job<'a> {
    work: &'a Path,
    engine: &'a Engine,
    orca: &'a Engine,
    store: &'a PresetStore,
    info: &'a EngineInfo,
    request: &'a SliceRequest,
    project: &'a Project,
    settings: &'a Settings,
    cancellation: &'a SliceCancellation,
    started: Instant,
}

impl Job<'_> {
    fn run(&self) -> Result<SliceOutput> {
        let Self { work, engine, orca, store, info, request, project, settings, cancellation, started } = *self;
        let plate = request.plate;
        let log = work.join("own.errors");
        let limits = limits(engine, settings, project, plate, cancellation)?;
        if let Some(stop) = limits.iter().find(|l| l.stops) {
            return Err(failure(CANNOT, stop.text.clone(), None, FailureKind::Model, stop.keys.clone(), log));
        }
        let points = mesh(project, plate)?;
        cancellation.check()?;
        if points.is_empty() {
            let (kind, title, hint) = crate::explain_failure(Some(-50), None);
            return Err(failure(title, hint.into(), Some(-50), kind, Vec::new(), log));
        }
        let (stl, raw, config) = (work.join("plate.stl"), work.join("own.gcode"), work.join("settings.txt"));
        let mut labels = if abilities(&engine.path).labels { labels(project, plate) } else { Vec::new() };
        if labels.len() != points.len() / 3 {
            labels.clear();
        }
        write_stl(&points, &labels, &stl)?;
        drop(points);
        let block = config_block(&settings.all);
        fs::write(&config, &block)?;
        fs::write(
            work.join("provenance.json"),
            serde_json::to_vec_pretty(&json!({
                "engine": engine.kind.name(), "version": info.version, "identity": info.identity, "binary": engine.path,
                "preset_root": store.root(),
                "selection": {
                    "machine": request.selection.machine, "process": request.selection.process,
                    "filament": request.selection.filament, "bed_type": request.selection.bed_type,
                },
            }))?,
        )?;
        cancellation.set_stage("Generating G-code");
        let report = match run(engine, &stl, &raw, &config, true, cancellation)? {
            Ok(report) => report,
            Err(refused) => {
                let (limit, code) = refusal(&refused);
                let kind = if refused.signal.is_some() { FailureKind::System } else { FailureKind::Model };
                let mut details = limit.keys;
                details.push(refused.text.clone());
                return Err(failure("Рушій Slicenv не нарізав модель", limit.text, code, kind, details, log));
            }
        };
        let _ = fs::remove_file(&stl);
        let text = fs::read_to_string(&raw)?;
        if let Err(e) = audit(&text, &settings.all) {
            return Err(failure("Рушій Slicenv не нарізав модель", UNSAFE.into(), None, FailureKind::App, vec![format!("{e:#}")], log));
        }
        // Параметри — у самому G-code, як в інших рушіїв: звідти їх читають «Перегляд» і перефарбування.
        let gcode = work.join(format!("plate_{plate}.gcode"));
        const HEADER_END: &str = "; HEADER_BLOCK_END\n";
        let at = text.find(HEADER_END).context("у G-code рушія Slicenv немає заголовка")? + HEADER_END.len();
        let mut out = std::io::BufWriter::new(fs::File::create(&gcode)?);
        for part in [&text[..at], "\n; CONFIG_BLOCK_START\n", &block, "; CONFIG_BLOCK_END\n", &text[at..]] {
            out.write_all(part.as_bytes())?;
        }
        out.flush()?;
        drop((out, text));
        let _ = fs::remove_file(&raw);
        cancellation.check()?;

        let summary = crate::safe_mode::summarize_gcode(&gcode)?;
        let summary = crate::safe_mode::GcodeSummary { layers: summary.layers.or(Some(report.layers)), ..summary };
        let print_time = summary.print_time.filter(|t| *t > 0.0).unwrap_or(report.seconds);
        let grams = summary.filament_grams.filter(|g| *g > 0.0).context("рушій Slicenv не назвав ваги філаменту")?;
        ensure!(print_time > 0.0, "рушій Slicenv не назвав часу друку");
        let gcode_3mf = work.join(format!("{stem}-plate{plate}.gcode.3mf", stem = request.input.file_stem().unwrap_or_default().to_string_lossy()));
        let meta = crate::safe_mode::PackageMeta {
            printer_model_id: store.machine_model_id(&request.selection.machine).unwrap_or_default(),
            filament_colours: crate::cli::project_colours(&request.input),
        };
        crate::safe_mode::package_gcode(&gcode, &gcode_3mf, plate, &summary, &settings.all, &meta)?;

        let known: BTreeSet<&String> = limits.iter().flat_map(|l| &l.keys).collect();
        let late: Vec<String> = report.ignored.iter().filter(|key| !known.contains(key)).cloned().collect();
        let mut warnings = filament_warnings(orca, &settings.all);
        warnings.extend(limits.iter().cloned().map(|l| SliceWarning::Ignored { text: l.text, keys: l.keys }));
        if !late.is_empty() {
            warnings.push(SliceWarning::Ignored { text: IGNORED.into(), keys: late });
        }
        Ok(SliceOutput {
            gcode_3mf,
            print_time: Duration::try_from_secs_f64(print_time).context("invalid print-time prediction")?,
            filament_grams: grams,
            layer_height: number(&settings.all, "layer_height").unwrap_or(0.0),
            elapsed: started.elapsed(),
            warnings,
            compatibility_note: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::{PlateLayerEvent, Primitive};

    fn a1() -> Map<String, Value> {
        let values = json!({
            "printer_model": "Bambu Lab A1", "printable_area": ["0x0", "256x0", "256x256", "0x256"], "printable_height": "256",
            "nozzle_temperature": ["220"], "nozzle_temperature_initial_layer": ["220"], "nozzle_temperature_range_high": ["240"],
            "curr_bed_type": "Textured PEI Plate", "textured_plate_temp": ["60"], "textured_plate_temp_initial_layer": ["65"],
            "machine_start_gcode": "M104 S250 ; wipe\nM190 S[bed]", "initial_layer_print_height": "0.2",
        });
        values.as_object().unwrap().clone()
    }

    fn cube() -> Project {
        let mut project = Project::default();
        project.add_plate("").unwrap();
        let mesh = Primitive::Cube.mesh();
        project.add_mesh_object("куб", mesh, 1, [128.0; 2], [0.0; 2], [256.0; 2]).unwrap();
        project
    }

    fn texts(project: &Project, settings: &Map<String, Value>) -> Vec<(bool, String)> {
        plate_limits(project, 1, settings).into_iter().map(|l| (l.stops, l.text)).collect()
    }

    #[test]
    fn settings_are_written_the_way_orca_writes_them() {
        assert_eq!(config_value(&json!("G28\nM104 S\"1\"")), "G28\\nM104 S\\\"1\\\"");
        assert_eq!(config_value(&json!(["0x0", "256x0"])), "0x0,256x0");
        assert_eq!(config_value(&json!(["PLA", "PETG"])), "PLA;PETG");
        assert_eq!(config_value(&json!(["M106 P3 S0\n"])), "\"M106 P3 S0\\n\"");
        assert_eq!(config_value(&json!(true)), "1");
    }

    #[test]
    fn only_a_rectangular_bed_is_accepted() {
        assert_eq!(bed(&a1()), Some(([0.0; 2], [256.0; 2])));
        let area = |points: Value| bed(json!({"printable_area": points}).as_object().unwrap());
        assert_eq!(area(json!("-110x-100,110x-100,110x100,-110x100")), Some(([-110.0, -100.0], [110.0, 100.0])));
        assert_eq!(area(json!(["0x10", "10x0", "20x10", "10x20"])), None);
        assert_eq!(area(json!([])), None);
    }

    #[test]
    fn a_stable_orca_wins_over_a_newer_beta() {
        let mut versions = ["2.5.0-beta", "2.4.2", "OrcaSlicer 2.5.0", "2.5.5-rc1", "2.10.0"];
        versions.sort_by_key(|v| version_rank(v));
        assert_eq!(versions, ["2.5.0-beta", "2.5.5-rc1", "2.4.2", "OrcaSlicer 2.5.0", "2.10.0"]);
    }

    #[test]
    fn what_the_engine_cannot_do_is_said_before_slicing() {
        let settings = a1();
        assert_eq!(texts(&cube(), &settings), []);
        let said = |project: &Project, stops: bool, part: &str| {
            let texts = texts(project, &settings);
            assert!(texts.iter().any(|(s, t)| *s == stops && t.contains(part)), "{part}: {texts:?}");
        };
        let id = cube().objects[0].id;
        let config = |key: &str, value: &str| project::Config::from([(key.to_owned(), value.to_owned())]);

        let mut second = cube();
        second.set_object_config(id, config("extruder", "2")).unwrap();
        said(&second, true, "першим філаментом");

        let mut sunk = cube();
        sunk.objects[0].instances[0].transform.translation.z -= 1.0;
        said(&sunk, true, "нижче столу");
        let mut lifted = cube();
        lifted.objects[0].instances[0].transform.translation.z += 5.0;
        said(&lifted, true, "не торкається столу");

        for (kind, stops, part) in [
            (VolumeKind::NegativeVolume, true, "негативних"),
            (VolumeKind::Modifier, false, "модифікаторів"),
            (VolumeKind::SupportBlocker, false, "вручну"),
        ] {
            let mut project = cube();
            let mut volume = project.objects[0].volumes[0].clone();
            volume.kind = kind;
            project.objects[0].volumes.push(volume);
            said(&project, stops, part);
        }

        let mut pause = cube();
        pause.add_layer_event(1, &PlateLayerEvent { top_z: 1.0, kind: LayerEventKind::Pause, extruder: 1, color: String::new(), gcode: String::new() }).unwrap();
        said(&pause, true, "пауз");
    }

    #[test]
    fn every_copy_has_its_own_label() {
        let mut project = cube();
        assert!(labels(&project, 1).is_empty(), "єдину деталь не пропускають");
        let mut copy = project.objects[0].instances[0].clone();
        copy.transform.translation.x += 40.0;
        project.objects[0].instances.push(copy.clone());
        copy.printable = false;
        project.objects[0].instances.push(copy);
        let labels = labels(&project, 1);
        assert_eq!(labels.len(), mesh(&project, 1).unwrap().len() / 3);
        assert_eq!((labels[0], labels[labels.len() / 2 - 1], labels[labels.len() / 2]), (1, 1, 2));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.stl");
        write_stl(&mesh(&project, 1).unwrap(), &labels, &path).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!((bytes.len(), &bytes[132..134], &bytes[bytes.len() - 2..]), (84 + 50 * labels.len(), &[1, 0][..], &[2, 0][..]));
    }

    #[test]
    fn different_settings_of_objects_are_named() {
        let mut settings = a1();
        settings.insert("wall_loops".into(), json!("2"));
        let mut project = cube();
        let id = project.objects[0].id;
        project.set_object_config(id, project::Config::from([("wall_loops".into(), "5".into())])).unwrap();
        let limits = plate_limits(&project, 1, &settings);
        assert_eq!((limits.len(), limits[0].stops, &limits[0].keys[..]), (1, false, &["wall_loops".to_owned()][..]));
        // Те саме значення іншим записом — не відмінність.
        settings.insert("wall_loops".into(), json!(["5.0"]));
        assert_eq!(plate_limits(&project, 1, &settings), []);
    }

    #[test]
    fn refusals_are_explained_in_words() {
        let said = |text: &str| refusal(&Refused { text: text.into(), signal: None, code: Some(1) });
        assert_eq!(said("the model does not fit on the plate").1, Some(OUTSIDE));
        assert!(said("spiral_mode = 1 is not supported yet").0.text.contains("вази"));
        assert_eq!(said("the settings have no wall_sequence").0.keys, ["wall_sequence"]);
        assert!(said("the start G-code, line 8: print_bed_max is not known").0.text.contains("власного G-code"));
        assert!(said("something new").0.stops);
        assert!(refusal(&Refused { text: String::new(), signal: Some(11), code: None }).0.text.contains("аварійно"));
    }

    #[test]
    fn unsafe_gcode_is_rejected() {
        let good = "M104 S250\nM190 S65\nM109 S220\nM83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 Y10 Z0.2 E1\n\
                    ; CHANGE_LAYER\nM140 S60\nG1 X20 E1\n; CHANGE_LAYER\nG1 X30 Z0.6 E1\n; FEATURE: Custom\nM140 S0\nM104 S0\n";
        let check = |from: &str, to: &str| {
            assert!(good.contains(from), "{from}");
            audit(&good.replacen(from, to, 1), &a1()).map_err(|e| format!("{e:#}"))
        };
        assert_eq!(check("M83", "M83"), Ok(()));
        for (from, to, why) in [
            ("X30", "X300", "outside"),
            ("Z0.6", "Z300", "outside"),
            ("M104 S250", "M104 S260", "nozzle 260"),
            ("M190 S65", "M190 S90", "bed 90"),
            ("M109 S220", "M109 S200", "first layer at nozzle"),
            ("M140 S60\n", "", "not 60"),
            ("M104 S0\n", "", "left on"),
            ("M140 S0\n", "", "left on"),
            ("M190 S65", "M190 S60", "first layer at bed"),
            ("Z0.2", "Z0", "outside"),
            ("Z0.2", "Z-0.2", "outside"),
            ("E1", "", "no plastic"),
        ] {
            let mut said = check(from, to);
            if why == "no plastic" {
                said = audit(&good.replace("E1", ""), &a1()).map_err(|e| format!("{e:#}"));
            }
            assert!(said.as_ref().is_err_and(|e| e.contains(why)), "{to}: {said:?}");
        }
        // Абсолютна екструзія: той самий E вдруге — рух без пластику, а більший — уже друк.
        let absolute = |last: &str| {
            let gcode = good.replace("M83", "M82").replace("G1 X20 E1", "G1 X20 E2").replace("G1 X30 Z0.6 E1", last);
            audit(&gcode, &a1())
        };
        assert!(absolute("G1 X300 Z0.6 E2").is_ok());
        assert!(absolute("G1 X300 Z0.6 E3").is_err());
    }

    #[test]
    fn a_shifted_nozzle_needs_an_engine_that_knows_about_it() {
        let offset = |v: Value| nozzle_offset(json!({"extruder_offset": v}).as_object().unwrap());
        assert_eq!((offset(json!(["0x2"])), offset(json!("0x0")), nozzle_offset(&a1())), ([0.0, 2.0], [0.0; 2], [0.0; 2]));
        assert!(ignores_offset("0.5.0") && ignores_offset("0.5.1"));
        assert!(!ignores_offset("0.5.2") && !ignores_offset("0.6.0"));
        // Координати біля краю — від’ємні, а пластик лягає на стіл.
        let near = "M104 S220\nM190 S65\nM83\n; CHANGE_LAYER\n; FEATURE: Outer wall\nG1 X10 Y-1 Z0.2 E1\n; FEATURE: Custom\nM140 S0\nM104 S0\n";
        let mut shifted = a1();
        shifted.insert("extruder_offset".into(), json!(["0x2"]));
        assert!(audit(near, &a1()).is_err() && audit(near, &shifted).is_ok());
    }

    #[test]
    fn acceleration_is_limited_like_in_orca() {
        let dir = tempfile::tempdir().unwrap();
        let orca = Engine { kind: EngineKind::Orca, path: dir.path().join("AppRun") };
        let capped = |model: &str| {
            let all = json!({"printer_model": model, "machine_max_acceleration_x": ["12000", "5000"]});
            let mut all = all.as_object().unwrap().clone();
            safe_limits(&orca, &mut all);
            all["machine_max_acceleration_x"].clone()
        };
        assert_eq!(capped("Bambu Lab A1"), json!(["6000", "5000"]));
        assert_eq!(capped("Bambu Lab P1S"), json!(["12000", "5000"]));
        // Числа з файла OrcaSlicer важать більше за вбудовані.
        let profiles = dir.path().join("resources/profiles/BBL");
        fs::create_dir_all(&profiles).unwrap();
        let limits = json!({"printer": {"Bambu Lab A1": {"machine_limits": {"cli_safe_acceleration_x": "4000,4000"}}}});
        fs::write(profiles.join("cli_config.json"), limits.to_string()).unwrap();
        assert_eq!(capped("Bambu Lab A1"), json!(["4000", "4000"]));
    }

    #[cfg(unix)]
    #[test]
    fn the_engine_itself_says_whether_it_can_slice() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let engine = |name: &str, answer: &str| {
            let path = dir.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{answer}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        assert!(can_slice(&engine("new", "echo '{\"preview\":1,\"slice\":1}'")));
        let newer = abilities(&engine("newer", "echo '{\"preview\":1,\"slice\":1,\"progress\":1,\"labels\":1}'"));
        assert_eq!(newer, Abilities { slice: true, progress: true, labels: true });
        assert!(!can_slice(&engine("other", "echo '{\"preview\":1,\"slice\":2}'")));
        assert!(!can_slice(&engine("old", "echo unknown command >&2; exit 2")));
        assert!(!can_slice(&dir.path().join("missing")));
    }
}
