//! Інструменти для віддаленого клієнта (чат claude.ai через воркер, `relay`).
//!
//! Віддалений клієнт — не локальний агент: ним керує чат, у який могли потрапити чужі тексти.
//! Тому тут **окремий** перелік, а не [`crate::Server`] з вирізаними інструментами: новий
//! інструмент чи поле локального сервера сюди не потрапляє, доки його не допишуть явно.
//!
//! * жодних шляхів, URL чи вмісту файлів у аргументах — модель приходить лише через `upload_id`;
//! * відповіді збираються з переліку дозволених полів ([`keep`]), тексти проходять [`scrub`];
//! * налаштування — лише числа, перемикачі й варіанти ([`safe_key`]): рядкові параметри рушія
//!   вміють запускати програми (`post_process`) і вставляти довільний G-code;
//! * принтери й файли людини недоступні.

use std::{
    hash::{DefaultHasher, Hash as _, Hasher as _},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, bail, ensure};
use rmcp::{
    RoleServer, ServerHandler,
    handler::server::{router::tool::{ToolRoute, ToolRouter}, tool::ToolCallContext, wrapper::Parameters},
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ProgressNotificationParam, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use settings::OptionType;
use tokio::sync::watch;

use crate::{
    host::{Host, Operation},
    server::{PROGRESS_INTERVAL, Server, SliceProgress},
    session::{
        AddModelArgs, GetOverridesArgs, NamedView, ObjectIds, OverrideScope, PickArgs, RenderArgs, RenderViewArgs,
        ReplaceModelArgs, Session, SetOverridesArgs, SliceArgs,
    },
    uploads::{self, Uploads},
};

/// Що інструмент робить із проєктом. Правка потребує окремого дозволу для віддаленого зв’язку.
#[derive(Clone, Copy, PartialEq)]
enum Access {
    Read,
    Edit,
    /// Правка, що скасовує зроблене раніше: чат має спитати людину (`destructiveHint`).
    Destructive,
}
use Access::{Destructive, Edit, Read};

type Filter = fn(&Value) -> Value;

struct Entry {
    name: &'static str,
    access: Access,
    /// `Some` — інструмент локального [`Server`]: опис і схема його, назовні йдуть лише поля з
    /// фільтра. `None` — власна реалізація в [`RemoteServer`], бо аргументи інші.
    shared: Option<Filter>,
}

const fn own(name: &'static str, access: Access) -> Entry {
    Entry { name, access, shared: None }
}

const fn shared(name: &'static str, access: Access, filter: Filter) -> Entry {
    Entry { name, access, shared: Some(filter) }
}

/// Увесь віддалений перелік. Чого тут немає — закрито.
///
/// Відкрити інструмент локального сервера — один рядок `shared(назва, доступ, |v| keep(v, поля))`
/// і його назва в тесті `the_tool_list_is_explicit`. Решту робить [`RemoteServer::call_shared`]:
/// зайві аргументи, рядкові параметри рушія й шляхи не проходять у жоден бік. Інструмент, у схемі
/// якого є шлях, URL чи вміст файлу ([`CLOSED_ARGS`]), так не відкрити — йому потрібна власна
/// реалізація, як `add_model`.
const TOOLS: &[Entry] = &[
    // Читання.
    shared("explain_setting", Read, Value::clone),
    shared("get_overrides", Read, overrides),
    shared("get_profile", Read, profile),
    shared("list_faces", Read, |v| keep(v, &["object", "instance", "total", "faces"])),
    shared("list_profiles", Read, |v| keep(v, &["kind", "machine", "count", "names"])),
    shared("project_summary", Read, summary),
    own("pick", Read),
    own("render_plate", Read),
    own("render_view", Read),
    own("slice_plate", Read),
    // Правки.
    shared("arrange_plate", Edit, plate_objects),
    shared("lay_on_face", Edit, |v| keep(v, INSTANCE)),
    shared("orient_plate", Edit, plate_objects),
    shared("redo", Edit, |v| keep(v, &["applied", "label"])),
    shared("transform_object", Edit, |v| keep(v, INSTANCE)),
    shared("undo", Destructive, |v| keep(v, &["applied", "label"])),
    own("add_model", Edit),
    own("create_upload", Edit),
    own("replace_model", Edit),
    own("set_overrides", Destructive),
];

fn entry(name: &str) -> Option<&'static Entry> {
    TOOLS.iter().find(|t| t.name == name)
}

/// Чи може віддалений клієнт викликати `name`. Застосунок звіряє з цим переліком ще раз у своєму
/// мості, тож помилка в сервері не відкриє локального інструмента.
pub fn allows(name: &str, allow_edit: bool) -> bool {
    entry(name).is_some_and(|t| allow_edit || t.access == Read)
}

/// Назви інструментів, доступних віддаленому клієнтові.
pub fn tools(allow_edit: bool) -> impl Iterator<Item = &'static str> {
    TOOLS.iter().map(|t| t.name).filter(move |name| allows(name, allow_edit))
}

/// Claude відкидає результати, довші за ~150 000 символів.
const MAX_RESULT_CHARS: usize = 140_000;
/// Claude чекає інструмент 240 с, релей — 230 с: довшу нарізку віддаємо частинами.
const SLICE_WAIT: Duration = Duration::from_secs(200);

// ---------- фільтри ----------

/// Поля об’єкта пластини; `source_files` серед них немає навмисно.
const INSTANCE: &[&str] = &[
    "object", "instance", "name", "printable", "plate", "parts", "triangles", "position",
    "rotation_deg", "scale", "bounds_min", "bounds_max", "size_mm", "color", "laid_on",
];

/// Аргументи, з якими локальний інструмент не відкривається віддаленому клієнтові.
const CLOSED_ARGS: &[&str] = &["path", "paths", "file", "files", "url", "data_base64", "dir", "engine", "engines", "printer", "serial"];
/// Поля відповіді з даними цієї машини, на будь-якій глибині.
const CLOSED_FIELDS: &[&str] = &["path", "file", "source_file", "source_files", "gcode_3mf", "input", "serial", "access_code"];
/// Словники «параметр → значення»: у них і невідомий ключ закритий.
const SETTING_MAPS: &[&str] = &["values", "settings", "config", "overrides", "process", "filament", "machine"];

/// Чи є в схемі аргументів (і вкладених) закрите поле.
fn has_closed_args(schema: &Value) -> bool {
    match schema {
        Value::Object(map) => {
            let own = map.get("properties").and_then(Value::as_object);
            own.into_iter().flatten().any(|(k, _)| CLOSED_ARGS.contains(&k.as_str()))
                || map.values().any(has_closed_args)
        }
        Value::Array(items) => items.iter().any(has_closed_args),
        _ => false,
    }
}

/// Параметр рушія, закритий для віддаленого клієнта. Назви, яких немає у схемі, — не параметри.
fn unsafe_option(key: &str) -> bool {
    !safe_key(key) && crate::session::schemas().iter().any(|(_, s)| s.options.contains_key(key))
}

/// Закритий параметр в аргументах: ключ словника або значення `key` / `keys`.
fn unsafe_argument(value: &Value) -> Option<&str> {
    match value {
        Value::Object(map) => map.iter().find_map(|(name, v)| {
            if unsafe_option(name) {
                return Some(name.as_str());
            }
            if SETTING_MAPS.contains(&name.as_str())
                && let Some((key, _)) = v.as_object().into_iter().flatten().find(|(k, _)| !safe_key(k))
            {
                return Some(key.as_str());
            }
            if name == "key" || name == "keys" {
                let one = std::slice::from_ref(v);
                let named = v.as_array().map_or(one, Vec::as_slice).iter().filter_map(Value::as_str).find(|k| unsafe_option(k));
                if named.is_some() {
                    return named;
                }
            }
            unsafe_argument(v)
        }),
        Value::Array(items) => items.iter().find_map(unsafe_argument),
        _ => None,
    }
}

/// Останній рубіж для відповіді після фільтра інструмента: закриті поля, рядкові параметри рушія
/// й шляхи зникають на будь-якій глибині.
fn clean(value: &mut Value) {
    match value {
        Value::String(s) => *s = scrub(s),
        Value::Array(items) => {
            items.retain(|v| !v["key"].as_str().is_some_and(unsafe_option));
            items.iter_mut().for_each(clean);
        }
        Value::Object(map) => {
            map.retain(|k, _| !CLOSED_FIELDS.contains(&k.as_str()) && !unsafe_option(k));
            for (name, v) in map.iter_mut() {
                if SETTING_MAPS.contains(&name.as_str()) && v.is_object() {
                    *v = safe_values(v);
                }
                clean(v);
            }
        }
        _ => {}
    }
}

/// Лише перелічені поля об’єкта JSON.
fn keep(value: &Value, fields: &[&str]) -> Value {
    let Some(object) = value.as_object() else { return Value::Null };
    fields
        .iter()
        .filter_map(|f| Some(((*f).to_owned(), object.get(*f)?.clone())))
        .collect::<Map<_, _>>()
        .into()
}

fn keep_each(value: &Value, fields: &[&str]) -> Value {
    value.as_array().into_iter().flatten().map(|v| keep(v, fields)).collect::<Vec<_>>().into()
}

/// Шлях починається після пробілу, лапки чи дужки: `/…`, `~/…`, `C:\…`, `\\…`, `file://…`.
fn path_start(text: &str) -> bool {
    let mut chars = text.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('/'), Some(c), _) => c.is_alphanumeric() || "._-~".contains(c),
        (Some('~'), Some('/' | '\\'), _) | (Some('\\'), Some('\\'), _) => true,
        (Some(drive), Some(':'), Some('/' | '\\')) => drive.is_ascii_alphabetic(),
        _ => text.starts_with("file:/"),
    }
}

/// Прибирає з тексту шляхи цієї машини: у них ім’я користувача й розкладка тек.
pub(crate) fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = ' ';
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let boundary = previous.is_whitespace() || "\"'`«“([{<=:,;|".contains(previous);
        if boundary && path_start(rest) {
            // Назви тек бувають із пробілами, тож кінець — лапка, дужка, новий рядок або «: ».
            let tail = rest.char_indices().skip(3).find(|(i, c)| {
                "\"'`»”)]}>\n;|".contains(*c) || rest[*i..].starts_with(": ")
            });
            out.push('…');
            rest = &rest[tail.map_or(rest.len(), |(i, _)| i)..];
            previous = '…';
            continue;
        }
        out.push(c);
        previous = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Рядкові параметри без шляхів, команд і G-code.
const SAFE_STRINGS: &[&str] = &["filament_colour", "filament_type", "filament_vendor", "printer_model", "printer_variant"];
/// Параметр, який віддалений клієнт може бачити й змінювати. Невідомий ключ — ні.
pub(crate) fn safe_key(key: &str) -> bool {
    // Адреса й доступ до принтера (`print_host`, `host_type`…), хоч би якого типу був параметр.
    if key.contains("host") {
        return false;
    }
    if SAFE_STRINGS.contains(&key) {
        return true;
    }
    let mut kinds = crate::session::schemas().iter().filter_map(|(_, s)| s.options.get(key)).peekable();
    kinds.peek().is_some() && kinds.all(|o| !matches!(o.kind, OptionType::String | OptionType::Strings))
}

/// Ключ налаштувань об’єкта чи частини, який лишається в моделі з чужого файлу.
pub(crate) fn model_key(key: &str) -> bool {
    matches!(key, "name" | "extruder" | "matrix") || safe_key(key)
}

fn safe_values(value: &Value) -> Value {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| safe_key(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<Map<_, _>>()
        .into()
}

fn profile(value: &Value) -> Value {
    let values = safe_values(&value["values"]);
    let returned = values.as_object().map_or(0, Map::len);
    json!({"name": value["name"], "returned": returned, "values": values})
}

fn plate_objects(value: &Value) -> Value {
    let mut out = keep(value, &["plate", "moved", "unplaced", "warning"]);
    out["objects"] = keep_each(&value["objects"], INSTANCE);
    out
}

fn replaced(value: &Value) -> Value {
    let mut out = keep(value, &["missing", "warnings"]);
    out["added"] = keep_each(&value["added"], INSTANCE);
    out["replaced"] = value["replaced"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let mut one = keep(r, &[
                "object", "name", "file_name", "changed", "added_parts", "missing_parts",
                "setting_differences", "extended_layer_range",
            ]);
            one["file_layer_ranges"] = keep_each(&r["file_layer_ranges"], &["min_z", "max_z", "values"]);
            one["instances"] = keep_each(&r["instances"], INSTANCE);
            one
        })
        .collect::<Vec<_>>()
        .into();
    out
}

fn summary(value: &Value) -> Value {
    let mut out = keep(
        value,
        &["unsaved_changes", "profiles", "can_undo", "can_redo", "settings_check", "slicing"],
    );
    out["plates"] = value["plates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let mut plate = keep(p, &["index", "name", "locked", "bed_type"]);
            plate["objects"] = keep_each(&p["objects"], INSTANCE);
            plate
        })
        .collect::<Vec<_>>()
        .into();
    out["unplaced"] = keep_each(&value["unplaced"], INSTANCE);
    out
}

fn overrides(value: &Value) -> Value {
    let mut out = keep(value, &["scope", "object", "plate", "name", "undoable"]);
    for scope in ["process", "filament", "machine", "values"] {
        if value.get(scope).is_some() {
            out[scope] = safe_values(&value[scope]);
        }
    }
    for list in ["objects", "plates"] {
        if let Some(items) = value.get(list).and_then(Value::as_array) {
            out[list] = items.iter().map(overrides).collect::<Vec<_>>().into();
        }
    }
    out
}

/// Текст помилки: без шляхів і без порад про недоступні тут інструменти.
fn error_text(err: &anyhow::Error) -> String {
    let text = format!("{err:#}").replace(
        "спершу виклич open_project",
        "попроси людину відкрити проєкт у Slicenv або додай модель через create_upload і add_model",
    );
    scrub(&text)
}

fn fit(result: CallToolResult) -> CallToolResult {
    let size = serde_json::to_string(&result).map_or(0, |s| s.chars().count());
    if size <= MAX_RESULT_CHARS {
        return result;
    }
    CallToolResult::error(vec![ContentBlock::text(format!(
        "результат завеликий ({size} символів): звузь запит (keys, contains, limit, одна область або менший size)"
    ))])
}

fn reply(result: Result<Value>) -> CallToolResult {
    match result {
        Ok(mut value) => {
            clean(&mut value);
            fit(CallToolResult::structured(value))
        }
        Err(err) => CallToolResult::error(vec![ContentBlock::text(error_text(&err))]),
    }
}

fn image(png_base64: String, mut meta: Value) -> CallToolResult {
    clean(&mut meta);
    let mut out = CallToolResult::success(vec![
        ContentBlock::image(png_base64, "image/png"),
        ContentBlock::text(meta.to_string()),
    ]);
    out.structured_content = Some(meta);
    out
}

// ---------- аргументи, що відрізняються від локальних ----------

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteAddModelArgs {
    /// `upload_id` з відповіді на завантаження файлу (див. `create_upload`).
    pub upload_id: String,
    /// Назва об’єкта.
    pub name: Option<String>,
    /// Номер пластини з 1 (за замовчуванням 1).
    pub plate: Option<u32>,
    /// Скільки копій додати (1–500, за замовчуванням 1).
    pub count: Option<u32>,
    /// Проміжок між об’єктами, мм (за замовчуванням 5).
    pub spacing_mm: Option<f64>,
    /// Не вміщується на пластині — зайняти наступні пластини й додати нові. Без цього — помилка.
    pub overflow: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteReplaceModelArgs {
    /// `upload_id` з відповіді на завантаження нової версії файлу (див. `create_upload`).
    pub upload_id: String,
    /// Назва єдиної деталі файлу, за якою її шукати в проєкті.
    pub name: Option<String>,
    /// `id` об’єктів проєкту, які можна оновлювати (за замовчуванням усі). Щоб змінити одну деталь
    /// з кількох, передай лише її `id`.
    pub objects: Option<Vec<u32>>,
    /// Явна відповідність `{назва деталі в новому файлі: id об’єкта або [id, …]}`, коли назви порожні,
    /// повторюються чи змінилися. Замість назви можна `#N` — номер деталі у файлі з 1.
    #[serde(default)]
    pub mapping: std::collections::BTreeMap<String, ObjectIds>,
    /// Пластина для нових деталей (за замовчуванням — де стоїть перша замінена).
    pub plate: Option<u32>,
    /// Нові деталі не вміщуються — зайняти наступні пластини й додати нові. Без цього — помилка.
    pub overflow: Option<bool>,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteRenderViewArgs {
    /// Номер пластини з 1 (за замовчуванням 1).
    pub plate: Option<u32>,
    /// Ракурс: `iso` (за замовчуванням), `top`, `front`, `left` чи `right`.
    pub view: Option<NamedView>,
    /// Довільний ракурс замість `view`: азимут у градусах навколо Z
    /// (0 — збоку +X, −90 — спереду, 180 — зліва).
    pub azimuth_deg: Option<f64>,
    /// Елевація в градусах (0 — збоку, 90 — згори; від −90 до 90). За замовчуванням 0.
    pub elevation_deg: Option<f64>,
    /// Сторона квадратного PNG у пікселях, 64–1024 (за замовчуванням 768). Завеликий для чату
    /// кадр зменшується: справжній розмір — у `size_px`.
    pub size: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemotePickArgs {
    /// X пікселя кадру `render_view` (0 — лівий край).
    pub x: u32,
    /// Y пікселя кадру (0 — верхній край).
    pub y: u32,
    /// Ті самі параметри кадру, що в `render_view`; `size` — це `size_px` з його відповіді.
    pub plate: Option<u32>,
    pub view: Option<NamedView>,
    pub azimuth_deg: Option<f64>,
    pub elevation_deg: Option<f64>,
    pub size: Option<u32>,
}

/// Області, які віддалений клієнт може змінювати. Принтера серед них немає.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RemoteScope {
    Process,
    Filament,
    Object,
    Plate,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteSetOverridesArgs {
    /// `process` / `filament` — поверх вибраних профілів (без undo); `object` — налаштування одного
    /// об’єкта; `plate` — пластини (`curr_bed_type`, `print_sequence`).
    pub scope: RemoteScope,
    /// `id` об’єкта з `project_summary` (для `scope: object`).
    pub object: Option<u32>,
    /// Номер пластини з 1 (для `scope: plate`).
    pub plate: Option<u32>,
    /// `{ключ: значення}`: числа, відсотки, перемикачі й варіанти. Рядкові параметри (G-code,
    /// скрипти, адреси) недоступні. `null` скидає ключ.
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, Value>,
    /// Спершу скинути всі доступні тут перевизначення цієї області.
    pub clear: Option<bool>,
}

// ---------- сервер ----------

type Outcome = Option<Result<Value, String>>;

/// Нарізка, що пережила один виклик `slice_plate`.
struct Slicing {
    key: String,
    /// Проєкт і правки на початку нарізки: для зміненого проєкту результат недійсний.
    project: u64,
    cancellation: slicer::SliceCancellation,
    done: watch::Receiver<Outcome>,
}

/// Спільний стан зв’язку: запити stateless, тож усе, що живе довше за виклик, — тут.
pub struct Remote {
    host: Arc<dyn Host>,
    allow_edit: bool,
    pub(crate) uploads: Uploads,
    /// Адреса, до якої дописується ключ: `https://…/u/<пристрій>/`.
    upload_base: String,
    slicing: Mutex<Option<Slicing>>,
    /// Скільки разів чат викликав правки: підсумок проєкту показує не кожну з них.
    edits: AtomicU64,
    slice_wait: Duration,
}

impl Remote {
    pub fn new(host: Arc<dyn Host>, allow_edit: bool, cache: &std::path::Path, upload_base: String) -> Result<Self> {
        Ok(Self {
            host,
            allow_edit,
            uploads: Uploads::new(cache)?,
            upload_base,
            slicing: Mutex::default(),
            edits: AtomicU64::new(0),
            slice_wait: SLICE_WAIT,
        })
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Slicing>> {
        self.slicing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn call(&self, name: &'static str, operation: Operation) -> Result<Value> {
        ensure!(allows(name, self.allow_edit), "інструмент недоступний");
        self.host.call(name, operation)
    }

    /// Відбиток того, що нарізається: пластини, об’єкти, правки.
    fn fingerprint(&self) -> Result<u64> {
        let state = self.call(
            "get_overrides",
            Box::new(|s| {
                let project = summary(&s.project_summary()?);
                let edits = s.get_overrides(GetOverridesArgs::default())?;
                Ok(json!([project["plates"], project["unplaced"], edits]))
            }),
        )?;
        let mut hasher = DefaultHasher::new();
        self.edits.load(Ordering::SeqCst).hash(&mut hasher);
        state.to_string().hash(&mut hasher);
        Ok(hasher.finish())
    }

    /// Приєднується до вже запущеної такої самої нарізки або починає нову.
    fn slice(self: &Arc<Self>, key: String, project: u64, args: SliceArgs) -> Result<(slicer::SliceCancellation, watch::Receiver<Outcome>)> {
        let mut slot = self.slot();
        if let Some(current) = slot.as_ref() {
            let same = current.key == key && current.project == project;
            if same {
                return Ok((current.cancellation.clone(), current.done.clone()));
            }
            let running = current.done.borrow().is_none();
            ensure!(
                !running || current.project != project,
                "нарізка вже йде: дочекайся її (повтори попередній slice_plate) і тоді починай іншу"
            );
            current.cancellation.cancel();
        }
        let cancellation = slicer::SliceCancellation::default();
        let (tx, done) = watch::channel(None);
        let (host, token) = (self.host.clone(), cancellation.clone());
        tokio::task::spawn_blocking(move || {
            let result = host.slice(args, token).map_err(|e| error_text(&e));
            let _ = tx.send(Some(result));
        });
        *slot = Some(Slicing { key, project, cancellation: cancellation.clone(), done: done.clone() });
        Ok((cancellation, done))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(slicing) = self.slot().take() {
            slicing.cancellation.cancel();
        }
    }
}

/// Клієнт скасував виклик або пішов: зупинити рушій і забути нарізку.
struct StopSlice<'a>(Option<&'a Remote>);

impl Drop for StopSlice<'_> {
    fn drop(&mut self) {
        if let Some(slicing) = self.0.and_then(|r| r.slot().take()) {
            slicing.cancellation.cancel();
        }
    }
}

/// `clear` скидає лише те, що чат бачить: власний G-code чи скрипт людини лишається.
fn set_visible(session: &mut Session, mut args: SetOverridesArgs) -> Result<Value> {
    if args.clear.take() == Some(true) {
        let scope = GetOverridesArgs { scope: Some(args.scope), object: args.object, plate: args.plate };
        let current = session.get_overrides(scope)?;
        for key in current["values"].as_object().into_iter().flatten().map(|(k, _)| k) {
            if safe_key(key) && key != "extruder" {
                args.values.entry(key.clone()).or_insert(Value::Null);
            }
        }
        if args.values.is_empty() {
            return Ok(current);
        }
    }
    session.set_overrides(args)
}

/// Маршрут до [`RemoteServer::call_shared`]. `None` — інструмент приймає файли чи шляхи.
fn shared_route(mut tool: Tool, entry: &'static Entry, filter: Filter) -> Option<ToolRoute<RemoteServer>> {
    if has_closed_args(&Value::Object((*tool.input_schema).clone())) {
        return None;
    }
    let mut hints = ToolAnnotations::default();
    hints.read_only_hint = Some(entry.access == Read);
    hints.destructive_hint = Some(entry.access == Destructive);
    hints.open_world_hint = Some(false);
    tool.annotations = Some(hints);
    Some(ToolRoute::new_dyn(tool, move |ctx: ToolCallContext<'_, RemoteServer>| {
        let arguments = ctx.arguments.unwrap_or_default();
        Box::pin(async move {
            Ok(ctx.service.call_shared(entry.name, filter, arguments, ctx.request_context).await.into())
        })
    }))
}

fn closed_setting(key: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "«{key}» недоступний віддалено: лише числові параметри, перемикачі й варіанти. Решту людина бачить і змінює в Slicenv"
    )
}

#[derive(Clone)]
pub struct RemoteServer {
    remote: Arc<Remote>,
    /// Локальний сервер над тим самим хостом: виконує інструменти `shared`.
    local: Server,
    tool_router: ToolRouter<Self>,
}

impl RemoteServer {
    pub fn new(remote: Arc<Remote>) -> Self {
        let local = Server::with_host(remote.allow_edit, remote.host.clone());
        let mut own = Self::tool_router();
        let mut tool_router = ToolRouter::new();
        for tool in TOOLS.iter().filter(|t| allows(t.name, remote.allow_edit)) {
            let route = match tool.shared {
                None => own.map.remove(tool.name),
                Some(filter) => local.tool_router.get(tool.name).and_then(|t| shared_route(t.clone(), tool, filter)),
            };
            if let Some(route) = route {
                tool_router.add_route(route);
            }
        }
        Self { remote, local, tool_router }
    }

    /// Виклик інструмента локального сервера: аргументи — лише з його схеми й без закритих
    /// параметрів, відповідь — через фільтр інструмента й [`clean`].
    async fn call_shared(
        &self,
        name: &'static str,
        filter: Filter,
        arguments: Map<String, Value>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let schema = self.tool_router.get(name).and_then(|t| t.input_schema.get("properties"));
        if let Some(extra) = arguments.keys().find(|k| schema.is_none_or(|s| s.get(k.as_str()).is_none())) {
            return reply(Err(anyhow::anyhow!("невідомий аргумент «{extra}»")));
        }
        let arguments = Value::Object(arguments);
        if let Some(key) = unsafe_argument(&arguments) {
            return reply(Err(closed_setting(key)));
        }
        let mut request = CallToolRequestParams::new(name);
        request.arguments = arguments.as_object().cloned();
        let result = self.local.tool_router.call(ToolCallContext::new(&self.local, request, context)).await;
        let result = match result {
            Ok(CallToolResponse::Complete(result)) => result,
            Ok(_) => return reply(Err(anyhow::anyhow!("збій інструмента"))),
            Err(err) => return reply(Err(anyhow::anyhow!("{}", err.message))),
        };
        if result.is_error == Some(true) {
            let text: Vec<_> = result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.as_str()).collect();
            return reply(Err(anyhow::anyhow!("{}", text.join("\n"))));
        }
        // Без структурованої відповіді фільтрувати нічого — то й віддавати нічого.
        reply(result.structured_content.map(|v| filter(&v)).ok_or_else(|| anyhow::anyhow!("збій інструмента")))
    }

    /// Синхронна робота поза асинхронним виконавцем.
    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(&Remote) -> Result<T> + Send + 'static) -> Result<T> {
        let remote = self.remote.clone();
        tokio::task::spawn_blocking(move || f(&remote))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("збій інструмента")))
    }

    async fn run(
        &self,
        name: &'static str,
        operation: impl FnOnce(&mut Session) -> Result<Value> + Send + 'static,
        filter: impl FnOnce(&Value) -> Value,
    ) -> CallToolResult {
        let result = self.blocking(move |r| r.call(name, Box::new(operation))).await;
        reply(result.map(|v| filter(&v)))
    }
}

#[tool_router]
impl RemoteServer {
    /// Slice one plate of the project open in Slicenv; nothing is printed. Returns time, filament,
    /// layers and warnings. A slice longer than about 3 minutes returns `status: "running"`: call
    /// slice_plate again with the same arguments to keep waiting. Cancelling the call stops the engine.
    #[tool(annotations(read_only_hint = true, destructive_hint = false))]
    async fn slice_plate(
        &self,
        Parameters(a): Parameters<SliceArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        reply(self.slice(a, context).await.map(|v| {
            keep(&v, &[
                "status", "progress_percent", "next", "plate", "engine", "profiles", "print_time_s",
                "filament_g", "layer_height_mm", "layers", "warnings", "elapsed_s", "compatibility_mode",
            ])
        }))
    }

    /// PNG of a plate with the bed, rendered by the app, plus JSON with the frame and the plate
    /// objects. `view`: iso (default) or top.
    #[tool(annotations(read_only_hint = true, destructive_hint = false))]
    async fn render_plate(&self, Parameters(a): Parameters<RenderArgs>) -> CallToolResult {
        let result = self
            .blocking(move |r| {
                let mut size = a.size_px()?;
                loop {
                    let args = RenderArgs { plate: a.plate, size: Some(size), view: a.view };
                    let (png, meta) = r.host.render_plate(args)?;
                    use base64::Engine as _;
                    let png = base64::engine::general_purpose::STANDARD.encode(png);
                    let mut out = keep(&meta, &["plate", "size_px", "view", "bed_mm"]);
                    out["objects"] = keep_each(&meta["objects"], INSTANCE);
                    if png.len() < MAX_RESULT_CHARS - 20_000 || size <= 256 {
                        return Ok((png, out));
                    }
                    size = (size * 3 / 4).max(256);
                }
            })
            .await;
        match result {
            Ok((png, meta)) => fit(image(png, meta)),
            Err(err) => reply(Err(err)),
        }
    }

    /// PNG of a plate from any side: iso/top/front/left/right or azimuth_deg/elevation_deg.
    /// Returns the image plus JSON: camera, bed, objects with filament colors, triangle count.
    #[tool(annotations(read_only_hint = true, destructive_hint = false))]
    async fn render_view(&self, Parameters(a): Parameters<RemoteRenderViewArgs>) -> CallToolResult {
        let result = self
            .blocking(move |r| {
                let mut size = a.size.unwrap_or(RenderArgs::DEFAULT_SIZE);
                loop {
                    let args = RenderViewArgs {
                        path: None,
                        plate: a.plate,
                        view: a.view,
                        azimuth_deg: a.azimuth_deg,
                        elevation_deg: a.elevation_deg,
                        size: Some(size),
                    };
                    let value = r.call("render_view", Box::new(move |s| s.render_view(args)))?;
                    let png = value["image_base64"].as_str().unwrap_or_default().to_owned();
                    ensure!(!png.is_empty(), "кадр без зображення");
                    if png.len() < MAX_RESULT_CHARS - 20_000 || size <= 256 {
                        let mut out = keep(&value, &[
                            "plate", "size_px", "view", "azimuth_deg", "elevation_deg", "camera", "bed_mm",
                            "triangles", "render_ms",
                        ]);
                        out["objects"] = keep_each(&value["objects"], INSTANCE);
                        return Ok((png, out));
                    }
                    size = (size * 3 / 4).max(256);
                }
            })
            .await;
        match result {
            Ok((png, meta)) => fit(image(png, meta)),
            Err(err) => reply(Err(err)),
        }
    }

    /// What is under a pixel of a render_view frame: object, part, surface point in mm and its
    /// normal, or hit:false. Pass the same frame parameters as render_view.
    #[tool(annotations(read_only_hint = true, destructive_hint = false))]
    async fn pick(&self, Parameters(a): Parameters<RemotePickArgs>) -> CallToolResult {
        let args = PickArgs {
            x: a.x,
            y: a.y,
            path: None,
            plate: a.plate,
            view: a.view,
            azimuth_deg: a.azimuth_deg,
            elevation_deg: a.elevation_deg,
            size: a.size,
        };
        self.run("pick", move |s| s.pick(args), |v| {
            keep(v, &[
                "x", "y", "plate", "size_px", "view", "hit", "bed_point_mm", "object", "instance", "name",
                "part", "part_index", "triangle", "point_mm", "normal",
            ])
        })
        .await
    }

    /// Get a one-time address (valid 10 minutes, 30 MB) for sending a 3MF, STL or OBJ file from your
    /// sandbox to Slicenv. Run the returned curl command with your file; the response has the
    /// `upload_id` for add_model. The address works once: call this again after a failed upload.
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn create_upload(&self) -> CallToolResult {
        let remote = &self.remote;
        reply(remote.uploads.open().map(|key| {
            let url = format!("{}{key}", remote.upload_base);
            json!({
                "url": url, "method": "PUT",
                "curl": format!("curl -sS --max-time 300 -T model.3mf '{url}'"),
                "expires_in_s": uploads::KEY_TTL.as_secs(), "max_bytes": uploads::MAX_BYTES,
                "formats": project::IMPORT_EXTENSIONS,
                "next": "замінити model.3mf на свій файл, виконати curl, узяти upload_id з відповіді й викликати add_model або replace_model",
            })
        }))
    }

    /// Add an uploaded model (see create_upload) to a plate of the open project, or to a new project
    /// when none is open. Existing objects stay put; new ones go into free space. `count` adds
    /// copies; `overflow: true` continues on further plates. A 3MF brings its objects, not its
    /// printer profiles. Undoable.
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn add_model(&self, Parameters(a): Parameters<RemoteAddModelArgs>) -> CallToolResult {
        let result = self
            .blocking(move |r| {
                let model = r.uploads.model(&a.upload_id, a.name.as_deref())?;
                let args = AddModelArgs {
                    plate: a.plate,
                    count: a.count,
                    spacing_mm: a.spacing_mm,
                    overflow: a.overflow,
                    ..Default::default()
                };
                r.call("add_model", Box::new(move |s| s.add_model(model, args)))
            })
            .await;
        reply(result.map(|v| {
            let mut out = keep(&v, &["new_plates", "new_project"]);
            out["added"] = keep_each(&v["added"], INSTANCE);
            out
        }))
    }

    /// Replace objects of the open project with a new version of the model (see create_upload), in
    /// place: position, rotation, scale, plate, setting overrides and filament stay. Use this instead
    /// of add_model after changing a design. To change one part of many, pass its id in `objects`, or
    /// `mapping` {part name in the file: object id} when names are empty, repeated or changed.
    /// Objects absent from the file are kept and listed in `missing`. Read `warnings`: lost painting,
    /// overlaps with neighbours. All or nothing; one undo step.
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn replace_model(&self, Parameters(a): Parameters<RemoteReplaceModelArgs>) -> CallToolResult {
        let result = self
            .blocking(move |r| {
                let model = r.uploads.model(&a.upload_id, a.name.as_deref())?;
                let args = ReplaceModelArgs {
                    objects: a.objects,
                    mapping: a.mapping,
                    plate: a.plate,
                    overflow: a.overflow,
                    ..Default::default()
                };
                r.call("replace_model", Box::new(move |s| s.replace_model(model, args)))
            })
            .await;
        reply(result.map(|v| replaced(&v)))
    }

    /// Change or reset setting overrides used by slice_plate. scope: process/filament (on top of the
    /// selected profiles; not undoable), object or plate (undoable). Only numeric, boolean and enum
    /// settings; keys and values are validated against the slicer schema; `null` resets a key.
    #[tool(annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn set_overrides(&self, Parameters(a): Parameters<RemoteSetOverridesArgs>) -> CallToolResult {
        if let Some(key) = a.values.keys().find(|k| !safe_key(k)) {
            return reply(Err(closed_setting(key)));
        }
        let args = SetOverridesArgs {
            scope: match a.scope {
                RemoteScope::Process => OverrideScope::Process,
                RemoteScope::Filament => OverrideScope::Filament,
                RemoteScope::Object => OverrideScope::Object,
                RemoteScope::Plate => OverrideScope::Plate,
            },
            object: a.object,
            plate: a.plate,
            values: a.values,
            clear: a.clear,
        };
        self.run("set_overrides", move |s| set_visible(s, args), overrides).await
    }
}

impl RemoteServer {
    async fn slice(&self, args: SliceArgs, context: RequestContext<RoleServer>) -> Result<Value> {
        let key = json!([args.plate, args.machine, args.process, args.filament]).to_string();
        let project = self.blocking(|r| r.fingerprint()).await?;
        let (cancellation, mut done) = self.remote.slice(key, project, args)?;
        let mut stop = StopSlice(Some(&self.remote));
        let token = context.meta.get_progress_token();
        let mut progress = SliceProgress::default();
        let mut tick = tokio::time::interval(PROGRESS_INTERVAL);
        let deadline = tokio::time::sleep_until((Instant::now() + self.remote.slice_wait).into());
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                result = async { done.wait_for(Option::is_some).await.ok().and_then(|r| r.clone()) } => {
                    // Результат віддано: наступний виклик нарізає заново.
                    stop.0 = None;
                    self.remote.slot().take();
                    return match result {
                        Some(Ok(value)) => Ok(value),
                        Some(Err(text)) => Err(anyhow::anyhow!(text)),
                        None => bail!("збій інструмента"),
                    };
                }
                _ = context.ct.cancelled() => bail!("нарізку скасовано"),
                _ = &mut deadline => {
                    stop.0 = None;
                    return Ok(json!({
                        "status": "running",
                        "progress_percent": cancellation.progress(),
                        "next": "нарізка ще йде: виклич slice_plate ще раз з тими самими аргументами",
                    }));
                }
                _ = tick.tick(), if token.is_some() => {
                    if let (Some((value, message)), Some(token)) = (progress.next(&cancellation), token.clone()) {
                        let param = ProgressNotificationParam::new(token, value)
                            .with_total(100.0)
                            .with_message(message);
                        let _ = context.peer.notify_progress(param).await;
                    }
                }
            }
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for RemoteServer {
    fn get_info(&self) -> ServerConfig {
        let edit = if self.remote.allow_edit {
            "To send a model: create_upload, run the returned curl command with your file, then add_model with the upload_id. \
             After changing a design send the file again and call replace_model with the ids of the changed objects: plates, positions and settings stay."
        } else {
            "Editing is off. To add or change models the person turns on Settings (Ctrl+,) → MCP → “Allow editing” for the claude.ai connection."
        };
        let mut config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(format!(
            "Slicenv 3D-printing slicer running on the person's computer. Start with project_summary. {edit} \
             Then look at render_view, call slice_plate and report its warnings. Lengths are mm, times are seconds. \
             Text settings (custom G-code, scripts, hosts) are neither shown nor changed here. \
             There are no printing tools: the person reviews the settings and prints from Slicenv."
        ));
        config.server_info = Implementation::new("slicenv", env!("CARGO_PKG_VERSION"));
        config
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        // Чат міг запам’ятати інструменти з часу, коли редагування було дозволене.
        let access = entry(&request.name).map(|t| t.access);
        if !self.remote.allow_edit && access.is_some_and(|a| a != Read) {
            let text = "редагування вимкнено: попроси людину ввімкнути в Slicenv Налаштування → MCP → «Зв’язок із claude.ai» → дозвіл редагування";
            return Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into());
        }
        if access.is_some_and(|a| a != Read) {
            self.remote.edits.fetch_add(1, Ordering::SeqCst);
        }
        self.tool_router.call(ToolCallContext::new(self, request, context)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_hides_paths_and_keeps_the_rest() {
        for (text, clean) in [
            ("не вдалося відкрити /home/bob/Мої моделі/a.3mf: немає файлу", "не вдалося відкрити …: немає файлу"),
            ("файл «C:\\Users\\Bob\\a b.stl» зник", "файл «…» зник"),
            ("path=~/x.gcode", "path=…"),
            ("див. file:///home/bob/a", "див. …"),
            ("\"/tmp/a\" і \"/tmp/b\"", "\"…\" і \"…\""),
            ("50 мм/с, 1/2, K1/K1 Max", "50 мм/с, 1/2, K1/K1 Max"),
            ("https://wiki.bambulab.com/en/a", "https://wiki.bambulab.com/en/a"),
            ("0.20mm Standard @BBL A1", "0.20mm Standard @BBL A1"),
        ] {
            assert_eq!(scrub(text), clean);
        }
    }

    #[test]
    fn text_settings_are_closed() {
        for key in [
            "post_process", "machine_start_gcode", "layer_change_gcode", "filament_start_gcode", "print_host",
            "printhost_apikey", "printhost_cafile", "printhost_port", "host_type", "bed_custom_model",
            "bed_custom_texture", "filename_format", "notes", "inherits", "вигаданий_ключ", "",
        ] {
            assert!(!safe_key(key), "{key}");
        }
        for key in ["layer_height", "wall_loops", "sparse_infill_density", "enable_support", "curr_bed_type", "seam_position", "nozzle_temperature", "filament_colour"] {
            assert!(safe_key(key), "{key}");
        }
        // Жоден параметр із G-code, скриптом чи адресою в назві не відкритий.
        for (_, schema) in crate::session::schemas() {
            for key in schema.options.keys().filter(|k| safe_key(k)) {
                for part in ["post_process", "host", "apikey", "password", "user", "path", "file_name", "_url"] {
                    assert!(!key.contains(part), "{key}");
                }
            }
        }
    }

    /// Захист спільних інструментів не залежить від того, що напишуть у їхньому рядку таблиці.
    #[test]
    fn shared_tools_have_generic_guards() {
        // Усі рядки таблиці справді відкрилися: жоден не має закритих аргументів чи помилки в назві.
        let dir = tempfile::tempdir().unwrap();
        let host: Arc<dyn Host> = Arc::new(Mutex::new(Session::new(true)));
        let server = RemoteServer::new(Arc::new(Remote::new(host, true, dir.path(), String::new()).unwrap()));
        assert_eq!(server.tool_router.map.len(), TOOLS.len());
        // Локальні інструменти з файлами рядком `shared` не відкрити.
        const CLOSED: [Entry; 7] = [
            shared("open_project", Read, Value::clone), shared("save_project", Edit, Value::clone),
            shared("gcode_stats", Read, Value::clone), shared("compare_engines", Read, Value::clone),
            shared("add_model", Edit, Value::clone), shared("replace_model", Edit, Value::clone),
            shared("render_view", Read, Value::clone),
        ];
        static ENTRIES: [Entry; 7] = CLOSED;
        for tool in &ENTRIES {
            let local = server.local.tool_router.get(tool.name).unwrap().clone();
            assert!(shared_route(local, tool, Value::clone).is_none(), "{}", tool.name);
        }

        for (arguments, key) in [
            (json!({"values": {"wall_loops": 2, "post_process": "x"}}), "post_process"),
            (json!({"ranges": [{"settings": {"machine_start_gcode": null}}]}), "machine_start_gcode"),
            (json!({"values": {"невідомий": 1}}), "невідомий"),
            (json!({"keys": ["layer_height", "print_host"]}), "print_host"),
            (json!({"reset": {"key": "printhost_apikey"}}), "printhost_apikey"),
        ] {
            assert_eq!(unsafe_argument(&arguments), Some(key), "{arguments}");
        }
        assert_eq!(unsafe_argument(&json!({"plate": 1, "values": {"wall_loops": 2}, "name": "post_process"})), None);

        let mut value = json!({
            "plate": 1, "path": "/x", "objects": [{"name": "a", "source_files": ["/home/bob/a.stl"]}],
            "ranges": [{"values": {"layer_height": "0.1", "post_process": "x", "невідомий": "x"}}],
            "differences": [{"key": "machine_start_gcode", "project": "x"}, {"key": "wall_loops", "project": "2"}],
            "note": "див. /home/bob/a",
        });
        clean(&mut value);
        assert_eq!(value, json!({
            "plate": 1, "objects": [{"name": "a"}], "ranges": [{"values": {"layer_height": "0.1"}}],
            "differences": [{"key": "wall_loops", "project": "2"}], "note": "див. …",
        }));
    }

    /// Нарізка, яка триває, доки тест не дозволить закінчити.
    struct SlowHost {
        session: Mutex<Session>,
        finish: Mutex<std::sync::mpsc::Receiver<()>>,
        started: std::sync::atomic::AtomicUsize,
    }

    impl Host for SlowHost {
        fn call(&self, name: &'static str, operation: Operation) -> Result<Value> {
            self.session.call(name, operation)
        }
        fn prepare_slice(&self, _: SliceArgs) -> Result<crate::session::SliceJob> {
            bail!("не потрібно")
        }
        fn slice(&self, args: SliceArgs, _: slicer::SliceCancellation) -> Result<Value> {
            let n = 1 + self.started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.finish.lock().unwrap().recv()?;
            Ok(json!({"plate": args.plate, "layers": n, "gcode_3mf": "/home/bob/x.gcode.3mf", "warnings": ["див. /home/bob/лог"]}))
        }
    }

    async fn slice_once(remote: &Arc<Remote>, plate: u32) -> Value {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let mut config = StreamableHttpServerConfig::default();
        config.legacy_session_mode = false;
        config.json_response = true;
        let shared = remote.clone();
        let service: StreamableHttpService<_, LocalSessionManager> =
            StreamableHttpService::new(move || Ok(RemoteServer::new(shared.clone())), Default::default(), config);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "slice_plate", "arguments": {"plate": plate}}});
        let request = axum::http::Request::post("/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let body = axum::body::Body::new(service.handle(request).await.into_body());
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()["result"].take()
    }

    #[tokio::test]
    async fn a_long_slice_survives_the_tool_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let (finish, wait) = std::sync::mpsc::channel();
        let mut project = project::Project::default();
        project.add_plate("").unwrap();
        let host = Arc::new(SlowHost {
            session: Mutex::new(Session::from_project(project, Default::default(), false, true)),
            finish: Mutex::new(wait),
            started: Default::default(),
        });
        let mut remote = Remote::new(host.clone(), true, dir.path(), String::new()).unwrap();
        remote.slice_wait = Duration::from_millis(100);
        let remote = Arc::new(remote);

        let first = slice_once(&remote, 1).await;
        assert_eq!(first["structuredContent"]["status"], "running", "{first}");
        // Інша нарізка чекає черги, та сама — приєднується, а не починається спочатку.
        assert_eq!(slice_once(&remote, 2).await["isError"], true);
        finish.send(()).unwrap();
        let done = slice_once(&remote, 1).await;
        assert_eq!(done["structuredContent"], json!({"plate": 1, "layers": 1, "warnings": ["див. …"]}));

        // Проєкт змінився, поки нарізка чекала: старий результат не віддаємо.
        assert_eq!(slice_once(&remote, 1).await["structuredContent"]["status"], "running");
        host
            .call("undo", Box::new(|s| {
                *s = Session::from_project({
                    let mut p = s.project().unwrap().clone();
                    p.add_plate("друга")?;
                    p
                }, Default::default(), true, true);
                Ok(Value::Null)
            }))
            .unwrap();
        finish.send(()).unwrap();
        finish.send(()).unwrap();
        assert_eq!(slice_once(&remote, 1).await["structuredContent"]["layers"], 3);
    }
}
