//! Порівняння рушіїв нарізки: одна фіксована модель, 2–N керованих версій, таблиця
//! метрик з дельтами й структурований диф `CONFIG_BLOCK` (дослідження R1,
//! `docs/research/engine-compare.md`, крок 2 рекомендації: headless-ядро до GUI).
//!
//! Геометрія для всіх рушіїв одна: файл подається як є, без перекладання й
//! орієнтації — `--arrange 0 --orient 0`, як заведено в `cli` (для STL `cli` сам
//! вмикає arrange: митець без розкладання може не вміститися на стіл, і це частина
//! нарізки, а не різниця рушіїв). Кожен рушій бере однойменні профілі з власного
//! каталогу версії (`PresetStore::open_for_engine`), тож у режимі «як є» видно
//! чесну різницю дефолтів версій.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Map, Value};

use crate::{
    Cancelled, Engine, EngineKind, Kind, Overrides, PresetStore, Selection, SliceCancellation,
    SliceRequest, SliceWarning, is_meta_key, slice_with_engine_cancellable,
};

/// Режим вирівнювання налаштувань між рушіями (R1, «Політика вирівнювання»).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlignMode {
    /// «Як є»: кожен рушій зі своїми рідними дефолтами профілю. Показує реальну
    /// різницю після оновлення версії чи переходу Bambu ↔ Orca, включно з дрейфом
    /// дефолтів (`sparse_infill_pattern: crosshatch → grid` між Orca 2.4 і 2.5).
    #[default]
    AsIs,
    /// «Вирівняно»: спільні ключі примусово однакові, значення з першого рушія.
    /// Показує різницю самих алгоритмів нарізки. Ключі, які не вдалося перенести,
    /// перераховано в [`AlignmentReport::unaligned`] з причинами.
    Aligned,
}

impl AlignMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AsIs => "asis",
            Self::Aligned => "aligned",
        }
    }
}

/// Рушій порівняння: специфікація як задана, і розрішений бінарник.
#[derive(Clone, Debug)]
pub struct CompareEngine {
    /// «orca:2.4.2», «bambu:02.07.01.62-…» або «orca:/шлях/до/AppRun».
    pub spec: String,
    pub engine: Engine,
    /// Власна копія моделі для цього рушія; `None` — спільний [`CompareRequest::input`].
    pub input: Option<PathBuf>,
    /// Правки поверх профілів цього рушія.
    pub overrides: Overrides,
}

impl CompareEngine {
    pub fn new(spec: impl Into<String>, engine: Engine) -> Self {
        Self { spec: spec.into(), engine, input: None, overrides: Overrides::default() }
    }
}

/// Пакетне порівняння: що нарізати і ким.
#[derive(Clone, Debug)]
pub struct CompareRequest {
    /// Фіксована модель `.3mf` (Bambu/Orca) або `.stl`; усім рушіям один і той самий файл.
    pub input: PathBuf,
    /// Номер пластини з 1, як у Bambu Studio.
    pub plate: u32,
    /// Рушії в порядку порівняння; перший — базовий (дельти, диф і значення вирівнювання).
    pub engines: Vec<CompareEngine>,
    /// Профілі тими самими назвами в каталозі кожного рушія (рідні дефолти версії).
    pub selection: Selection,
    pub align: AlignMode,
    /// `Some` — як у нарізці; `None` — автоматично: Orca на 3MF, збереженому Bambu Studio
    /// (новіші файли інакше відмовляють із кодом −24).
    pub allow_newer_file: Option<bool>,
}

/// Параметри порівняння, які не входять у запит.
#[derive(Default)]
pub struct CompareOptions {
    /// Перевірка «чи прийме цільний рушій це значення» перед примусовим перенесенням
    /// (схема налаштувань цільної родини у викликача: `settings::Schema` у mcp і
    /// застосунку; сам `slicer` не залежить від `settings`, щоб не зациклити крейти).
    /// `None` — переносити без перевірки: ризик коду −18 на несумісних enum/bool
    /// (`enable_arc_fitting: 1 ↔ enabled`).
    pub validate: Option<Arc<dyn Fn(&EngineKind, &str, &Value) -> Result<(), String> + Send + Sync>>,
}

/// Метрики одного рушія: з `.gcode.3mf`, який він щойно зібрав.
#[derive(Clone, Debug)]
pub struct EngineMetrics {
    /// Час роботи CLI рушія по стінах, с.
    pub elapsed_s: f64,
    /// Повний час друку: шапка G-code, а без неї — власна оцінка Slicenv (`Report`).
    pub total_time_s: f64,
    /// Час друку моделі (повний без підготовчого G-code).
    pub model_time_s: f64,
    pub layers: u32,
    pub max_z_mm: Option<f32>,
    /// Увесь філамент: мм і г (`Report::total_filament`; `None`, якщо в G-code немає
    /// ані підсумків, ані рухів екструзії).
    pub filament_mm: Option<f64>,
    pub filament_g: Option<f64>,
    /// По слотах із рядків Orca `; filament used [mm|cm3|g] = a, b, …`; Bambu їх не
    /// пише — порожньо (див. `gcode::GcodeStats`).
    pub filament_used_mm: Vec<f64>,
    pub filament_used_cm3: Vec<f64>,
    pub filament_used_g: Vec<f64>,
    /// `; total filament change = N` (Orca).
    pub filament_changes: Option<u32>,
    /// `CONFIG_BLOCK` з G-code — фактично підставлені налаштування цього рушія.
    pub config: BTreeMap<String, String>,
}

/// Відносні дельти метрик до базового рушія.
#[derive(Clone, Debug, PartialEq)]
pub struct Deltas {
    pub total_time_pct: Option<f64>,
    pub model_time_pct: Option<f64>,
    pub filament_mm_pct: Option<f64>,
    pub filament_g_pct: Option<f64>,
    /// Часу роботи CLI по стінах, % (для важких сіток показує ще й швидкість самого рушія).
    pub elapsed_pct: Option<f64>,
    /// Різниця шарів у штуках.
    pub layers: i64,
    /// Різниця змін філаменту в штуках (`None`, якщо один із рушіїв не написав підсумок).
    pub filament_changes: Option<i64>,
}

/// Один ключ дифу конфігів: `base` — значення базового рушія, `other` — цього;
/// для `added` порожній `base`, для `removed` — `other`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigEntry {
    pub key: String,
    pub base: Option<String>,
    pub other: Option<String>,
}

/// Структурований диф `CONFIG_BLOCK` проти базового рушія, без шуму.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigDiff {
    /// Ключі з різними значеннями.
    pub changed: Vec<ConfigEntry>,
    /// Є лише в цьому рушії.
    pub added: Vec<ConfigEntry>,
    /// Є лише в базовому.
    pub removed: Vec<ConfigEntry>,
    /// Прихованих різних ключів, відфільтрованих [`is_noise_key`].
    pub noise_filtered: usize,
}

/// Ключ, який не вдалося вирівняти, з причиною.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnalignedKey {
    pub key: String,
    pub reason: String,
}

/// Звіт режиму [`AlignMode::Aligned`] для одного рушія.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlignmentReport {
    /// Спільних ключів вирівняно (значення базового рушія).
    pub aligned: usize,
    /// З них мали різні значення (решта й так збігалася).
    pub forced: usize,
    pub unaligned: Vec<UnalignedKey>,
}

/// Результат одного рушія в пакеті: метрики або помилка. Падіння одного рушія —
/// рядок із помилкою, а не провал усього прогону (R1, ризик 6).
#[derive(Clone, Debug)]
pub struct EngineOutcome {
    pub engine: Engine,
    /// Специфікація як задана в запиті.
    pub spec: String,
    /// «OrcaSlicer 2.4.2» з `--help` рушія; бінарник не відповів — «orca <шлях>».
    pub label: String,
    pub metrics: Option<EngineMetrics>,
    /// Помилка цього рушія (`SliceFailure` із заголовком і порадою, як у нарізці).
    pub error: Option<Arc<anyhow::Error>>,
    /// Готовий `.gcode.3mf` у кеші нарізок — можна дивитися далі через `gcode_stats`.
    pub gcode_3mf: Option<PathBuf>,
    pub warnings: Vec<SliceWarning>,
    /// Диф конфігів проти базового рушія (`None` у базового).
    pub config_diff: Option<ConfigDiff>,
    /// Дельти до базового (`None` у базового або без метрик).
    pub deltas: Option<Deltas>,
    /// Звіт вирівнювання (`None` у базового і в режимі «як є»).
    pub aligned: Option<AlignmentReport>,
}

impl EngineOutcome {
    fn new(chosen: &CompareEngine) -> Self {
        Self {
            engine: chosen.engine.clone(),
            spec: chosen.spec.clone(),
            label: chosen.engine.kind.name().to_owned(),
            metrics: None,
            error: None,
            gcode_3mf: None,
            warnings: Vec::new(),
            config_diff: None,
            deltas: None,
            aligned: None,
        }
    }
}

/// Ключі `CONFIG_BLOCK`, які не мають сенсу в дифі порівняння: значення різниться
/// завжди й нічого не каже про друк. Групи: ідентифікатори, які кожен рушій генерує
/// свої; списки сумісності каталогу; хто й коли зберігав профіль (назва програми з
/// версією, дата); шляхи до ресурсів. Список явний — додати ключ легше, ніж
/// пояснювати евристику за значеннями.
pub fn is_noise_key(key: &str) -> bool {
    matches!(
        key,
        "filament_ids"                      // ідентифікатори системних філаментів рушія
            | "filament_self_index"         // службовий індекс слота філаменту
            | "upward_compatible_machine"   // список моделей принтерів каталогу
            | "compatible_printers"         // принтери профілю
            | "compatible_printers_condition"
            | "print_compatible_printers"
            | "inherits"                    // назва батьківського профілю
            | "name"                        // назва профілю
            | "from"                        // програма, що зберегла профіль: назва + версія
            | "version"                     // дата збереження профілю
            | "different_settings_to_system" // перелік змінених ключів (службовий)
            | "best_object_removal"         // порядок знімання деталей, метадані принтера
            | "best_support_removal"        // порядок знімання підтримок, метадані принтера
            | "thumbnails"                  // шлях до мініатюри пластини
    )
}

/// Диф двох `CONFIG_BLOCK` (фактично підставлені налаштування з G-code): ключі з
/// різними значеннями, додані й прибрані; ідентифікатори, дати й шляхи —
/// відфільтровані ([`is_noise_key`]) і пораховані окремо.
pub fn config_diff(base: &BTreeMap<String, String>, other: &BTreeMap<String, String>) -> ConfigDiff {
    let mut diff = ConfigDiff::default();
    let keys: BTreeSet<&String> = base.keys().chain(other.keys()).collect();
    for key in keys {
        let (b, o) = (base.get(key), other.get(key));
        if b == o {
            continue;
        }
        if is_noise_key(key) {
            diff.noise_filtered += 1;
            continue;
        }
        let entry = ConfigEntry { key: key.clone(), base: b.cloned(), other: o.cloned() };
        match (b, o) {
            (Some(_), Some(_)) => diff.changed.push(entry),
            (None, Some(_)) => diff.added.push(entry),
            (Some(_), None) => diff.removed.push(entry),
            (None, None) => unreachable!("різні значення без значень"),
        }
    }
    diff
}

/// Дельти до базового рушія: відсотки для часу й філаменту, штуки для шарів і змін
/// філаменту; метрики, яких немає в одного з рушіїв, — `None` (обидва «не знаю»
/// не виглядають як нульова різниця).
pub fn deltas(base: &EngineMetrics, other: &EngineMetrics) -> Deltas {
    let pct = |base: f64, other: f64| (base > 0.0).then_some((other - base) / base * 100.0);
    let both = |a: Option<f64>, b: Option<f64>| a.zip(b);
    Deltas {
        total_time_pct: pct(base.total_time_s, other.total_time_s),
        model_time_pct: pct(base.model_time_s, other.model_time_s),
        filament_mm_pct: both(base.filament_mm, other.filament_mm).and_then(|(b, o)| pct(b, o)),
        filament_g_pct: both(base.filament_g, other.filament_g).and_then(|(b, o)| pct(b, o)),
        elapsed_pct: pct(base.elapsed_s, other.elapsed_s),
        layers: other.layers as i64 - base.layers as i64,
        filament_changes: base
            .filament_changes
            .zip(other.filament_changes)
            .map(|(b, o)| o as i64 - b as i64),
    }
}

/// Розгорнуті конфіги трьох профілів одного рушія — те, що нарізка пише в
/// `machine.json` / `process.json` / `filament.json`.
#[derive(Clone, Debug, Default)]
pub struct FlatConfig {
    pub machine: Map<String, Value>,
    pub process: Map<String, Value>,
    pub filament: Map<String, Value>,
}

impl FlatConfig {
    /// Плоский вигляд: machine → process → filament, перший профіль виграє. Ключі
    /// між профілями зазвичай не повторюються; якби повторилися — беремо machine як
    /// найточнішу область (принтер).
    fn merged(&self) -> BTreeMap<String, &Value> {
        let mut out: BTreeMap<String, &Value> = BTreeMap::new();
        for map in [&self.machine, &self.process, &self.filament] {
            for (key, value) in map {
                out.entry(key.clone()).or_insert(value);
            }
        }
        out
    }

    /// У якому профілі цільного рушія живе ключ — туди йде перевизначення.
    fn bucket_of(&self, key: &str) -> Option<Kind> {
        [(Kind::Machine, &self.machine), (Kind::Process, &self.process), (Kind::Filament, &self.filament)]
            .into_iter()
            .find(|(_, map)| map.contains_key(key))
            .map(|(kind, _)| kind)
    }

    fn value_of(&self, kind: Kind, key: &str) -> Option<&Value> {
        match kind {
            Kind::Machine => self.machine.get(key),
            Kind::Process => self.process.get(key),
            Kind::Filament => self.filament.get(key),
        }
    }
}

/// Ключі, які не вирівнюються навіть у спільному наборі: службові ключі профілів
/// ([`is_meta_key`]) і метадані каталогу — списки сумісності в цільного рушія свої,
/// і примусове значення базового лише ламало б йому пошук батьків.
fn alignable(key: &str) -> bool {
    !matches!(
        key,
        "compatible_printers"
            | "compatible_printers_condition"
            | "print_compatible_printers"
            | "upward_compatible_machine"
            | "best_object_removal"
            | "best_support_removal"
    )
}

impl Overrides {
    /// Ключ у JSON потрібного профілю (поряд вставлення як у `cli::slice`).
    fn put(&mut self, kind: Kind, key: &str, value: Value) {
        match kind {
            Kind::Machine => self.machine.insert(key.to_owned(), value),
            Kind::Process => self.process.insert(key.to_owned(), value),
            Kind::Filament => self.filament.insert(key.to_owned(), value),
        };
    }
}

/// Вирівнювання налаштувань: для кожного ключа базового рушія, що є й у цільного,
/// значення базового стає перевизначенням цільного. `accept` — перевірка значення
/// за схемою цільного рушія (без неї несумісні enum дають код −18, R1, ризик 2);
/// помилка перевірки — причина в `unaligned`. Службові ключі й метадані пропускаються.
pub fn align_configs(
    base: &FlatConfig,
    target: &FlatConfig,
    accept: &dyn Fn(&str, &Value) -> Result<(), String>,
) -> (Overrides, AlignmentReport) {
    let mut overrides = Overrides::default();
    let mut report = AlignmentReport::default();
    for (key, base_value) in base.merged() {
        if is_meta_key(&key) || !alignable(&key) {
            continue;
        }
        let Some(bucket) = target.bucket_of(&key) else {
            report.unaligned.push(UnalignedKey {
                key,
                reason: "the key is not present in this engine's profiles".into(),
            });
            continue;
        };
        if target.value_of(bucket, &key) == Some(base_value) {
            report.aligned += 1;
            continue;
        }
        match accept(&key, base_value) {
            Ok(()) => {
                overrides.put(bucket, &key, base_value.clone());
                report.aligned += 1;
                report.forced += 1;
            }
            Err(reason) => report.unaligned.push(UnalignedKey { key, reason }),
        }
    }
    (overrides, report)
}

/// Рушії за специфікаціями «<bambu|orca>:<версія керованої установки або шлях до бінарника>» або за
/// `id` з [`crate::installed::list`]. Керовані версії шукає в `<data>/engines/<family>/` (менеджер
/// рушіїв Slicenv): точна тека версії, тека з суфіксом («02.07.01.62-…») або версія з `manifest.json`.
pub fn resolve_engines(specs: &[String]) -> Result<Vec<CompareEngine>> {
    let dir = crate::product::data_dir().join("engines");
    let managed = Engine::managed(&dir);
    let installed = std::cell::OnceCell::new();
    let installed = || installed.get_or_init(|| crate::installed::list(None));
    specs
        .iter()
        .map(|spec| {
            resolve_engine(spec, &managed).or_else(|err| {
                // Власні рушії й ті, що не від менеджера, — лише за точним `id`.
                let found = installed().iter().find(|i| i.id == spec.trim());
                found.map(|i| CompareEngine::new(spec, i.engine.clone())).ok_or(err)
            })
        })
        .collect()
}

fn resolve_engine(spec: &str, managed: &[Engine]) -> Result<CompareEngine> {
    let (kind, rest) = spec.trim().split_once(':').with_context(|| {
        format!(
            "engine “{spec}”: expected “<bambu|orca>:<managed version or path to the binary>” or an id from list_engines"
        )
    })?;
    let kind = match kind.trim() {
        "bambu" => EngineKind::Bambu,
        "orca" => EngineKind::Orca,
        "slicenv" => bail!("there is no installed engine “{spec}”: call list_engines for the ids"),
        other => bail!("unknown engine family “{other}” in “{spec}”: expected bambu, orca or slicenv"),
    };
    let rest = rest.trim();
    let path = Path::new(rest);
    if path.is_file() {
        return Ok(CompareEngine::new(spec, Engine { kind, path: path.to_owned() }));
    }
    let folder = |engine: &Engine| {
        engine
            .path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let candidates: Vec<&Engine> = managed.iter().filter(|e| e.kind == kind).collect();
    candidates
        .iter()
        .find(|e| {
            let f = folder(e);
            f == rest || f.starts_with(&format!("{rest}-"))
        })
        .or_else(|| {
            candidates
                .iter()
                .find(|e| crate::engine::manifest_version(e).as_deref() == Some(rest))
        })
        .map(|engine| CompareEngine::new(spec, (*engine).clone()))
        .with_context(|| {
            let known: Vec<String> = candidates.iter().map(|e| folder(e)).collect();
            format!(
                "no managed {} engine “{rest}”; available versions: {}",
                kind.name(),
                if known.is_empty() {
                    "(none)".to_owned()
                } else {
                    known.join(", ")
                }
            )
        })
}

/// Пакетне порівняння: нарізає `input` кожним рушієм і збирає метрики.
///
/// Нарізка ПОСЛІДОВНА, не паралельна. У `cli` глобальний `ACTIVE_SLICE` при кожному
/// новому виклику нарізки скасовує попередню (новий запит витісняє старий, включно з
/// MCP), а статичний `ENGINE` там же серіалізує запуски рушіїв. Тому весь пакет ділить
/// один `SliceCancellation`: черговий рушій бачить у `ACTIVE_SLICE` той самий токен
/// (`Arc::ptr_eq`) і не зупиняє попереднього, а зовнішня нарізка (GUI чи інший виклик
/// MCP), навпаки, скасовує весь пакет — семантика одинакова з одиничним запуском.
/// Друга причина — ресурси: N рушіїв одночасно на одній важкій сітці перевантажують
/// CPU/RAM і ламають таймінги `elapsed`.
pub fn compare(
    request: &CompareRequest,
    options: &CompareOptions,
    cancellation: &SliceCancellation,
) -> Vec<EngineOutcome> {
    let from_bambu = application_of(&request.input).is_some_and(|app| app.starts_with("BambuStudio"));
    let mut rows: Vec<EngineOutcome> = Vec::with_capacity(request.engines.len());
    let mut base_flat: Option<FlatConfig> = None;
    for (index, chosen) in request.engines.iter().enumerate() {
        let (row, flat, cancelled) =
            run_one(chosen, index, request, options, cancellation, base_flat.as_ref(), from_bambu);
        if index == 0 {
            base_flat = flat;
        }
        rows.push(row);
        if cancelled {
            for chosen in request.engines.iter().skip(rows.len()) {
                let mut row = EngineOutcome::new(chosen);
                row.error = Some(Arc::new(anyhow!("skipped: the run was cancelled")));
                rows.push(row);
            }
            break;
        }
    }
    // Дельти й диф — до першого рушія, якщо він дав метрики; інакше кожен рядок
    // лишається сам собою (порівнювати ні з чим).
    if let Some(base) = rows.first().and_then(|r| r.metrics.clone()) {
        for row in rows.iter_mut().skip(1) {
            if let Some(metrics) = row.metrics.as_ref() {
                row.deltas = Some(deltas(&base, metrics));
                row.config_diff = Some(config_diff(&base.config, &metrics.config));
            }
        }
    }
    rows
}

/// Один рушій пакету: каталог профілів, рідні дефолти, вирівнювання, нарізка,
/// метрики. Повертає конфіг цього рушія (для базового він стане основою вирівнювання,
/// навіть якщо нарізка базового впала) і чи був пакет скасовано.
fn run_one(
    chosen: &CompareEngine,
    index: usize,
    request: &CompareRequest,
    options: &CompareOptions,
    cancellation: &SliceCancellation,
    base: Option<&FlatConfig>,
    from_bambu: bool,
) -> (EngineOutcome, Option<FlatConfig>, bool) {
    let engine = &chosen.engine;
    let mut row = EngineOutcome::new(chosen);
    row.label = engine
        .probe_cancellable(cancellation)
        .map(|info| info.label)
        .unwrap_or_else(|_| format!("{} {}", engine.kind.name(), engine.path.display()));
    let Ok(store) = PresetStore::open_for_engine(engine) else {
        row.error = Some(Arc::new(anyhow!(
            "could not open the profile catalog: is {} shipped without one?",
            engine.kind.name()
        )));
        return (row, None, false);
    };
    let selection = &request.selection;
    for (kind, name) in [
        (Kind::Machine, &selection.machine),
        (Kind::Process, &selection.process),
        (Kind::Filament, &selection.filament),
    ] {
        if store.get(kind, name).is_none() {
            row.error = Some(Arc::new(anyhow!(
                "this engine's catalog has no {} profile “{name}”",
                kind.dir()
            )));
            return (row, None, false);
        }
    }
    let flat = match (|| -> Result<FlatConfig> {
        let edited = |kind, name, own: &Map<String, Value>| -> Result<Map<String, Value>> {
            let mut values = store.flatten(kind, name)?;
            values.extend(own.clone());
            Ok(values)
        };
        Ok(FlatConfig {
            machine: edited(Kind::Machine, &selection.machine, &chosen.overrides.machine)?,
            process: edited(Kind::Process, &selection.process, &chosen.overrides.process)?,
            filament: edited(Kind::Filament, &selection.filament, &chosen.overrides.filament)?,
        })
    })() {
        Ok(flat) => flat,
        Err(e) => {
            row.error = Some(Arc::new(e));
            return (row, None, false);
        }
    };
    let mut overrides = chosen.overrides.clone();
    if request.align == AlignMode::Aligned && index > 0 && let Some(base) = base {
        let check = |key: &str, value: &Value| -> Result<(), String> {
            options
                .validate
                .as_ref()
                .map_or(Ok(()), |validate| validate(&engine.kind, key, value))
        };
        let (forced, report) = align_configs(base, &flat, &check);
        overrides.machine.extend(forced.machine);
        overrides.process.extend(forced.process);
        overrides.filament.extend(forced.filament);
        row.aligned = Some(report);
    }
    let slice = SliceRequest {
        input: chosen.input.as_ref().unwrap_or(&request.input).clone(),
        plate: request.plate,
        allow_newer_file: request
            .allow_newer_file
            .unwrap_or(engine.kind == EngineKind::Orca && from_bambu),
        selection: selection.clone(),
        overrides,
    };
    match slice_with_engine_cancellable(engine, &store, &slice, cancellation) {
        Ok(out) => {
            row.gcode_3mf = Some(out.gcode_3mf.clone());
            row.warnings = out.warnings.clone();
            match metrics_of(&out.gcode_3mf, request.plate, out.elapsed) {
                Ok(metrics) => row.metrics = Some(metrics),
                Err(e) => row.error = Some(Arc::new(e.context("the engine produced a package, but its G-code cannot be read"))),
            }
        }
        Err(e) => {
            if e.is::<Cancelled>() {
                row.error = Some(Arc::new(anyhow!("slice cancelled")));
                return (row, Some(flat), true);
            }
            row.error = Some(Arc::new(e));
        }
    }
    (row, Some(flat), false)
}

/// Метрики з `.gcode.3mf`: шари, час, філамент (загальний і по слотах), зміни
/// філаменту і фактично підставлений конфіг.
fn metrics_of(gcode_3mf: &Path, plate: u32, elapsed: Duration) -> Result<EngineMetrics> {
    let text = read_plate_gcode(gcode_3mf, plate)?;
    let toolpath = gcode::parse(&text).with_context(|| format!("G-code from {}", gcode_3mf.display()))?;
    let report = toolpath.report(None);
    let s = &toolpath.stats;
    Ok(EngineMetrics {
        elapsed_s: elapsed.as_secs_f64(),
        total_time_s: f64::from(report.total_time),
        model_time_s: f64::from(report.model_time),
        layers: s.total_layer_number.unwrap_or_else(|| toolpath.layer_count() as u32),
        max_z_mm: s.max_z_height,
        filament_mm: report.total_filament.map(|(m, _)| m * 1000.0),
        filament_g: report.total_filament.map(|(_, g)| g),
        filament_used_mm: s.filament_used_mm.clone(),
        filament_used_cm3: s.filament_used_cm3.clone(),
        filament_used_g: s.filament_used_g.clone(),
        filament_changes: s.total_filament_changes,
        config: s.config.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    })
}

/// G-code пластини з `.gcode.3mf`: і рушій, і Slicenv у сумісному режимі пишуть
/// `Metadata/plate_N.gcode`. Якщо точного номера немає (одна пластина в архіві),
/// береться перший `plate_*.gcode`.
fn read_plate_gcode(archive: &Path, plate: u32) -> Result<String> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)?;
    let exact = format!("Metadata/plate_{plate}.gcode");
    let mut text = String::new();
    if let Ok(mut file) = zip.by_name(&exact) {
        file.read_to_string(&mut text)?;
        return Ok(text);
    }
    let name: String = (0..zip.len())
        .filter_map(|i| zip.name_for_index(i)?.ok().map(Cow::into_owned))
        .filter(|n| n.starts_with("Metadata/plate_") && n.ends_with(".gcode"))
        .min()
        .with_context(|| format!("{} has no plate G-code", archive.display()))?;
    zip.by_name(&name)?.read_to_string(&mut text)?;
    Ok(text)
}

/// `Application` з `3D/3dmodel.model` — хто зберігав 3MF. Метадані завжди на початку
/// файлу, тож читається лише префікс (мішки великих 3MF лежать там само і не
/// потрібні). OrcaSlicer відмовляється на файлах новішого Bambu Studio (код −24),
/// тому для Orca таких файлів вмикається `--allow-newer-file`, як у нарізці.
fn application_of(path: &Path) -> Option<String> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("stl")) {
        return None;
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
    let mut file = zip.by_name("3D/3dmodel.model").ok()?;
    let mut head = vec![0; 64 * 1024];
    let read = file.read(&mut head).ok()?;
    head.truncate(read);
    let text = String::from_utf8_lossy(&head);
    let start = text.find("name=\"Application\"")?;
    let rest = &text[start..];
    let open = rest.find('>')?;
    let close = rest[open..].find("</")?;
    Some(rest[open + 1..open + close].trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write as _;

    fn config(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    fn flat(machine: Value, process: Value, filament: Value) -> FlatConfig {
        FlatConfig {
            machine: serde_json::from_value(machine).unwrap(),
            process: serde_json::from_value(process).unwrap(),
            filament: serde_json::from_value(filament).unwrap(),
        }
    }

    #[test]
    fn diff_filters_identity_noise_and_keeps_print_settings() {
        let base = config(&[
            ("layer_height", "0.2"),
            ("sparse_infill_pattern", "crosshatch"),
            ("filament_ids", "GFL99"),
            ("upward_compatible_machine", "Bambu Lab A1"),
            ("from", "OrcaSlicer-2.4.2"),
            ("version", "2024-11-01"),
            ("thumbnails", "/tmp/plate_1.png"),
        ]);
        let other = config(&[
            ("layer_height", "0.2"),
            ("sparse_infill_pattern", "grid"),
            ("enable_arc_fitting", "enabled"),
            ("filament_ids", "GFL00"),
            ("upward_compatible_machine", "Bambu Lab A1 0.4"),
            ("from", "OrcaSlicer-2.5.0"),
            ("version", "2025-05-01"),
            ("thumbnails", "plate_1.png"),
        ]);
        let diff = config_diff(&base, &other);
        assert_eq!(
            diff.changed,
            [ConfigEntry {
                key: "sparse_infill_pattern".into(),
                base: Some("crosshatch".into()),
                other: Some("grid".into()),
            }]
        );
        assert_eq!(
            diff.added,
            [ConfigEntry { key: "enable_arc_fitting".into(), base: None, other: Some("enabled".into()) }]
        );
        assert!(diff.removed.is_empty(), "{diff:?}");
        // Ідентичний шум не рахується; різний — приховано й пораховано:
        // filament_ids, upward_compatible_machine, from, version, thumbnails.
        assert_eq!(diff.noise_filtered, 5);
        // Той самий диф сам із собою — порожній.
        assert_eq!(config_diff(&base, &base), ConfigDiff::default());
    }

    #[test]
    fn deltas_are_relative_to_base() {
        let metric = |time: f64, model: f64, mm: f64, g: f64, layers: u32, changes: Option<u32>| EngineMetrics {
            elapsed_s: 10.0,
            total_time_s: time,
            model_time_s: model,
            layers,
            max_z_mm: Some(20.0),
            filament_mm: Some(mm),
            filament_g: Some(g),
            filament_used_mm: vec![],
            filament_used_cm3: vec![],
            filament_used_g: vec![],
            filament_changes: changes,
            config: BTreeMap::new(),
        };
        let base = metric(1000.0, 800.0, 4000.0, 12.0, 100, Some(2));
        let other = metric(900.0, 700.0, 3980.0, 11.9, 100, Some(5));
        let d = deltas(&base, &other);
        let close = |a: Option<f64>, b: Option<f64>| {
            a.zip(b).is_some_and(|(a, b)| (a - b).abs() < 1e-9)
        };
        assert!(close(d.total_time_pct, Some(-10.0)));
        assert!(close(d.model_time_pct, Some(-12.5)));
        assert!(close(d.filament_mm_pct, Some(-0.5)));
        // (11,9 − 12) / 12 — у f64 це не точно −0,83(3).
        assert!(close(d.filament_g_pct, Some(-0.8333333333333334)));
        assert!(close(d.elapsed_pct, Some(0.0)));
        assert_eq!((d.layers, d.filament_changes), (0, Some(3)));
        // Брак метрик — не нульова різниця.
        let missing = EngineMetrics { filament_g: None, filament_changes: None, ..other.clone() };
        let d = deltas(&base, &missing);
        assert_eq!((d.filament_g_pct, d.filament_changes), (None, None));
        assert_eq!(d.total_time_pct, Some(-10.0));
        // Нульовий час базового: відсоток невизначений, шари рахуються.
        let zero_base = EngineMetrics { total_time_s: 0.0, layers: 2, ..base };
        let d = deltas(&zero_base, &other);
        assert_eq!(d.total_time_pct, None);
        assert_eq!(d.layers, 98);
    }

    #[test]
    fn alignment_forces_common_keys_and_reports_the_rest() {
        let base = flat(
            json!({"printer_model": "Bambu Lab A1", "nozzle_diameter": ["0.4"], "printable_area": ["0x0", "256x256"]}),
            json!({"layer_height": "0.2", "sparse_infill_pattern": "crosshatch", "travel_speed": "300", "compatible_printers": ["A"], "name": "0.20mm"}),
            json!({"nozzle_temperature": ["220"]}),
        );
        let target = flat(
            json!({"printer_model": "Bambu Lab A1", "nozzle_diameter": ["0.4"], "printable_area": ["200x0", "200x200"]}),
            json!({"layer_height": "0.2", "sparse_infill_pattern": "grid", "bambu_only_key": "1"}),
            json!({"nozzle_temperature": ["220"], "filament_flow_ratio": ["0.98"]}),
        );
        let accept = |key: &str, _value: &Value| -> Result<(), String> {
            (key != "printable_area")
                .then_some(())
                .ok_or_else(|| "значення не приймається схемою цього рушія".to_owned())
        };
        let (overrides, report) = align_configs(&base, &target, &accept);
        // Спільні різні ключі: процес — у процес, ідентичні не форсуємо.
        assert_eq!(overrides.process["sparse_infill_pattern"], json!("crosshatch"));
        assert!(overrides.machine.is_empty(), "{overrides:?}");
        assert!(overrides.filament.is_empty(), "{overrides:?}");
        // Вирівняно все спільне: п'ять ключів, з них один з різними значеннями.
        assert_eq!((report.aligned, report.forced), (5, 1));
        let reasons: Vec<(String, String)> = report
            .unaligned
            .iter()
            .map(|k| (k.key.clone(), k.reason.clone()))
            .collect();
        assert_eq!(
            reasons,
            [
                ("printable_area".into(), "значення не приймається схемою цього рушія".into()),
                ("travel_speed".into(), "the key is not present in this engine's profiles".into()),
            ]
        );
        // Службові (name) і метадані каталогу (compatible_printers) не чіпаються.
        assert!(!overrides.process.contains_key("compatible_printers"));
    }

    #[test]
    fn noise_filter_list_is_explicit() {
        for key in [
            "filament_ids",
            "upward_compatible_machine",
            "compatible_printers",
            "inherits",
            "name",
            "from",
            "version",
            "thumbnails",
        ] {
            assert!(is_noise_key(key), "{key} має бути шумом");
        }
        for key in ["layer_height", "sparse_infill_pattern", "machine_start_gcode"] {
            assert!(!is_noise_key(key), "{key} — налаштування друку");
        }
    }

    #[test]
    fn engines_resolve_by_folder_manifest_and_path() {
        let dir = tempfile::tempdir().unwrap();
        let engines = dir.path().join("engines");
        for (family, version) in [("orca", "2.4.2"), ("orca", "2.5.0-beta"), ("bambu", "02.07.01.62-abc")] {
            let entry = engines.join(family).join(version);
            std::fs::create_dir_all(&entry).unwrap();
            std::fs::write(
                entry.join("manifest.json"),
                // Через serde: у шляху Windows зворотні риски, їх треба екранувати.
                serde_json::json!({
                    "managed": true, "family": family, "version": "9.9.9", "executable_path": entry.join("AppRun"),
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(entry.join("AppRun"), "#!/bin/sh\n").unwrap();
        }
        let managed = Engine::managed(&engines);
        assert_eq!(managed.len(), 3);
        let find = |spec: &str| resolve_engine(spec, &managed).map(|c| c.engine.path.clone());
        // Точна тека і тека з суфіксом після версії.
        assert!(find("orca:2.4.2").unwrap().ends_with("2.4.2/AppRun"));
        assert!(find("orca:2.5.0-beta").unwrap().ends_with("2.5.0-beta/AppRun"));
        assert!(find("bambu:02.07.01.62-abc").unwrap().ends_with("02.07.01.62-abc/AppRun"));
        // Версія з маніфесту, коли теку не вгадали.
        assert!(find("orca:9.9.9").unwrap().ends_with("AppRun"));
        // Явний шлях до бінарника.
        assert!(find(&format!("orca:{}", engines.join("orca/2.4.2/AppRun").display()))
            .unwrap()
            .ends_with("2.4.2/AppRun"));
        // Немає версії: помилка перелічує наявні.
        let missing = resolve_engine("orca:3.0.0", &managed).unwrap_err();
        assert!(
            missing.to_string().contains("available versions: 2.4.2, 2.5.0-beta"),
            "{missing:#}"
        );
        assert!(resolve_engine("prusa:2.4", &managed).is_err());
        assert!(resolve_engine("orca 2.4.2", &managed).is_err());
    }

    #[test]
    fn application_comes_from_model_metadata_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model.3mf");
        let mut zip = zip::ZipWriter::new(fs::File::create(&model).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("3D/3dmodel.model", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
 <metadata name="Application">BambuStudio-02.07.01.62</metadata>
 <metadata name="CreationDate">2026-12-17</metadata>
</model>"#,
        )
        .unwrap();
        zip.finish().unwrap();
        assert_eq!(application_of(&model).as_deref(), Some("BambuStudio-02.07.01.62"));
        // STL і файл без метаданих — не з Bambu Studio.
        let stl = dir.path().join("model.stl");
        fs::write(&stl, b"solid x").unwrap();
        assert_eq!(application_of(&stl), None);
        let bare = dir.path().join("bare.3mf");
        let mut zip = zip::ZipWriter::new(fs::File::create(&bare).unwrap());
        zip.start_file("3D/3dmodel.model", options).unwrap();
        zip.write_all(br#"<model><metadata name="Title">x</metadata></model>"#).unwrap();
        zip.finish().unwrap();
        assert_eq!(application_of(&bare), None);
    }
}
