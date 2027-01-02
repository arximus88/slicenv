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
        RenderLayersArgs, ReplaceModelArgs, Session, SetOverridesArgs, SliceArgs,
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

/// Перевірка перед викликом спільного інструмента: проєкт і вже очищені аргументи.
type Check = fn(&Session, &Value) -> Result<()>;

struct Entry {
    name: &'static str,
    /// Назва для людини: Claude показує її, коли питає дозволу. Обов’язкова в каталозі Claude.
    title: &'static str,
    access: Access,
    /// Аргументи локального інструмента, яких віддалений клієнт не має.
    hidden: &'static [&'static str],
    check: Option<Check>,
    /// `Some` — інструмент локального [`Server`]: опис і схема його, назовні йдуть лише поля з
    /// фільтра. `None` — власна реалізація в [`RemoteServer`], бо аргументи інші.
    shared: Option<Filter>,
}

const fn own(name: &'static str, title: &'static str, access: Access) -> Entry {
    Entry { name, title, access, hidden: &[], check: None, shared: None }
}

const fn shared(name: &'static str, title: &'static str, access: Access, filter: Filter) -> Entry {
    Entry { name, title, access, hidden: &[], check: None, shared: Some(filter) }
}

impl Entry {
    const fn hide(mut self, arguments: &'static [&'static str]) -> Self {
        self.hidden = arguments;
        self
    }

    const fn check(mut self, check: Check) -> Self {
        self.check = Some(check);
        self
    }
}

/// Увесь віддалений перелік. Чого тут немає — закрито.
///
/// Відкрити інструмент локального сервера — один рядок `shared(назва, заголовок, доступ, |v| keep(v, поля))`
/// і його назва в тесті `the_tool_list_is_explicit`. Решту робить [`RemoteServer::call_shared`]:
/// зайві аргументи, рядкові параметри рушія й шляхи не проходять у жоден бік. Інструмент, у схемі
/// якого є шлях, URL чи вміст файлу ([`CLOSED_ARGS`]), так не відкрити — йому потрібна власна
/// реалізація, як `add_model`.
const TOOLS: &[Entry] = &[
    // Читання.
    shared("explain_setting", "Explain a slicer setting", Read, Value::clone),
    shared("get_overrides", "Show changed settings", Read, overrides),
    shared("get_profile", "Read a profile", Read, profile),
    shared("list_engines", "List slicing engines", Read, engines),
    shared("list_faces", "List flat faces of an object", Read, |v| keep(v, &["object", "instance", "total", "faces"])),
    shared("list_profiles", "List profiles", Read, |v| keep(v, &["kind", "machine", "count", "names"])),
    shared("project_summary", "Summarize the open project", Read, summary),
    own("pick", "Identify a point in a render", Read),
    own("render_layers", "Show sliced layers", Read),
    own("render_plate", "Show a plate", Read),
    own("render_view", "Show a plate from any side", Read),
    own("slice_plate", "Slice a plate", Read),
    // Правки.
    shared("arrange_plate", "Arrange a plate", Edit, plate_objects),
    shared("delete_objects", "Delete objects", Destructive, plates),
    shared("delete_plate", "Delete a plate", Destructive, plates),
    shared("duplicate_object", "Duplicate an object", Edit, plates).check(few_copies),
    shared("lay_on_face", "Lay an object on a face", Edit, |v| keep(v, INSTANCE)),
    shared("move_to_plate", "Move objects to plates", Edit, plates).check(few_plates),
    shared("new_project", "Start a new project", Edit, summary),
    shared("orient_plate", "Auto-orient a plate", Edit, plate_objects),
    shared("redo", "Redo the last undone change", Edit, |v| keep(v, &["applied", "label"])),
    shared("rename_object", "Rename an object", Edit, |v| keep(v, &["object", "name"])),
    // Правки профілів, яких немає у файлі, відкидає лише людина.
    shared("select_profiles", "Select profiles", Destructive, |v| keep(v, &["selected", "previous", "undoable"])).hide(&["discard_edits"]),
    shared("set_layer_ranges", "Set height range settings", Destructive, layer_ranges).check(no_hidden_ranges),
    shared("transform_object", "Move, rotate or scale an object", Edit, |v| keep(v, INSTANCE)),
    shared("undo", "Undo the last change", Destructive, |v| keep(v, &["applied", "label"])),
    shared("update_plates", "Add or edit plates", Edit, plates).check(few_plates),
    own("add_model", "Add an uploaded model", Edit),
    own("create_upload", "Get an upload address", Edit),
    own("replace_model", "Replace a model with a new version", Edit),
    own("set_overrides", "Change settings", Destructive),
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

/// Назва цього комп’ютера для чату, який працює з кількома. Її каже воркер у кадрі `req`.
#[derive(Clone)]
pub(crate) struct RunsOn(pub String);

/// Claude відкидає результати, довші за ~150 000 символів.
const MAX_RESULT_CHARS: usize = 140_000;
/// Скільки з них може зайняти зображення: решта — JSON, який іде двічі.
const MAX_IMAGE_CHARS: usize = MAX_RESULT_CHARS - 20_000;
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

/// Перший параметр в аргументах, якого віддалений клієнт не може читати (`key` / `keys`) чи
/// змінювати ([`writable`] — у словниках «параметр → значення»).
fn check_arguments(value: &Value) -> Result<()> {
    match value {
        Value::Object(map) => map.iter().try_for_each(|(name, v)| {
            if unsafe_option(name) {
                return Err(closed_setting(name));
            }
            if SETTING_MAPS.contains(&name.as_str()) {
                v.as_object().into_iter().flatten().try_for_each(|(k, v)| writable(k, v))?;
            }
            if name == "key" || name == "keys" {
                let one = std::slice::from_ref(v);
                let named = v.as_array().map_or(one, Vec::as_slice).iter().filter_map(Value::as_str);
                if let Some(key) = named.into_iter().find(|k| unsafe_option(k)) {
                    return Err(closed_setting(key));
                }
            }
            check_arguments(v)
        }),
        Value::Array(items) => items.iter().try_for_each(check_arguments),
        _ => Ok(()),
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

/// Початок шляху: `/…`, `//…`, `~/…`, `C:\…`, `\\…`, `file:/…`.
fn path_start(text: &str) -> bool {
    let mut chars = text.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('/'), Some('/'), Some(c)) | (Some('/'), Some(c), _) => c.is_alphanumeric() || "._-~".contains(c),
        (Some('~'), Some('/' | '\\'), _) | (Some('\\'), Some('\\'), _) => true,
        (Some(drive), Some(':'), Some('/' | '\\')) => drive.is_ascii_alphabetic(),
        _ => text.starts_with("file:/"),
    }
}

/// Чи починається в `text` шлях, коли перед ним стоїть `previous`. Після літери, цифри чи косої
/// риски — ні: «мм/с», «1/2», «K1/K1 Max». Після іншого знака («)», «°», «%», «-») коса риска буває
/// й діленням, тож там шлях — лише те, що має другу риску чи відому кореневу теку.
fn path_after(previous: char, text: &str) -> bool {
    const ROOTS: &[&str] = &[
        "home", "Users", "Volumes", "private", "root", "tmp", "var", "mnt", "media", "run", "opt", "usr", "etc", "srv", "data",
    ];
    if previous.is_alphanumeric() || "/\\".contains(previous) || !path_start(text) {
        return false;
    }
    let clear = previous.is_whitespace() || "\"'`«“„‘‹([{<=:,;|—–‒―−".contains(previous);
    if clear || !text.starts_with('/') {
        // «https://…»: дві риски після двокрапки — адреса, а не шлях.
        return previous != ':' || !text.starts_with("//");
    }
    let token = text.trim_start_matches('/').split(char::is_whitespace).next().unwrap_or_default();
    let (first, more) = token.split_once('/').map_or((token, false), |(first, _)| (first, true));
    ROOTS.contains(&first) || more && first.chars().any(char::is_alphabetic)
}

/// Довжина шляху на початку `text`. Назви тек бувають із пробілами, дужками й лапками, тож кінець —
/// новий рядок, «: » або лапка, дужка чи «;», які не належать самій назві.
fn path_len(text: &str) -> usize {
    const PAIRS: &[(char, char)] = &[('(', ')'), ('[', ']'), ('{', '}'), ('<', '>'), ('«', '»'), ('“', '”'), ('„', '“')];
    let separator = |c: char| matches!(c, '/' | '\\');
    let mut open = Vec::new();
    let mut previous = ' ';
    for (i, c) in text.char_indices() {
        let before = std::mem::replace(&mut previous, c);
        let after = &text[i + c.len_utf8()..];
        let next = after.chars().next().unwrap_or(' ');
        if i == 0 {
            continue;
        }
        if c == '\n' || c == ':' && next == ' ' {
            return i;
        }
        if open.last() == Some(&c) {
            open.pop();
            continue;
        }
        let quote = "\"'`".contains(c);
        if let Some((_, close)) = PAIRS.iter().find(|(from, _)| *from == c) {
            open.push(*close);
        } else if quote && !before.is_alphanumeric() && next.is_alphanumeric() {
            open.push(c);
        } else if quote || ";|".contains(c) || PAIRS.iter().any(|(_, close)| *close == c) {
            // Без пари, але посеред назви: «O'Brien/a.stl», «a)/b.stl».
            let line = after.lines().next().unwrap_or_default();
            let ahead = if ";|".contains(c) { line.split(char::is_whitespace).next().unwrap_or_default() } else { line };
            if !(separator(next) || next.is_alphanumeric() && ahead.contains(separator)) {
                return i;
            }
        }
    }
    text.len()
}

/// Довжина вебадреси на початку `text` без параметрів: коси риски в ній — не шлях цієї машини.
fn url_len(text: &str) -> Option<usize> {
    let scheme = ["https://", "http://"].into_iter().find(|s| text.starts_with(s))?.len();
    let end = text[scheme..].find(|c: char| !(c.is_ascii_alphanumeric() || "/.-_~%@+".contains(c)));
    Some(end.map_or(text.len(), |end| scheme + end))
}

/// Прибирає з тексту шляхи цієї машини: у них ім’я користувача й розкладка тек.
pub(crate) fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = ' ';
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let taken = if let Some(length) = url_len(rest).filter(|_| !previous.is_alphanumeric()) {
            out.push_str(&rest[..length]);
            previous = rest[..length].chars().next_back().unwrap_or(c);
            length
        } else if path_after(previous, rest) {
            out.push('…');
            previous = '…';
            path_len(rest)
        } else {
            out.push(c);
            previous = c;
            c.len_utf8()
        };
        rest = &rest[taken..];
    }
    out
}

/// Рядкові параметри без шляхів, команд і G-code: їх видно, але з них змінюється лише колір.
/// Решту стартовий G-code підставляє дослівно (`M1002 set_filament_type:{filament_type[…]}`), тож
/// переведення рядка в значенні дало б принтеру будь-яку команду.
const SAFE_STRINGS: &[&str] = &["filament_colour", "filament_type", "filament_vendor", "printer_model", "printer_variant"];

/// Параметр, який віддалений клієнт може бачити. Невідомий ключ — ні.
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

/// Параметр, який віддалений клієнт може змінити: видимий і не рядковий, а з рядкових — колір.
fn writable_key(key: &str) -> bool {
    safe_key(key) && (key == "filament_colour" || !SAFE_STRINGS.contains(&key))
}

fn is_colour(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Чи можна віддалено задати `key` це значення. Числа, перемикачі й варіанти далі перевіряє схема
/// в самому інструменті; `null` скидає ключ.
fn writable(key: &str, value: &Value) -> Result<()> {
    if !writable_key(key) {
        return Err(closed_setting(key));
    }
    if key == "filament_colour" && !value.is_null() {
        let one = std::slice::from_ref(value);
        let items = value.as_array().map_or(one, Vec::as_slice);
        ensure!(
            items.iter().all(|v| v.as_str().is_some_and(is_colour)),
            "filament_colour: only #RRGGBB is accepted remotely"
        );
    }
    Ok(())
}

/// Налаштування об’єкта, частини чи діапазону, яке лишається в моделі з чужого файлу: таке, що
/// віддалений клієнт міг би задати сам, і зі значенням, яке приймає схема.
pub(crate) fn model_setting(key: &str, value: &str) -> bool {
    let numbers = |count: usize| {
        let items: Vec<_> = value.split_ascii_whitespace().map(str::parse::<f64>).collect();
        items.len() == count && items.iter().all(|n| n.as_ref().is_ok_and(|n| n.is_finite()))
    };
    match key {
        "extruder" => value.parse::<u8>().is_ok(),
        "matrix" => numbers(16),
        "filament_colour" => is_colour(value),
        _ => {
            let wire = Value::String(value.to_owned());
            writable_key(key) && crate::session::schemas().iter().any(|(_, s)| s.validate(key, &wire).is_ok())
        }
    }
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

fn engines(value: &Value) -> Value {
    json!({"engines": keep_each(&value["engines"], &["id", "name", "version", "active", "experimental"])})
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

/// Відповіді інструментів пластин і об’єктів: пластини з кількістю об’єктів і самі об’єкти.
fn plates(value: &Value) -> Value {
    let mut out = keep(value, &["new_plates"]);
    for (list, fields) in [
        ("plates", &["index", "name", "locked", "bed_type", "objects"][..]),
        ("deleted", &["object", "instance", "name"]),
        ("objects", INSTANCE),
        ("added", INSTANCE),
    ] {
        if value.get(list).is_some() {
            out[list] = keep_each(&value[list], fields);
        }
    }
    out
}

fn layer_ranges(value: &Value) -> Value {
    let mut out = keep(value, &["object", "name", "warning"]);
    out["ranges"] = keep_each(&value["ranges"], &["min_z", "max_z", "values"]);
    out
}

/// Скільки копій можна додати за раз: та сама межа, що в `count`, але на всі об’єкти файлу.
const MAX_COPIES: usize = 500;
/// Стільки пластин має проєкт Bambu Studio й OrcaSlicer.
const MAX_PLATES: usize = 36;

/// Скільки деталей разом (частини × копії) чат може накопичити в проєкті через `duplicate_object`.
const MAX_PARTS: usize = 5000;

/// Межа — на весь проєкт, а не на виклик: `update_plates` додає, `move_to_plate` з `create_plates`
/// створює пластини до найбільшого номера. Проєкт, де їх уже більше, лишається придатним до правок.
fn few_plates(session: &Session, arguments: &Value) -> Result<()> {
    let now = session.project().map_or(0, |p| p.plates.len());
    let added = arguments["add"].as_array().map_or(0, Vec::len);
    let moves = arguments["moves"].as_array().into_iter().flatten();
    let target = moves.filter_map(|m| m["plate"].as_u64()).max().unwrap_or(0) as usize;
    let after = (now + added).max(target);
    ensure!(after <= now.max(MAX_PLATES), "that would be more than {MAX_PLATES} plates in total");
    Ok(())
}

fn few_copies(session: &Session, arguments: &Value) -> Result<()> {
    let Some(project) = session.project() else { return Ok(()) };
    let parts = |o: &project::Object| o.volumes.len().max(1);
    let now: usize = project.objects.iter().map(|o| parts(o) * o.instances.len()).sum();
    let source = arguments["object"].as_u64().and_then(|id| project.objects.iter().find(|o| u64::from(o.id) == id));
    let count = usize::try_from(arguments["count"].as_u64().unwrap_or(1))?;
    let added = source.map_or(0, parts).saturating_mul(count);
    ensure!(now.saturating_add(added) <= MAX_PARTS, "that would be more than {MAX_PARTS} parts in total: reduce count");
    Ok(())
}

/// Інструмент замінює всі діапазони об’єкта. Якщо серед них є параметри, яких чат не бачить,
/// заміна мовчки їх стерла б.
fn no_hidden_ranges(session: &Session, arguments: &Value) -> Result<()> {
    let (Some(id), Some(project)) = (arguments["object"].as_u64(), session.project()) else { return Ok(()) };
    let ranges = project.object_layer_ranges(u32::try_from(id)?).unwrap_or_default();
    let hidden = ranges.iter().flat_map(|r| r.config.keys()).find(|k| *k != "extruder" && !writable_key(k));
    match hidden {
        Some(key) => bail!("the user set “{key}” in the height ranges of this object, and it is not available remotely: only the user can change these ranges, in Slicenv"),
        None => Ok(()),
    }
}

/// Попередження про параметри чужого файлу, яких не взято.
fn with_dropped(out: &mut Value, dropped: &[String]) {
    if dropped.is_empty() {
        return;
    }
    let text = format!("these settings of the file were not imported, because their key or value is not allowed remotely: {}", dropped.join(", "));
    match out["warnings"].as_array_mut() {
        Some(list) => list.push(text.into()),
        None => out["warnings"] = json!([text]),
    }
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
        &["unsaved_changes", "profiles", "selected_profiles", "can_undo", "can_redo", "settings_check", "slicing"],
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
    out["layer_ranges"] = value["layer_ranges"].as_array().into_iter().flatten().map(layer_ranges).collect::<Vec<_>>().into();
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

/// Помилка `project_summary` та інших, коли проєкту немає, а створити його чат не може.
const NO_PROJECT_READ_ONLY: &str = "no project is open and editing from the chat is off. The user can open a project in Slicenv or turn on Settings → “Claude and MCP” → “Claude 3D Builds” → “Allow editing from the chat”: then create_upload and add_model can add a model";

/// Текст помилки: без шляхів і без порад про недоступні тут інструменти.
fn error_text(err: &anyhow::Error) -> String {
    let text = crate::english::error(err)
        .replace(
            "call open_project first",
            "the user can open one in Slicenv, or create_upload and add_model can start a new one",
        )
        .replace(
            "To discard them, pass discard_edits: true",
            "They cannot be discarded remotely: the user has to save or reset them in Slicenv",
        );
    scrub(&text)
}

fn fit(result: CallToolResult) -> CallToolResult {
    let size = serde_json::to_string(&result).map_or(0, |s| s.chars().count());
    if size <= MAX_RESULT_CHARS {
        return result;
    }
    CallToolResult::error(vec![ContentBlock::text(format!(
        "the result is too large ({size} characters): narrow the request with keys, contains, limit, one scope or a smaller size"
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
    /// `upload_id` from the response to the file upload (see `create_upload`).
    pub upload_id: String,
    /// Object name.
    pub name: Option<String>,
    /// Plate number, from 1 (default 1).
    pub plate: Option<u32>,
    /// How many copies to add (1–500, default 1).
    pub count: Option<u32>,
    /// Gap between objects in mm (default 5).
    pub spacing_mm: Option<f64>,
    /// When the model does not fit on the plate, continue on the next plates and add new ones. Without
    /// it the call fails.
    pub overflow: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteReplaceModelArgs {
    /// `upload_id` from the response to the upload of the new file version (see `create_upload`).
    pub upload_id: String,
    /// Name of the only object in the file, used to find it in the project.
    pub name: Option<String>,
    /// `id`s of the project objects that may be updated (default: all). To change one object of
    /// several, pass only its `id`.
    pub objects: Option<Vec<u32>>,
    /// Explicit matches `{object name in the new file: project object id or [id, …]}`, for names that
    /// are empty, repeated or changed. `#N` can replace the name: the number of the object in the file,
    /// from 1.
    #[serde(default)]
    pub mapping: std::collections::BTreeMap<String, ObjectIds>,
    /// Plate for objects that are new in the file (default: the plate of the first replaced object).
    pub plate: Option<u32>,
    /// When the new objects do not fit, continue on the next plates and add new ones. Without it the
    /// call fails.
    pub overflow: Option<bool>,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteRenderViewArgs {
    /// Plate number, from 1 (default 1).
    pub plate: Option<u32>,
    /// View: `iso` (default), `top`, `front`, `left` or `right`.
    pub view: Option<NamedView>,
    /// Free view instead of `view`: azimuth in degrees around Z (0: from +X, −90: from the front, 180:
    /// from the left).
    pub azimuth_deg: Option<f64>,
    /// Elevation in degrees (0: from the side, 90: from above; −90 to 90). Default 0.
    pub elevation_deg: Option<f64>,
    /// Side of the square PNG in pixels, 64–1024 (default 768). An image that is too large for the chat
    /// is reduced: `size_px` has the real size.
    pub size: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemotePickArgs {
    /// X of the pixel in the `render_view` image (0 is the left edge).
    pub x: u32,
    /// Y of the pixel in the image (0 is the top edge).
    pub y: u32,
    /// The same frame parameters as in `render_view`; `size` is `size_px` from its response.
    pub plate: Option<u32>,
    pub view: Option<NamedView>,
    pub azimuth_deg: Option<f64>,
    pub elevation_deg: Option<f64>,
    pub size: Option<u32>,
}

/// Scopes that can be changed remotely. The printer is not one of them.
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
    /// `process` / `filament`: on top of the selected profiles (no undo); `object`: settings of one
    /// object; `plate`: settings of a plate (`curr_bed_type`, `print_sequence`).
    pub scope: RemoteScope,
    /// Object `id` from `project_summary` (for `scope: object`).
    pub object: Option<u32>,
    /// Plate number, from 1 (for `scope: plate`).
    pub plate: Option<u32>,
    /// `{key: value}`: numbers, percentages, switches and enum values. Text settings (G-code, scripts,
    /// addresses) are not available. `null` resets a key.
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, Value>,
    /// First reset all overrides of this scope that are available here.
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
    /// Хто чекає на результат: один екземпляр тут і по одному в кожному виклику [`Waiting`].
    waiters: Arc<()>,
}

/// Спільний стан зв’язку: запити stateless, тож усе, що живе довше за виклик, — тут.
pub struct Remote {
    host: Arc<dyn Host>,
    pub(crate) uploads: Uploads,
    /// Адреса, до якої дописується ключ: `https://…/u/<пристрій>/`.
    upload_base: String,
    slicing: Mutex<Option<Slicing>>,
    /// Скільки разів чат викликав правки: підсумок проєкту показує не кожну з них.
    edits: AtomicU64,
    slice_wait: Duration,
}

impl Remote {
    pub fn new(host: Arc<dyn Host>, cache: &std::path::Path, upload_base: String, client: [u8; 32]) -> Result<Self> {
        Ok(Self {
            host,
            uploads: Uploads::new(cache, client)?,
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
        // Право редагувати — в дозволу, не в зв’язку: його вже перевірив `RemoteServer::call_tool`.
        ensure!(allows(name, true), "the tool is not available");
        self.host.call(name, operation)
    }

    /// Відбиток того, що нарізається: пластини, об’єкти, правки.
    fn fingerprint(&self) -> Result<u64> {
        let state = self.call(
            "get_overrides",
            Box::new(|s| {
                let project = summary(&s.project_summary()?);
                let edits = s.get_overrides(GetOverridesArgs::default())?;
                // Без `engine` ріже активний рушій: інший активний — інша нарізка.
                let engine = s.active_engine().map(|e| e.path);
                Ok(json!([project["plates"], project["unplaced"], project["layer_ranges"], project["selected_profiles"], edits, engine]))
            }),
        )?;
        let mut hasher = DefaultHasher::new();
        self.edits.load(Ordering::SeqCst).hash(&mut hasher);
        state.to_string().hash(&mut hasher);
        Ok(hasher.finish())
    }

    /// Приєднується до вже запущеної такої самої нарізки або починає нову.
    fn slice(self: &Arc<Self>, key: String, project: u64, args: SliceArgs) -> Result<Waiting> {
        let mut slot = self.slot();
        if let Some(current) = slot.as_ref() {
            if current.key == key && current.project == project {
                return Ok(Waiting::new(self, current));
            }
            let running = current.done.borrow().is_none();
            ensure!(
                !running || current.project != project,
                "another slice is already running: repeat the previous slice_plate to wait for its result, then start this one"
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
        let slicing = Slicing { key, project, cancellation, done, waiters: Arc::default() };
        Ok(Waiting::new(self, slot.insert(slicing)))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(slicing) = self.slot().take() {
            slicing.cancellation.cancel();
        }
    }
}

/// Виклик `slice_plate`, що чекає на нарізку. Кинули (клієнт скасував виклик або пішов) — рушій
/// зупиняється, якщо на той самий результат не чекає ще хтось.
struct Waiting {
    remote: Arc<Remote>,
    cancellation: slicer::SliceCancellation,
    done: watch::Receiver<Outcome>,
    waiters: Arc<()>,
    /// Нарізка триває далі без цього виклику: чат повернеться по результат.
    detached: bool,
}

impl Waiting {
    fn new(remote: &Arc<Remote>, slicing: &Slicing) -> Self {
        Self {
            remote: remote.clone(),
            cancellation: slicing.cancellation.clone(),
            done: slicing.done.clone(),
            waiters: slicing.waiters.clone(),
            detached: false,
        }
    }

    /// Прибирає свою нарізку (не чужу, що встигла початися після неї).
    fn forget(&self, slot: &mut Option<Slicing>) {
        if slot.as_ref().is_some_and(|s| Arc::ptr_eq(&s.waiters, &self.waiters)) {
            slot.take();
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let remote = self.remote.clone();
        // Лічильник змінюється лише під цим замком: нове приєднання або вже враховане, або почне заново.
        let mut slot = remote.slot();
        let shared = slot.as_ref().is_some_and(|s| Arc::ptr_eq(&s.waiters, &self.waiters));
        let last = Arc::strong_count(&self.waiters) <= if shared { 2 } else { 1 };
        if last && !self.detached {
            self.cancellation.cancel();
            self.forget(&mut slot);
        }
        self.waiters = Arc::default();
    }
}

/// `clear` скидає лише те, що чат бачить: власний G-code чи скрипт людини лишається.
fn set_visible(session: &mut Session, mut args: SetOverridesArgs) -> Result<Value> {
    if args.clear.take() == Some(true) {
        let scope = GetOverridesArgs { scope: Some(args.scope), object: args.object, plate: args.plate };
        let current = session.get_overrides(scope)?;
        for key in current["values"].as_object().into_iter().flatten().map(|(k, _)| k) {
            if writable_key(key) && key != "extruder" {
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
    if !entry.hidden.is_empty()
        && let Some(Value::Object(properties)) = Arc::make_mut(&mut tool.input_schema).get_mut("properties")
    {
        properties.retain(|k, _| !entry.hidden.contains(&k.as_str()));
    }
    let mut hints = ToolAnnotations::default();
    hints.read_only_hint = Some(entry.access == Read);
    hints.destructive_hint = Some(entry.access == Destructive);
    hints.open_world_hint = Some(false);
    tool.annotations = Some(hints);
    Some(ToolRoute::new_dyn(tool, move |ctx: ToolCallContext<'_, RemoteServer>| {
        let arguments = ctx.arguments.unwrap_or_default();
        Box::pin(async move {
            Ok(ctx.service.call_shared(entry, filter, arguments, ctx.request_context).await.into())
        })
    }))
}

fn closed_setting(key: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "“{key}” is not available remotely: only numeric, on/off and enum settings are. The user can change the rest in Slicenv"
    )
}

#[derive(Clone)]
pub struct RemoteServer {
    remote: Arc<Remote>,
    /// Чи може редагувати той, від кого цей запит.
    allow_edit: bool,
    /// Локальний сервер над тим самим хостом: виконує інструменти `shared`.
    local: Server,
    tool_router: ToolRouter<Self>,
}

impl RemoteServer {
    pub fn new(remote: Arc<Remote>, allow_edit: bool) -> Self {
        // Перелік повний і без дозволу редагування: claude.ai запам’ятовує його й після ввімкнення не
        // перечитує. Самі правки зупиняють `call_tool` і міст застосунку.
        let local = Server::with_host(true, remote.host.clone());
        let mut own = Self::tool_router();
        let mut tool_router = ToolRouter::new();
        for tool in TOOLS {
            let route = match tool.shared {
                None => own.map.remove(tool.name),
                Some(filter) => local.tool_router.get(tool.name).and_then(|t| shared_route(t.clone(), tool, filter)),
            };
            if let Some(mut route) = route {
                route.attr.title = Some(tool.title.into());
                route.attr.annotations.get_or_insert_default().title = Some(tool.title.into());
                tool_router.add_route(route);
            }
        }
        Self { remote, allow_edit, local, tool_router }
    }

    /// Виклик інструмента локального сервера: аргументи — лише з його схеми й без закритих
    /// параметрів, відповідь — через фільтр інструмента й [`clean`].
    async fn call_shared(
        &self,
        entry: &'static Entry,
        filter: Filter,
        arguments: Map<String, Value>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let name = entry.name;
        let schema = self.tool_router.get(name).and_then(|t| t.input_schema.get("properties"));
        if let Some(extra) = arguments.keys().find(|k| schema.is_none_or(|s| s.get(k.as_str()).is_none())) {
            return reply(Err(anyhow::anyhow!("unknown argument “{extra}”")));
        }
        let arguments = Value::Object(arguments);
        if let Err(err) = check_arguments(&arguments) {
            return reply(Err(err));
        }
        if let Some(check) = entry.check {
            let arguments = arguments.clone();
            let checked = self
                .blocking(move |r| r.call("project_summary", Box::new(move |s| check(s, &arguments).map(|()| Value::Null))))
                .await;
            if let Err(err) = checked {
                return reply(Err(err));
            }
        }
        let mut request = CallToolRequestParams::new(name);
        request.arguments = arguments.as_object().cloned();
        let result = self.local.tool_router.call(ToolCallContext::new(&self.local, request, context)).await;
        let result = match result {
            Ok(CallToolResponse::Complete(result)) => result,
            Ok(_) => return reply(Err(anyhow::anyhow!("the tool failed"))),
            Err(err) => return reply(Err(anyhow::anyhow!("{}", err.message))),
        };
        if result.is_error == Some(true) {
            let text: Vec<_> = result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.as_str()).collect();
            return reply(Err(anyhow::anyhow!("{}", text.join("\n"))));
        }
        // Без структурованої відповіді фільтрувати нічого — то й віддавати нічого.
        reply(result.structured_content.map(|v| filter(&v)).ok_or_else(|| anyhow::anyhow!("the tool failed")))
    }

    /// Синхронна робота поза асинхронним виконавцем.
    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(&Remote) -> Result<T> + Send + 'static) -> Result<T> {
        let remote = self.remote.clone();
        tokio::task::spawn_blocking(move || f(&remote))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the tool failed")))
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
    /// layers and warnings. `engine` (an id from list_engines) slices with another installed engine and
    /// leaves the one selected in Slicenv as it is: to compare engines, slice the plate with each of them,
    /// one after another. An engine without the selected profiles is an error; settings that it does not
    /// have are listed in `warnings`. A slice longer than about 3 minutes returns `status: "running"`: call
    /// slice_plate again with the same arguments to keep waiting. Cancelling the call stops the engine.
    #[tool(annotations(read_only_hint = true, destructive_hint = false))]
    async fn slice_plate(
        &self,
        Parameters(a): Parameters<SliceArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        reply(self.slice(a, context).await.map(|v| {
            keep(&v, &[
                "status", "progress_percent", "next", "plate", "engine", "engine_id", "profiles", "print_time_s",
                "filament_g", "layer_height_mm", "layers", "warnings", "elapsed_s", "compatibility_mode",
                "reused", "window",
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
                    if png.len() < MAX_IMAGE_CHARS || size <= 256 {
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
                    ensure!(!png.is_empty(), "the renderer returned no image: try again");
                    if png.len() < MAX_IMAGE_CHARS || size <= 256 {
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

    /// Picture of the sliced layers of a plate with real line widths, so gaps between parts are true. Needs a
    /// current slice_plate result; after any change slice again. `view: top` (default) shows one layer
    /// (`layer` number or `z_mm`, first layer by default) or `layer_from`…`layer` stacked; iso/front/left/right
    /// show the print up to `layer`. Narrow the frame with `object` (id) or `region` [x0, y0, x1, y1] in mm
    /// to see small gaps: `mm_per_px` tells what is visible; side views are cut by the region. `engine` shows
    /// the slice made by that engine, `engine_id` in the answer tells whose slice it is. JSON:
    /// `line_types` (type, color, length, width), layer number, z and height, frame, and `whole_plate`: on
    /// which layers there is brim, skirt, support, bridge, overhang wall, prime tower, ironing.
    #[tool(annotations(read_only_hint = true, destructive_hint = false))]
    async fn render_layers(&self, Parameters(a): Parameters<RenderLayersArgs>) -> CallToolResult {
        let result = self
            .blocking(move |r| {
                r.call("render_layers", Box::new(move |s| s.render_layers(a, Some(MAX_IMAGE_CHARS))))
            })
            .await;
        match result {
            Ok(value) => {
                let png = value["image_base64"].as_str().unwrap_or_default().to_owned();
                let out = keep(&value, &[
                    "plate", "engine_id", "view", "size_px", "layers_total", "layer", "layer_from", "frame_mm", "mm_per_px",
                    "grid_mm", "line_types", "whole_plate", "objects", "note", "render_ms",
                ]);
                fit(image(png, out))
            }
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

    /// Create a one-time address (valid 10 minutes, 30 MB) that accepts a 3MF, STL or OBJ file for this
    /// Slicenv. Returns the address and an equivalent curl command; the answer to the upload has the
    /// `upload_id` for add_model and replace_model. An address works once: a failed upload needs a new one.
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
                "next": "Replace model.3mf with the path of the file and run the command. The response has the upload_id that add_model and replace_model need.",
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
                let (model, dropped) = r.uploads.model(&a.upload_id, a.name.as_deref())?;
                let copies: usize = model.objects.iter().map(|o| o.instances.len()).sum();
                let count = a.count.unwrap_or(1);
                ensure!(
                    copies * count as usize <= MAX_COPIES || count == 1,
                    "that would be more than {MAX_COPIES} objects in total: reduce count"
                );
                let args = AddModelArgs {
                    plate: a.plate,
                    count: a.count,
                    spacing_mm: a.spacing_mm,
                    overflow: a.overflow,
                    ..Default::default()
                };
                Ok((r.call("add_model", Box::new(move |s| s.add_model(model, args)))?, dropped))
            })
            .await;
        reply(result.map(|(v, dropped)| {
            let mut out = keep(&v, &["new_plates", "new_project"]);
            out["added"] = keep_each(&v["added"], INSTANCE);
            with_dropped(&mut out, &dropped);
            out
        }))
    }

    /// Replace objects of the open project with a new version of the model (see create_upload), in
    /// place: position, rotation, scale, plate, setting overrides and filament stay. Meant for a
    /// changed design, where add_model would add a second copy. To change one part of many, pass its id in `objects`, or
    /// `mapping` {part name in the file: object id} when names are empty, repeated or changed.
    /// Objects absent from the file are kept and listed in `missing`. `warnings` names lost painting,
    /// overlaps with neighbours. All or nothing; one undo step.
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn replace_model(&self, Parameters(a): Parameters<RemoteReplaceModelArgs>) -> CallToolResult {
        let result = self
            .blocking(move |r| {
                let (model, dropped) = r.uploads.model(&a.upload_id, a.name.as_deref())?;
                let args = ReplaceModelArgs {
                    objects: a.objects,
                    mapping: a.mapping,
                    plate: a.plate,
                    overflow: a.overflow,
                    ..Default::default()
                };
                Ok((r.call("replace_model", Box::new(move |s| s.replace_model(model, args)))?, dropped))
            })
            .await;
        reply(result.map(|(v, dropped)| {
            let mut out = replaced(&v);
            with_dropped(&mut out, &dropped);
            out
        }))
    }

    /// Change or reset setting overrides used by slice_plate. scope: process/filament (on top of the
    /// selected profiles; not undoable), object or plate (undoable). Only numeric, boolean and enum
    /// settings; keys and values are validated against the slicer schema; `null` resets a key.
    #[tool(annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn set_overrides(&self, Parameters(a): Parameters<RemoteSetOverridesArgs>) -> CallToolResult {
        if let Err(err) = a.values.iter().try_for_each(|(k, v)| writable(k, v)) {
            return reply(Err(err));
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
        let key = json!([args.plate, args.machine, args.process, args.filament, args.engine]).to_string();
        let project = self.blocking(|r| r.fingerprint()).await?;
        let mut waiting = self.remote.slice(key, project, args)?;
        let (cancellation, mut done) = (waiting.cancellation.clone(), waiting.done.clone());
        let token = context.meta.get_progress_token();
        let mut progress = SliceProgress::default();
        let mut tick = tokio::time::interval(PROGRESS_INTERVAL);
        let deadline = tokio::time::sleep_until((Instant::now() + self.remote.slice_wait).into());
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                result = async { done.wait_for(Option::is_some).await.ok().and_then(|r| r.clone()) } => {
                    // Результат віддано: наступний виклик нарізає заново.
                    waiting.detached = true;
                    waiting.forget(&mut self.remote.slot());
                    return match result {
                        Some(Ok(value)) => Ok(value),
                        Some(Err(text)) => Err(anyhow::anyhow!(text)),
                        None => bail!("the tool failed"),
                    };
                }
                _ = context.ct.cancelled() => bail!("slice cancelled"),
                _ = &mut deadline => {
                    waiting.detached = true;
                    return Ok(json!({
                        "status": "running",
                        "progress_percent": cancellation.progress(),
                        "next": "Still slicing. To keep waiting for the result, repeat slice_plate with the same arguments.",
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

/// Що сказати чатові про редагування ще до першого виклику.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Editing {
    On,
    Off,
    /// Відповідь одна для всіх чатів спільного сервера, а дозвіл у кожного свій і міняється будь-коли.
    PerChat,
}

pub(crate) fn instructions(editing: Editing) -> String {
    const HOW: &str = "If the open project is about something else, call new_project first: it opens a new tab. \
        To send a model: create_upload, run the returned curl command with your file, then add_model with the upload_id. \
        After changing a design send the file again and call replace_model with the ids of the changed objects: plates, positions and settings stay.";
    let edit = match editing {
        Editing::On => HOW.to_owned(),
        Editing::Off => "Editing is off: create_upload, add_model and the other editing tools refuse. To add or change models the person turns on Settings (Ctrl+,) → “Claude and MCP” → “Claude 3D Builds” → “Allow editing from the chat”; after that just call the tool again.".to_owned(),
        Editing::PerChat => format!(
            "The person decides whether this chat may edit, and may have allowed only viewing and slicing. Then create_upload, add_model and the other editing tools refuse: \
             ask the person to turn on “Edit” for this chat in Settings (Ctrl+,) → “Claude and MCP” → “Claude 3D Builds”, after that just call the tool again. \
             Before preparing a new model call create_upload to see whether editing is allowed. {HOW}"
        ),
    };
    format!(
        "Slicenv 3D-printing slicer running on the person's computer. Start with project_summary. {edit} \
         render_view shows the plate, slice_plate returns the print time, filament and warnings, render_layers shows the sliced layers. \
         list_engines has the installed slicing engines: pass an id as engine to slice_plate to slice with it, e.g. to compare engines. Lengths are mm, times are seconds. \
         Text settings (custom G-code, scripts, hosts) are neither shown nor changed here. \
         There are no printing tools: the person reviews the settings and prints from Slicenv."
    )
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for RemoteServer {
    fn get_info(&self) -> ServerConfig {
        let editing = if self.allow_edit { Editing::On } else { Editing::Off };
        let mut config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(instructions(editing));
        config.server_info = Implementation::new("slicenv", env!("CARGO_PKG_VERSION"));
        config
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let computer = context.extensions.get::<axum::http::request::Parts>().and_then(|p| p.extensions.get::<RunsOn>()).cloned();
        let note = computer.map(|RunsOn(name)| format!("Computer: {}", Value::from(name)));
        let mut response = self.call_allowed(request, context).await.map_err(|mut err| {
            if let Some(note) = &note {
                err.message = format!("{}\n{note}", err.message).into();
            }
            err
        })?;
        // Чат має помітити, що роботу підхопив інший комп’ютер. Той самий рядок — `ranOn` у relay/src/computers.ts.
        if let Some(note) = note
            && let CallToolResponse::Complete(result) = &mut response
        {
            result.content.push(ContentBlock::text(note));
        }
        Ok(response)
    }
}

impl RemoteServer {
    async fn call_allowed(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        // Інструменти редагування видно завжди (див. `RemoteServer::new`), а працюють лише з дозволом.
        let access = entry(&request.name).map(|t| t.access);
        if !self.allow_edit && access.is_some_and(|a| a != Read) {
            let text = "editing is off: ask the user to turn on Settings → “Claude and MCP” → “Claude 3D Builds” → “Allow editing from the chat” in Slicenv, then call the tool again";
            return Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into());
        }
        if access.is_some_and(|a| a != Read) {
            self.remote.edits.fetch_add(1, Ordering::SeqCst);
        }
        let mut response = self.tool_router.call(ToolCallContext::new(self, request, context)).await?;
        if !self.allow_edit
            && let CallToolResponse::Complete(result) = &mut response
            && result.is_error == Some(true)
            && result.content.iter().filter_map(|c| c.as_text()).any(|t| t.text.starts_with("no project is open"))
        {
            result.content = vec![ContentBlock::text(NO_PROJECT_READ_ONLY)];
        }
        Ok(response)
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
            // Перед шляхом — будь-який розділовий знак.
            ("CAD—/home/demo/private/model.stl", "CAD—…"),
            ("CAD–/home/demo/a.stl", "CAD–…"),
            ("CAD—/Клієнт.stl", "CAD—…"),
            ("CAD-/home/demo/a.stl", "CAD-…"),
            ("CAD—C:\\Users\\demo\\a.stl", "CAD—…"),
            ("(rev)/home/demo/a.stl", "(rev)…"),
            ("готово!/Users/demo/a.stl", "готово!…"),
            ("«a»~/a.stl", "«a»…"),
            ("див. //home/demo/a.stl", "див. …"),
            ("https://a.com?file=/home/demo/a.stl", "https://a.com?file=…"),
            // Дужки й лапки в назвах тек — частина шляху.
            ("/home/demo/Project (rev)/private.stl", "…"),
            ("(/home/demo/Project (rev)/a (1).stl)", "(…)"),
            ("/home/demo/Project rev)/private.stl", "…"),
            ("«/home/demo/[Клієнт] «Дім»/a.stl» зник", "«…» зник"),
            ("'/home/demo/O'Brien files/a.stl' зник", "'…' зник"),
            ("/home/demo/\"Дім\" Іван/a.stl", "…"),
            ("/home/demo/a;b/c.stl", "…"),
            ("\"/a\" і мм/с", "\"…\" і мм/с"),
            // Англійські тексти відповідей.
            ("could not open /home/demo/My models/a.3mf: no such file", "could not open …: no such file"),
            ("expected a 3mf/stl file (got “C:\\Users\\demo\\a b.obj”)", "expected a 3mf/stl file (got “…”)"),
            ("OrcaSlicer failed to slice (code -51)\nno wall_loops\nlog: /home/demo/cache/a.log", "OrcaSlicer failed to slice (code -51)\nno wall_loops\nlog: …"),
            ("“/home/demo/Дім/a.stl” may not be printed: it is off the bed. Click Arrange.", "“…” may not be printed: it is off the bed. Click Arrange."),
            ("pass selected/unselected, height in mm/s, 3 of 1/2", "pass selected/unselected, height in mm/s, 3 of 1/2"),
            // Звичайний текст.
            ("(мм)/с, 5 °/с, 20 %/год, (31)/12/2026, 30/12/2026", "(мм)/с, 5 °/с, 20 %/год, (31)/12/2026, 30/12/2026"),
            ("+/-0.1 мм, см³/с, і/або, A1/P1S (0.4)/X1", "+/-0.1 мм, см³/с, і/або, A1/P1S (0.4)/X1"),
            ("так — 1/2 – 3/4, 12:30, 0.4: добре", "так — 1/2 – 3/4, 12:30, 0.4: добре"),
            ("https://git.example.com/a/-/tree/main/b_/c (опис)", "https://git.example.com/a/-/tree/main/b_/c (опис)"),
        ] {
            assert_eq!(scrub(text), clean, "{text}");
        }
    }

    #[test]
    fn errors_carry_no_paths() {
        let err = anyhow::anyhow!("немає /home/demo/Дім (1)/a.stl").context("could not open “/home/demo/a.3mf”");
        assert_eq!(error_text(&err), "could not open “…”: no …");
        // Саме цей текст іде в чат.
        let sent = serde_json::to_string(&reply(Err(err))).unwrap();
        assert!(sent.contains("could not open") && !sent.contains("demo") && !sent.contains("a.3mf"), "{sent}");
    }

    /// Перелік навмисно записано окремо від [`CLOSED_FIELDS`]: прибрати звідти поле непомітно не вийде.
    #[test]
    fn closed_fields_disappear_at_any_depth() {
        for field in ["path", "file", "source_file", "source_files", "gcode_3mf", "input", "serial", "access_code"] {
            for value in [json!("relative.stl"), json!(["relative.stl"]), json!({"a": "relative.stl"})] {
                let mut out = json!({
                    "keep": 1, field: value,
                    "objects": [{"name": "a", field: value, "parts": [[{field: value}]]}],
                    "nested": {"deeper": {field: value, "keep": 2}},
                });
                clean(&mut out);
                let expected = json!({
                    "keep": 1, "objects": [{"name": "a", "parts": [[{}]]}], "nested": {"deeper": {"keep": 2}},
                });
                assert_eq!(out, expected, "{field}");
            }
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
        let server = RemoteServer::new(Arc::new(Remote::new(host, dir.path(), String::new(), [0; 32]).unwrap()), true);
        assert_eq!(server.tool_router.map.len(), TOOLS.len());
        // Локальні інструменти з файлами рядком `shared` не відкрити.
        const CLOSED: [Entry; 7] = [
            shared("open_project", "", Read, Value::clone), shared("save_project", "", Edit, Value::clone),
            shared("gcode_stats", "", Read, Value::clone), shared("compare_engines", "", Read, Value::clone),
            shared("add_model", "", Edit, Value::clone), shared("replace_model", "", Edit, Value::clone),
            shared("render_view", "", Read, Value::clone),
        ];
        static ENTRIES: [Entry; 7] = CLOSED;
        let select = &server.tool_router.get("select_profiles").unwrap().input_schema["properties"];
        assert!(select.get("process").is_some() && select.get("discard_edits").is_none(), "{select}");
        for tool in &ENTRIES {
            let local = server.local.tool_router.get(tool.name).unwrap().clone();
            assert!(shared_route(local, tool, Value::clone).is_none(), "{}", tool.name);
        }

        for (arguments, key) in [
            (json!({"values": {"filament_type": "PLA"}}), "filament_type"),
            (json!({"values": {"wall_loops": 2, "post_process": "x"}}), "post_process"),
            (json!({"ranges": [{"settings": {"machine_start_gcode": null}}]}), "machine_start_gcode"),
            (json!({"values": {"невідомий": 1}}), "невідомий"),
            (json!({"keys": ["layer_height", "print_host"]}), "print_host"),
            (json!({"reset": {"key": "printhost_apikey"}}), "printhost_apikey"),
        ] {
            let err = check_arguments(&arguments).unwrap_err().to_string();
            assert!(err.contains(&format!("“{key}” is not available")), "{arguments}: {err}");
        }
        check_arguments(&json!({"plate": 1, "values": {"wall_loops": 2}, "name": "post_process"})).unwrap();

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

    #[test]
    fn plates_and_copies_are_limited_for_the_whole_project() {
        let mesh = project::IndexedMesh {
            positions: vec![[0., 0., 0.], [9., 0., 0.], [0., 9., 5.]],
            triangles: vec![[0, 1, 2]],
            ..Default::default()
        };
        let mut project = project::Project::default();
        for _ in 0..MAX_PLATES - 1 {
            project.add_plate("").unwrap();
        }
        project.add_mesh_object("a", mesh, 1, [128.; 2], [0.; 2], [256.; 2]).unwrap();
        let id = project.objects[0].id;
        let session = Session::from_project(project, Default::default(), false, true);
        assert!(few_plates(&session, &json!({"add": [{}]})).is_ok());
        assert!(few_plates(&session, &json!({"add": [{}, {}]})).is_err());
        assert!(few_plates(&session, &json!({"moves": [{"object": id, "plate": MAX_PLATES}]})).is_ok());
        assert!(few_plates(&session, &json!({"moves": [{"object": id, "plate": MAX_PLATES + 1}]})).is_err());
        assert!(few_copies(&session, &json!({"object": id, "count": 500})).is_ok());
        assert!(few_copies(&session, &json!({"object": id, "count": MAX_PARTS})).is_err());
        assert!(few_copies(&session, &json!({"object": id, "count": u64::MAX})).is_err());
    }

    #[test]
    fn text_values_never_carry_a_line_break() {
        for value in [json!("#FF8800"), json!(["#ff8800", "#000000"]), Value::Null] {
            writable("filament_colour", &value).unwrap();
        }
        for value in [json!("#FF8800\nM104 S300"), json!(["#FF8800", "red"]), json!("#FF880"), json!("#FF8800FF"), json!("#ГГ88"), json!(1), json!({"a": 1})] {
            assert!(writable("filament_colour", &value).is_err(), "{value}");
        }
        for key in ["filament_type", "filament_vendor", "printer_model", "printer_variant"] {
            assert!(safe_key(key) && writable(key, &json!("PLA")).is_err() && writable(key, &Value::Null).is_err(), "{key}");
        }
        // Жоден рядковий параметр, крім кольору, не змінюється.
        for (_, schema) in crate::session::schemas() {
            for (key, option) in &schema.options {
                let text = matches!(option.kind, OptionType::String | OptionType::Strings);
                assert!(!text || !writable_key(key) || key == "filament_colour", "{key}");
            }
        }
        // Чужий 3MF: значення теж, а не лише ключі.
        for (key, value, keep) in [
            ("wall_loops", "4", true), ("wall_loops", "4\nM104 S300", false), ("wall_loops", "багато", false),
            ("sparse_infill_density", "15%", true), ("sparse_infill_pattern", "gyroid", true),
            ("sparse_infill_pattern", "gyroid\nM104", false), ("filament_type", "PLA", false),
            ("filament_colour", "#FF8800", true), ("filament_colour", "#FF8800\n", false),
            ("extruder", "2", true), ("extruder", "2\nM104", false), ("post_process", "x", false),
            ("matrix", "1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1", true), ("matrix", "1 0\nM104", false),
        ] {
            assert_eq!(model_setting(key, value), keep, "{key}={value:?}");
        }
    }

    /// Нарізка, яка триває, доки тест не дозволить закінчити.
    struct SlowHost {
        session: Mutex<Session>,
        finish: Mutex<std::sync::mpsc::Receiver<()>>,
        started: std::sync::atomic::AtomicUsize,
        token: Mutex<Option<slicer::SliceCancellation>>,
    }

    impl Host for SlowHost {
        fn call(&self, name: &'static str, operation: Operation) -> Result<Value> {
            self.session.call(name, operation)
        }
        fn prepare_slice(&self, _: SliceArgs) -> Result<crate::session::SliceJob> {
            bail!("не потрібно")
        }
        fn slice(&self, args: SliceArgs, token: slicer::SliceCancellation) -> Result<Value> {
            let n = 1 + self.started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.token.lock().unwrap() = Some(token);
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
            StreamableHttpService::new(move || Ok(RemoteServer::new(shared.clone(), true)), Default::default(), config);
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
            token: Default::default(),
        });
        let mut remote = Remote::new(host.clone(), dir.path(), String::new(), [0; 32]).unwrap();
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

    /// Два чати чекають на ту саму нарізку: хто пішов, не забирає її в іншого.
    #[tokio::test]
    async fn one_of_two_waiters_does_not_stop_the_slice() {
        let dir = tempfile::tempdir().unwrap();
        let (finish, wait) = std::sync::mpsc::channel();
        let mut project = project::Project::default();
        project.add_plate("").unwrap();
        let host = Arc::new(SlowHost {
            session: Mutex::new(Session::from_project(project, Default::default(), false, true)),
            finish: Mutex::new(wait),
            started: Default::default(),
            token: Default::default(),
        });
        let remote = Arc::new(Remote::new(host.clone(), dir.path(), String::new(), [0; 32]).unwrap());
        let call = || {
            let remote = remote.clone();
            tokio::spawn(async move { slice_once(&remote, 1).await })
        };
        let cancelled = || host.token.lock().unwrap().as_ref().is_some_and(|t| t.is_cancelled());
        let attached = async |count: usize| {
            for _ in 0..200 {
                if remote.slot().as_ref().map_or(0, |s| Arc::strong_count(&s.waiters) - 1) == count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("чекають не {count}");
        };
        let (first, second) = (call(), call());
        attached(2).await;
        first.abort();
        attached(1).await;
        assert!(!cancelled(), "другий ще чекає");
        finish.send(()).unwrap();
        assert_eq!(second.await.unwrap()["structuredContent"]["layers"], 1);
        assert_eq!(host.started.load(Ordering::SeqCst), 1);

        // Пішли обидва — рушій зупиняється.
        let (first, second) = (call(), call());
        attached(2).await;
        first.abort();
        second.abort();
        attached(0).await;
        assert!(cancelled());
        finish.send(()).unwrap();
    }
}
